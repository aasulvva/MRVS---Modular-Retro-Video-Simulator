//! The time-base corrector: `[ANALOG-VIDEO]` in, `[ANALOG-VIDEO]` out, with the time-base errors in
//! `timing_offsets` corrected as far as the TBC can, and what it can't fix left in.
//!
//! A TBC writes each line into memory on a clock that follows the incoming sync (and, in a full
//! TBC, the burst) and reads it out on a stable reference. Here each line's timing is measured
//! from the samples the way the decoder's sync separator does (the slicer's edge plus the line's
//! offset, so noise on the sync is measurement noise), and the correction is taken off the
//! line's offset:
//!
//! - **Line TBC** (in-deck, sync-referenced): the correction is the measurement less a slow
//!   reference (a tracking loop), so line-to-line jitter and head-switch skew go and the slow
//!   wander stays for the set to follow.
//! - **Full TBC / frame sync:** against a fixed reference; the burst refines the sync's reading to
//!   a fraction of a subcarrier cycle. With a frame store, a field without sync is replaced by a
//!   stored one at the same place in the colour sequence.
//!
//! The burst only gives the timing when it arrives with its line (a *direct* signal). A
//! colour-under deck (VHS, Video8, U-matic, Betamax) plays its chroma back on a crystal-stable
//! subcarrier: its burst stays put while the line moves, and timing from it snaps each line to
//! the nearest whole subcarrier cycle (a jagged picture). Real TBCs had a heterodyne / direct
//! switch for it; [`BurstUse::Auto`] tells the two apart per field by how far the lines' bursts
//! are from their nominal phase (a direct burst: noise; a colour-under one: fsc·τ, spread).
//! On a heterodyne field the TBC times the lines from sync, and its colour corrector turns each
//! moved line's chroma by the subcarrier phase of the move (fsc × the correction), so the colour
//! stays steady on the corrected timing as it was on the deck's crystal; without it the hue
//! would jitter with the correction.
//!
//! Corrections beyond the window are clamped (the excess stays). Without velocity compensation
//! the change of correction to the next line is left in the samples as a timing ramp over the
//! line (hue banding). Then the dropout compensator, sync regeneration and the TBC's
//! quantisation. Fields go in in order (the reference loop and the frame store are state); one
//! field in gives one field out.

pub mod doc;
mod output;

use mrvs_core::CoreError;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SyncType};
use mrvs_core::standards::{ColorSystem, LineStandard};
use mrvs_dsp::fir::{Fir, FirScratch};
use mrvs_dsp::hilbert::Hilbert;
use mrvs_dsp::pll::TrackingLoop;
use mrvs_dsp::resample::Interpolator;
use rayon::prelude::*;

use crate::decode::burst::{burst_window, fit_burst, wrap_turns};
use crate::decode::sync::SyncSlicer;
use crate::encode::burst_angle_deg;
use crate::raster::Raster;
use doc::Doc;
use output::{Quantiser, SyncRegenerator};

fn invalid(msg: impl Into<String>) -> CoreError {
    CoreError::Incompatible(msg.into())
}

/// Below this fraction of the nominal amplitude, a line's burst isn't used for timing.
const NO_BURST: f64 = 0.25;

/// [`BurstUse::Auto`]: a field whose lines' bursts are this close to their nominal phase
/// (r.m.s., turns) is direct; this far off, heterodyne; in between, as the field before.
const DIRECT_BELOW: f64 = 0.06;
const HETERODYNE_ABOVE: f64 = 0.12;

/// What the TBC corrects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TbcMode {
    /// Passes the signal through.
    None,
    /// Per-line H correction against a slow reference (sync only): leaves the slow wander.
    Line,
    /// Against a fixed reference, sync and burst: H and V.
    #[default]
    Full,
}

/// Whether a full TBC times the lines from their burst.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BurstUse {
    /// Per field: from the burst when it arrives with the lines, else from sync only.
    #[default]
    Auto,
    /// From the burst (a direct signal: a broadcast, a camera, a direct-colour VTR).
    Direct,
    /// From sync only (a colour-under deck's output, whose burst doesn't move with the lines).
    Heterodyne,
}

/// What a frame store puts out when a field has no sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncLoss {
    /// The stored field at the same place in the colour sequence.
    #[default]
    Freeze,
    /// Black with sync (and burst).
    Black,
}

/// The TBC's settings. [`TbcSpec::default`] is a full TBC without a frame store or quantisation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TbcSpec {
    pub mode: TbcMode,
    /// Corrects the timing change along each line (off: hue banding on unstable sources).
    pub velocity_compensation: bool,
    /// The correction window, ± lines (`None`: 1 for a line TBC, 16 for a full one).
    pub window_lines: Option<f64>,
    /// The line TBC's reference: the time constant of the loop it follows, in lines.
    pub reference_lines: f64,
    /// Whether a full TBC times the lines from their burst.
    pub burst: BurstUse,
    /// A full TBC's frame store, for sync loss.
    pub frame_store: bool,
    pub on_sync_loss: SyncLoss,
    /// The dropout compensator (replaces the dropout map's spans from an earlier line).
    pub doc: bool,
    /// The TBC's quantisation (8 or 10 bits), or `None` for none.
    pub bits: Option<u32>,
    /// Replaces the input's sync and blanking with the reference's.
    pub regenerate_sync: bool,
}

impl Default for TbcSpec {
    fn default() -> Self {
        TbcSpec {
            mode: TbcMode::Full,
            velocity_compensation: true,
            window_lines: None,
            reference_lines: 100.0,
            burst: BurstUse::Auto,
            frame_store: false,
            on_sync_loss: SyncLoss::Freeze,
            doc: true,
            bits: None,
            regenerate_sync: true,
        }
    }
}

impl TbcSpec {
    /// The window in lines, with the mode's default.
    pub fn window(&self) -> f64 {
        self.window_lines.unwrap_or(match self.mode {
            TbcMode::Line => 1.0,
            _ => 16.0,
        })
    }
}

/// The burst-timing part of a full TBC.
#[derive(Debug, Clone)]
struct BurstTiming {
    system: ColorSystem,
    channel: usize,
    window: std::ops::Range<usize>,
    /// Samples per subcarrier cycle.
    cycle: f64,
    nominal: f64,
    /// Composite: the chroma band, taken out to turn it (S-Video's C is all chroma).
    band: Option<Fir>,
    hilbert: Hilbert,
}

/// The time-base corrector. See the module docs.
#[derive(Debug, Clone)]
pub struct Tbc {
    format: AnalogFormat,
    spec: TbcSpec,
    raster: Raster,
    slicer: SyncSlicer,
    /// The nominal sync depth, V.
    sync_depth: f64,
    burst: Option<BurstTiming>,
    reference: TrackingLoop,
    reference_started: bool,
    /// [`BurstUse::Auto`]'s last decision: the burst arrives with the lines.
    direct: bool,
    /// The frame store, by field index modulo the colour sequence.
    store: Vec<Option<AnalogField>>,
    interp: Interpolator,
    doc: Doc,
    regen: SyncRegenerator,
    quantiser: Option<Quantiser>,
}

impl Tbc {
    pub fn new(format: AnalogFormat, spec: &TbcSpec) -> Result<Tbc, CoreError> {
        format.validate()?;
        if format.form == SignalForm::Rf {
            return Err(invalid(
                "the TBC takes video, not RF: a receiver first (convert.a2a)",
            ));
        }
        if matches!(
            format.line_standard,
            LineStandard::Hd720 { .. } | LineStandard::Hd1080 { .. }
        ) {
            return Err(invalid("the TBC takes SD (and 240p/288p), not HD"));
        }
        if format.sync == SyncType::SeparateHv {
            return Err(invalid(
                "the TBC needs composite sync (embedded, on green or separate), not separate H and V",
            ));
        }
        if let Some(bits) = spec.bits
            && bits != 8
            && bits != 10
        {
            return Err(invalid(format!(
                "TBC quantisation is 8 or 10 bits, not {bits}"
            )));
        }
        let window = spec.window();
        if !(window.is_finite() && window > 0.0) {
            return Err(invalid("the TBC's window must be above 0 lines"));
        }
        if !(spec.reference_lines.is_finite() && spec.reference_lines >= 1.0) {
            return Err(invalid("the TBC's reference needs at least 1 line"));
        }
        let raster = Raster::new(format)?;
        let burst = format
            .color_system
            .filter(|s| s.burst().is_some())
            .filter(|_| matches!(format.form, SignalForm::Composite | SignalForm::SVideo))
            .map(|system| {
                let fsc = system.fsc().expect("a QAM system").to_f64() / 1e6;
                let fs = raster.fs_mhz() * 1e6;
                let svideo = format.form == SignalForm::SVideo;
                BurstTiming {
                    system,
                    channel: usize::from(svideo),
                    window: burst_window(&raster),
                    cycle: raster.fs_mhz() / fsc,
                    nominal: system.burst().expect("checked").amplitude_pp_v / 2.0,
                    band: (!svideo).then(|| {
                        Fir::bandpass(fs, (fsc - 1.5) * 1e6, (fsc + 1.5) * 1e6, 0.6e6, 50.0)
                    }),
                    hilbert: Hilbert::new(fs, 0.5e6, 50.0),
                }
            });
        Ok(Tbc {
            format,
            spec: *spec,
            slicer: SyncSlicer::new(raster.clone()),
            sync_depth: (format.levels.blanking_v - format.levels.sync_tip_v).abs(),
            burst,
            reference: TrackingLoop::with_time_constant(spec.reference_lines),
            reference_started: false,
            direct: true,
            store: vec![None; colour_sequence(&format)],
            interp: Interpolator::new(),
            doc: Doc::new(&format, &raster),
            regen: SyncRegenerator::new(&raster)?,
            quantiser: spec.bits.map(|bits| Quantiser::new(&format, bits)),
            raster,
        })
    }

    pub fn format(&self) -> AnalogFormat {
        self.format
    }

    /// Whether the TBC leaves every field as it is (mode none), so it can be passed on.
    pub fn passes_through(&self) -> bool {
        self.spec.mode == TbcMode::None
    }

    /// Fields in a colour sequence (the frame store's length).
    pub fn colour_sequence(&self) -> usize {
        self.store.len()
    }

    /// Corrects the next field.
    pub fn process(&mut self, field: &AnalogField) -> AnalogField {
        assert_eq!(
            field.format(),
            &self.format,
            "the field is not in the format the TBC was made for"
        );
        if self.passes_through() {
            return field.clone();
        }
        let lines = field.line_count();
        let fim = field.field_in_frame();
        let hsync: Vec<bool> = (0..lines)
            .map(|n| n > 0 && self.raster.has_hsync(self.raster.frame_line(fim, n)))
            .collect();
        let readings: Vec<Option<(f64, Option<f64>)>> = (0..lines)
            .into_par_iter()
            .map(|n| {
                if !hsync[n as usize] {
                    return None;
                }
                // A line whose sync is less than half as deep as it should be has none.
                let (tip, blank) = self.slicer.levels(field, n);
                if blank - tip < 0.5 * self.sync_depth {
                    return None;
                }
                let sync = self.slicer.reading(field, n)?;
                let deviation = match (&self.burst, self.spec.mode, self.spec.burst) {
                    (Some(b), _, BurstUse::Auto) | (Some(b), TbcMode::Full, BurstUse::Direct) => {
                        self.burst_deviation(b, field, n)
                    }
                    _ => None,
                };
                Some((sync, deviation))
            })
            .collect();
        let direct = match self.spec.burst {
            BurstUse::Direct => true,
            BurstUse::Heterodyne => false,
            BurstUse::Auto => {
                let d: Vec<f64> = readings.iter().flatten().filter_map(|r| r.1).collect();
                if !d.is_empty() {
                    let rms = libm::sqrt(d.iter().map(|x| x * x).sum::<f64>() / d.len() as f64);
                    if rms < DIRECT_BELOW {
                        self.direct = true;
                    } else if rms > HETERODYNE_ABOVE {
                        self.direct = false;
                    }
                }
                self.direct
            }
        };
        let readings: Vec<Option<f64>> = readings
            .iter()
            .enumerate()
            .map(|(n, r)| {
                let (sync, deviation) = (*r)?;
                Some(match (&self.burst, deviation) {
                    (Some(b), Some(d)) if direct && self.spec.mode == TbcMode::Full => {
                        refine(b, f64::from(field.timing_offsets()[n]), d, sync)
                    }
                    _ => sync,
                })
            })
            .collect();
        let expected = hsync.iter().filter(|h| **h).count();
        let found = readings.iter().filter(|r| r.is_some()).count();
        let lost = expected > 0 && 2 * found < expected;
        let index = (field.field_index() % self.store.len() as u64) as usize;
        if lost && self.spec.mode == TbcMode::Full && self.spec.frame_store {
            let out = match (&self.store[index], self.spec.on_sync_loss) {
                (Some(stored), SyncLoss::Freeze) => reindexed(stored, field.field_index()),
                _ => self.regen.black(field.field_index()),
            };
            return out;
        }

        // The measured timing on every line: lines without a reading take their neighbours'.
        let measured = fill(&readings);
        let window = self.spec.window() * f64::from(field.samples_per_line());
        let corrections: Vec<f64> = match self.spec.mode {
            TbcMode::Line => readings
                .iter()
                .zip(&measured)
                .map(|(reading, m)| {
                    let Some(m) = m else {
                        return 0.0;
                    };
                    let r = match reading {
                        Some(t) if !self.reference_started => {
                            self.reference.reset(*t);
                            self.reference_started = true;
                            *t
                        }
                        Some(t) => self.reference.update(*t),
                        None if self.reference_started => self.reference.hold(),
                        None => *m,
                    };
                    (m - r).clamp(-window, window)
                })
                .collect(),
            _ => measured
                .iter()
                .map(|m| m.map_or(0.0, |m| m.clamp(-window, window)))
                .collect(),
        };

        let mut out = field.clone();
        for (o, c) in out.timing_offsets_mut().iter_mut().zip(&corrections) {
            *o = (f64::from(*o) - c) as f32;
        }
        if !direct && let Some(b) = &self.burst {
            colour_correct(b, &mut out, &corrections);
        }
        if !self.spec.velocity_compensation {
            self.velocity_ramps(&mut out, &corrections);
        }
        if self.spec.doc {
            self.doc.apply(&mut out);
            out.clear_dropouts();
        }
        if self.spec.regenerate_sync {
            self.regen.apply(&mut out);
        }
        if let Some(q) = &self.quantiser {
            q.apply(&mut out);
        }
        if self.spec.mode == TbcMode::Full && self.spec.frame_store && !lost {
            self.store[index] = Some(out.clone());
        }
        out
    }

    /// How far line `n`'s burst is from its nominal phase on the line's samples, turns (`None`:
    /// too weak to use). A direct burst arrives with its line: only noise. A colour-under
    /// deck's stays on its crystal while the line moves: fsc·τ.
    fn burst_deviation(&self, b: &BurstTiming, field: &AnalogField, n: u32) -> Option<f64> {
        let (amplitude, angle) = fit_burst(field, b.channel, n, b.system, &b.window);
        if amplitude < NO_BURST * b.nominal {
            return None;
        }
        let expected = burst_angle_deg(b.system, field.absolute_line(n)).expect("a QAM system");
        Some(wrap_turns((angle - expected) / 360.0))
    }

    /// Without velocity compensation: the change of correction to the next line, left in the
    /// samples as a timing ramp along the line.
    fn velocity_ramps(&self, out: &mut AnalogField, corrections: &[f64]) {
        let spl = out.samples_per_line() as usize;
        let lines = out.line_count() as usize;
        let channels = out.format().channel_count();
        let deltas: Vec<f64> = (0..lines)
            .map(|n| {
                corrections
                    .get(n + 1)
                    .map_or(0.0, |next| next - corrections[n])
            })
            .collect();
        for ch in 0..channels {
            let input = out.channel(ch).to_vec();
            out.channel_mut(ch)
                .par_chunks_mut(spl)
                .enumerate()
                .filter(|(n, _)| deltas[*n] != 0.0)
                .for_each(|(n, line)| {
                    let src = &input[n * spl..(n + 1) * spl];
                    let d = deltas[n] / spl as f64;
                    self.interp.warp(src, |i| i as f64 - d * i as f64, line);
                });
        }
    }
}

/// The colour corrector: each line moved by `corrections` (samples) has its chroma turned by
/// the subcarrier phase of the move, so a colour-under deck's colour (steady on its crystal)
/// stays steady on the corrected timing.
fn colour_correct(b: &BurstTiming, field: &mut AnalogField, corrections: &[f64]) {
    let spl = field.samples_per_line() as usize;
    field
        .channel_mut(b.channel)
        .par_chunks_mut(spl)
        .zip(corrections)
        .filter(|(_, c)| **c != 0.0)
        .for_each_init(FirScratch::default, |scratch, (line, c)| {
            let chroma = match &b.band {
                Some(band) => {
                    let mut x = vec![0.0f32; spl];
                    band.apply(line, &mut x, scratch);
                    x
                }
                None => line.to_vec(),
            };
            let mut quadrature = vec![0.0f32; spl];
            b.hilbert.apply(&chroma, &mut quadrature, scratch);
            // Later by c: the subcarrier's phase there is fsc·c less.
            let (sin, cos) = libm::sincos(-std::f64::consts::TAU * c / b.cycle);
            let (sin, cos) = (sin as f32, cos as f32);
            for ((o, x), q) in line.iter_mut().zip(&chroma).zip(&quadrature) {
                *o += x * (cos - 1.0) - q * sin;
            }
        });
}

/// A line's timing from its sync reading `sync`, refined by its burst: the real burst arrives
/// late by the line's offset τ, so its phase lag is fsc·τ less what the samples show
/// (`deviation`, noise); that fixes the timing modulo a subcarrier cycle, and the sync picks the
/// cycle.
fn refine(b: &BurstTiming, tau: f64, deviation: f64, sync: f64) -> f64 {
    let from_burst = tau - deviation * b.cycle;
    from_burst + b.cycle * libm::round((sync - from_burst) / b.cycle)
}

/// The colour sequence: the fewest fields (1, 2, 4 or 8) after which the subcarrier phase at a
/// field's start, the field parity and PAL's V switch repeat. 2 (or 1, progressive) without a
/// subcarrier.
fn colour_sequence(format: &AnalogFormat) -> usize {
    let standard = format.line_standard;
    let interlaced = standard.is_interlaced();
    let lines_before = |k: u64| {
        if interlaced {
            (k / 2) * u64::from(standard.total_lines())
                + (k % 2) * u64::from(standard.lines_per_field()[0])
        } else {
            k * u64::from(standard.total_lines())
        }
    };
    let simple = if interlaced { 2 } else { 1 };
    let Some(system) = format.color_system else {
        return simple;
    };
    let Some(cpl) = system.cycles_per_line() else {
        return simple;
    };
    for k in [1u64, 2, 4, 8] {
        if interlaced && k % 2 == 1 {
            continue;
        }
        let lines = lines_before(k);
        let frac = (lines as f64 * cpl).rem_euclid(1.0);
        let phase_ok = frac.min(1.0 - frac) < 0.01;
        let switch_ok = !system.is_pal() || lines % 2 == 0;
        if phase_ok && switch_ok {
            return k as usize;
        }
    }
    8
}

/// `readings` with the gaps filled: linearly between the readings either side, held at the
/// ends. All `None` if there are none.
fn fill(readings: &[Option<f64>]) -> Vec<Option<f64>> {
    let known: Vec<(usize, f64)> = readings
        .iter()
        .enumerate()
        .filter_map(|(n, r)| r.map(|r| (n, r)))
        .collect();
    if known.is_empty() {
        return vec![None; readings.len()];
    }
    let mut k = 0;
    (0..readings.len())
        .map(|n| {
            while k + 1 < known.len() && known[k + 1].0 <= n {
                k += 1;
            }
            let (a, va) = known[k];
            Some(if n <= a || k + 1 == known.len() {
                va
            } else {
                let (b, vb) = known[k + 1];
                va + (vb - va) * (n - a) as f64 / (b - a) as f64
            })
        })
        .collect()
}

/// A copy of `stored` as field `index` (same parity and colour phase), read out on the
/// reference: no timing errors, no dropouts.
fn reindexed(stored: &AnalogField, index: u64) -> AnalogField {
    let mut out = AnalogField::new(*stored.format(), index).expect("a valid format");
    for ch in 0..stored.format().channel_count() {
        out.channel_mut(ch).copy_from_slice(stored.channel(ch));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_sequences() {
        let seq = |s| colour_sequence(&AnalogFormat::composite(s, 2));
        assert_eq!(seq(ColorSystem::NtscM), 4);
        assert_eq!(seq(ColorSystem::Pal), 8);
        assert_eq!(seq(ColorSystem::PalM), 8);
        assert_eq!(seq(ColorSystem::PalN), 8);
        assert_eq!(seq(ColorSystem::Secam), 2);
        assert_eq!(seq(ColorSystem::Mono525), 2);
        assert_eq!(seq(ColorSystem::Mono625), 2);
    }

    #[test]
    fn gaps_are_filled() {
        let r = [None, Some(1.0), None, None, Some(4.0), None];
        assert_eq!(fill(&r), [1.0, 1.0, 2.0, 3.0, 4.0, 4.0].map(Some).to_vec());
        assert_eq!(fill(&[None, None]), vec![None, None]);
    }
}
