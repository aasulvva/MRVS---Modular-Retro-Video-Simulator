//! Y/C separation at baseband: the notch, the line combs and the adaptive frame comb (and
//! Transform PAL, in [`super::transform`]).
//!
//! Each line's chroma band is brought to baseband (U and V, the PAL switch taken out) against
//! the exact subcarrier. A comb is then a weighted sum of neighbouring lines' baseband chroma:
//! on NTSC this is exactly the classic modulated comb, and luma at fsc cancels only where the
//! neighbour's subcarrier is inverted. Luma is the input minus the remodulated chroma.

use std::collections::VecDeque;

use mrvs_core::module::History;
use mrvs_core::signal::{AnalogField, SignalForm};
use mrvs_core::standards::{ColorSystem, LineStandard, Subcarrier};
use mrvs_dsp::fir::{Align, Fir, FirScratch};
use mrvs_dsp::hilbert::Hilbert;
use mrvs_dsp::resample::Interpolator;
use rayon::prelude::*;

use super::Separation;
use super::transform::{TransformDims, TransformPal};
use crate::composite::baseband::{Carrier, modulate_uv, rotate, to_uv};
use crate::encode::v_switch;
use crate::raster::Raster;

/// How far (in cycles) a neighbour's subcarrier may be from inverted for a comb to use it.
/// The notch luma's trap: a stagger-tuned pair of LC traps this far either side of fsc, each
/// [`TRAP_WIDTH_HZ`] wide at −3 dB: at least 16 dB down across fsc ± 0.5 MHz, −6 dB near
/// fsc ± 1 MHz. Causal, as the circuit is, so it rings (at fsc) only after an edge.
const TRAP_STAGGER_HZ: f64 = 0.3e6;
const TRAP_WIDTH_HZ: f64 = 2.2e6;

const INVERTED_TOLERANCE: f64 = 0.01;
/// The frame comb's time-base check, degrees of subcarrier: a frame further from this line than
/// the first figure still combs; past the second the line comb takes over (with a blend between).
const FRAME_PHASE_DEG: (f64, f64) = (5.0, 10.0);

/// The fraction of a cycle the subcarrier moves over `lines` lines, in [0, 1).
fn phase_step(system: ColorSystem, lines: u64) -> Option<f64> {
    let Some(Subcarrier::Qam {
        cycles_per_line: (n, d),
    }) = system.subcarrier()
    else {
        return None;
    };
    let rem = (u128::from(lines) * u128::from(n)) % u128::from(d);
    Some(rem as f64 / d as f64)
}

/// Whether a neighbour `lines` lines away has its subcarrier inverted and (on PAL) the same V
/// switch, so a comb can cancel luma against it.
fn inverts(system: ColorSystem, lines: u64) -> bool {
    let same_switch = !system.is_pal() || lines.is_multiple_of(2);
    phase_step(system, lines).is_some_and(|p| (p - 0.5).abs() < INVERTED_TOLERANCE) && same_switch
}

/// The line comb's distance: the nearest line (up to four away) with inverted subcarrier and
/// the same V switch. NTSC: 1; PAL, PAL-M and PAL-N: 2; the hybrids: none.
pub fn comb_distance(system: ColorSystem) -> Option<u32> {
    (1..=4).find(|&d| inverts(system, u64::from(d)))
}

/// The frame comb's distance in fields (or progressive frames): the nearest frame (up to two
/// away) with inverted subcarrier and the same V switch. NTSC: 2 fields; PAL, PAL-M and PAL-N:
/// 4; 240p and 288p and the hybrids: none.
pub fn frame_distance(system: ColorSystem, standard: LineStandard) -> Option<u32> {
    let per_frame = u64::from(standard.total_lines());
    let fields_per_frame = if standard.is_interlaced() { 2 } else { 1 };
    (1..=2u32)
        .find(|&k| inverts(system, per_frame * u64::from(k)))
        .map(|k| k * fields_per_frame)
}

/// One line's chroma at baseband (over the whole line).
#[derive(Debug, Clone)]
struct Base {
    u: Vec<f32>,
    v: Vec<f32>,
    /// The input low-passed for motion detection (adaptive 3D only).
    motion: Option<Vec<f32>>,
}

/// A field with its lines' baseband chroma.
#[derive(Debug)]
pub(super) struct Prepared {
    pub field: AnalogField,
    lines: Vec<Option<Base>>,
}

/// One separated line: luma (the whole line, in the input's volts) and baseband chroma (U and
/// V, the PAL switch taken out; only the active window is meaningful).
#[derive(Debug, Clone)]
pub(super) struct Split {
    pub y: Vec<f32>,
    pub u: Vec<f32>,
    pub v: Vec<f32>,
}

/// What the separator really does on this input, after the fallbacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resolved {
    /// The line comb's distance and whether it uses three lines (`None`: the notch).
    pub comb: Option<(u32, bool)>,
    /// The frame comb's distance in fields (`None`: no frame comb).
    pub frame: Option<u32>,
    /// Transform PAL, in place of the combs.
    pub transform: Option<TransformDims>,
}

/// A field's Transform PAL chroma, by line.
type Chroma = Vec<Option<Vec<f32>>>;

/// The Y/C separator shared by the decoder and [`super::YcSplitter`].
pub(super) struct Separator {
    system: ColorSystem,
    raster: Raster,
    svideo: bool,
    resolved: Resolved,
    band: Fir,
    hilbert: Hilbert,
    notch: Fir,
    motion_lp: Option<Fir>,
    interpolator: Interpolator,
    /// Motion (volts of low-passed difference) at which the frame comb starts to fade out; at
    /// twice it, it is gone.
    motion_threshold_v: f32,
    /// Subcarrier cycles per sample.
    fsc_per_sample: f64,
    transform: Option<TransformPal>,
    history: History<Prepared>,
}

/// The notch luma filter: see [`TRAP_STAGGER_HZ`].
fn trap(fs: f64, fsc: f64) -> Fir {
    let sections = [-TRAP_STAGGER_HZ, TRAP_STAGGER_HZ].map(|d| {
        let f0 = fsc + d;
        mrvs_dsp::iir::analog::trap(f0, f0 / TRAP_WIDTH_HZ)
    });
    Fir::from_analog(fs, &sections, 50.0, Align::Centre)
}

impl Separator {
    /// `band_half_mhz`: half the chroma band-pass width around fsc. `transform_threshold`:
    /// Transform PAL's similarity threshold (0–1).
    pub fn new(
        raster: Raster,
        separation: Separation,
        band_half_mhz: f64,
        motion_threshold_v: f64,
        transform_threshold: f64,
    ) -> Separator {
        let format = *raster.format();
        let system = format.color_system.expect("an encoded input");
        let svideo = format.form == SignalForm::SVideo;
        let comb = comb_distance(system);
        let frame = frame_distance(system, format.line_standard);
        let resolved = |comb: Option<(u32, bool)>, frame| Resolved {
            comb,
            frame,
            transform: None,
        };
        // Transform PAL, where the system has it; otherwise the comb it replaces.
        let transform = match (svideo, separation) {
            (false, Separation::TransformPal2D) => {
                TransformPal::new(raster.clone(), TransformDims::TwoD, transform_threshold)
            }
            (false, Separation::TransformPal3D) => {
                TransformPal::new(raster.clone(), TransformDims::ThreeD, transform_threshold)
            }
            _ => None,
        };
        let resolved = if svideo {
            resolved(None, None)
        } else if let Some(t) = &transform {
            Resolved {
                transform: Some(t.dims()),
                ..resolved(None, None)
            }
        } else {
            match separation {
                Separation::Notch => resolved(None, None),
                Separation::Comb2Line => resolved(comb.map(|d| (d, false)), None),
                Separation::Comb3Line | Separation::TransformPal2D => {
                    resolved(comb.map(|d| (d, true)), None)
                }
                Separation::Adaptive3D | Separation::TransformPal3D => {
                    resolved(comb.map(|d| (d, true)), frame)
                }
            }
        };
        let fs = raster.fs_mhz() * 1e6;
        let fsc = system.fsc().expect("a colour system").to_f64();
        let half = band_half_mhz * 1e6;
        let (before, after) = match &transform {
            Some(t) => (0, t.latency()),
            None => {
                let k = resolved.frame.unwrap_or(0) as usize;
                (k, k)
            }
        };
        Separator {
            system,
            svideo,
            resolved,
            band: Fir::bandpass(fs, fsc - half, fsc + half, 0.6e6, 50.0),
            hilbert: Hilbert::new(fs, 0.5e6, 50.0),
            notch: trap(fs, fsc),
            motion_lp: resolved.frame.map(|_| Fir::lowpass(fs, 1.0e6, 1.0e6, 50.0)),
            interpolator: Interpolator::new(),
            motion_threshold_v: motion_threshold_v as f32,
            fsc_per_sample: fsc / fs,
            transform,
            history: History::new(before, after),
            raster,
        }
    }

    pub fn resolved(&self) -> Resolved {
        self.resolved
    }

    /// Fields of output delay.
    pub fn latency(&self) -> usize {
        self.history.latency()
    }

    /// Adds `field`; calls `emit` with each field that becomes current and its separated
    /// lines (`None` for lines without picture).
    pub fn push(
        &mut self,
        field: AnalogField,
        mut emit: impl FnMut(&AnalogField, Vec<Option<Split>>),
    ) {
        let prepared = match &mut self.transform {
            Some(t) => {
                t.push(&field);
                Prepared {
                    field,
                    lines: Vec::new(),
                }
            }
            None => self.prepare(field),
        };
        if self.history.push(prepared).is_some() {
            let chroma = self.transform.as_mut().map(|t| t.take().expect("in step"));
            let lines = self.separate(&self.history, chroma);
            emit(&self.history.get(0).expect("current").field, lines);
        }
    }

    /// At the end of the stream: emits the fields still held back.
    pub fn finish(&mut self, mut emit: impl FnMut(&AnalogField, Vec<Option<Split>>)) {
        let mut chroma: VecDeque<Chroma> = VecDeque::new();
        if let Some(t) = &mut self.transform {
            t.finish();
            chroma.extend(std::iter::from_fn(|| t.take()));
        }
        let mut history = std::mem::replace(&mut self.history, History::new(0, 0));
        history.drain(|h, _| {
            let lines = self.separate(h, chroma.pop_front());
            emit(&h.get(0).expect("current").field, lines);
        });
        self.history = history;
    }

    fn chroma_channel(&self) -> usize {
        usize::from(self.svideo)
    }

    /// Brings every line with sync or picture to baseband.
    fn prepare(&self, field: AnalogField) -> Prepared {
        let fim = field.field_in_frame();
        let spl = field.samples_per_line();
        let ch = self.chroma_channel();
        let lines = (0..field.line_count())
            .into_par_iter()
            .map_init(FirScratch::default, |scratch, n| {
                let line = self.raster.frame_line(fim, n);
                if !self.raster.has_hsync(line) && self.raster.active(line).is_none() {
                    return None;
                }
                let x = field.line(ch, n);
                let len = x.len();
                let mut bp = vec![0.0f32; len];
                self.band.apply(x, &mut bp, scratch);
                let mut h = vec![0.0f32; len];
                self.hilbert.apply(&bp, &mut h, scratch);
                let abs = field.absolute_line(n);
                let carrier = Carrier::for_line(self.system, abs, spl);
                let (mut u, mut v) = (vec![0.0f32; len], vec![0.0f32; len]);
                to_uv(
                    &bp,
                    &h,
                    &carrier,
                    v_switch(self.system, abs) as f32,
                    &mut u,
                    &mut v,
                );
                let motion = self.motion_lp.as_ref().map(|lp| {
                    let mut m = vec![0.0f32; len];
                    lp.apply(x, &mut m, scratch);
                    m
                });
                Some(Base { u, v, motion })
            })
            .collect();
        Prepared { field, lines }
    }

    /// Separates the current field of `h` (with its Transform PAL chroma, if that is in use).
    fn separate(&self, h: &History<Prepared>, chroma: Option<Chroma>) -> Vec<Option<Split>> {
        let cur = h.get(0).expect("current");
        if self.transform.is_some() {
            return self.separate_transform(&cur.field, chroma.expect("Transform PAL chroma"));
        }
        let field = &cur.field;
        let fim = field.field_in_frame();
        let spl = field.samples_per_line();
        let k = self.resolved.frame.map(i64::from);
        let frames: Vec<Option<&Prepared>> = match k {
            Some(k) => vec![h.get(-k), h.get(k)],
            None => vec![],
        };
        (0..field.line_count())
            .into_par_iter()
            .map_init(FirScratch::default, |scratch, n| {
                let line = self.raster.frame_line(fim, n);
                self.raster.active(line)?;
                let base = cur.lines[n as usize].as_ref()?;
                let x = field.line(0, n);
                if self.svideo {
                    return Some(Split {
                        y: x.to_vec(),
                        u: base.u.clone(),
                        v: base.v.clone(),
                    });
                }
                let tau = field.timing_offsets()[n as usize];
                // A neighbour, aligned with this line the way a fixed delay line sees it.
                let neighbour = |p: &Prepared, m: u32| -> Option<(Vec<f32>, Vec<f32>)> {
                    let b = p.lines.get(m as usize)?.as_ref()?;
                    let delta = f64::from(p.field.timing_offsets()[m as usize] - tau);
                    Some(self.align(b, delta, v_switch(self.system, p.field.absolute_line(m))))
                };
                // The line comb (or the band-passed chroma alone).
                let (mut u, mut v) = (base.u.clone(), base.v.clone());
                if let Some((d, three)) = self.resolved.comb {
                    let before = n.checked_sub(d).and_then(|m| neighbour(cur, m));
                    let after = if three { neighbour(cur, n + d) } else { None };
                    comb(&mut u, &mut v, &[before, after]);
                }
                // Luma of the line comb (or the notch).
                let y2 = if self.resolved.comb.is_none() {
                    let mut y = vec![0.0f32; x.len()];
                    self.notch.apply(x, &mut y, scratch);
                    y
                } else {
                    self.minus_chroma(x, &u, &v, field.absolute_line(n), spl)
                };
                if frames.is_empty() {
                    return Some(Split { y: y2, u, v });
                }
                // The frame comb: chroma at baseband like the line comb; luma the full-band
                // average of the frames (their subcarrier is inverted, so all of the chroma,
                // sidebands too, cancels), each aligned the way a frame store sees it.
                let others: Vec<Option<(Vec<f32>, Vec<f32>)>> = frames
                    .iter()
                    .map(|p| p.and_then(|p| neighbour(p, n)))
                    .collect();
                let (mut u3, mut v3) = (base.u.clone(), base.v.clone());
                comb(&mut u3, &mut v3, &others);
                let raw: Vec<Vec<f32>> = frames
                    .iter()
                    .flatten()
                    .filter(|p| p.lines.get(n as usize).is_some_and(Option::is_some))
                    .map(|p| {
                        let delta = f64::from(p.field.timing_offsets()[n as usize] - tau);
                        let line = p.field.line(0, n);
                        if delta == 0.0 {
                            line.to_vec()
                        } else {
                            let mut out = vec![0.0f32; line.len()];
                            self.interpolator.fractional_delay(line, delta, &mut out);
                            out
                        }
                    })
                    .collect();
                let mut y3 = x.to_vec();
                if !raw.is_empty() {
                    let w_other = 0.5 / raw.len() as f32;
                    for (i, o) in y3.iter_mut().enumerate() {
                        *o = 0.5 * x[i] + raw.iter().map(|r| w_other * r[i]).sum::<f32>();
                    }
                }
                let k = self.motion(base, &frames, n, tau);
                let mut y = y2;
                for i in 0..u.len() {
                    u[i] = k[i] * u[i] + (1.0 - k[i]) * u3[i];
                    v[i] = k[i] * v[i] + (1.0 - k[i]) * v3[i];
                    y[i] = k[i] * y[i] + (1.0 - k[i]) * y3[i];
                }
                Some(Split { y, u, v })
            })
            .collect()
    }

    /// Transform PAL: luma is the input minus the chroma, and the chroma is brought to
    /// baseband as it is.
    fn separate_transform(&self, field: &AnalogField, chroma: Chroma) -> Vec<Option<Split>> {
        let fim = field.field_in_frame();
        let spl = field.samples_per_line();
        chroma
            .into_par_iter()
            .enumerate()
            .map_init(FirScratch::default, |scratch, (n, c)| {
                let n = n as u32;
                self.raster.active(self.raster.frame_line(fim, n))?;
                let c = c?;
                let x = field.line(0, n);
                let y = x.iter().zip(&c).map(|(a, b)| a - b).collect();
                let mut h = vec![0.0f32; c.len()];
                self.hilbert.apply(&c, &mut h, scratch);
                let abs = field.absolute_line(n);
                let carrier = Carrier::for_line(self.system, abs, spl);
                let (mut u, mut v) = (vec![0.0f32; c.len()], vec![0.0f32; c.len()]);
                let switch = v_switch(self.system, abs) as f32;
                to_uv(&c, &h, &carrier, switch, &mut u, &mut v);
                Some(Split { y, u, v })
            })
            .collect()
    }

    /// `x` minus the chroma `u`, `v` put back on the subcarrier of absolute line `abs`.
    fn minus_chroma(&self, x: &[f32], u: &[f32], v: &[f32], abs: u64, spl: u32) -> Vec<f32> {
        let carrier = Carrier::for_line(self.system, abs, spl);
        let mut c = vec![0.0f32; x.len()];
        modulate_uv(u, v, &carrier, v_switch(self.system, abs) as f32, &mut c);
        x.iter().zip(&c).map(|(a, b)| a - b).collect()
    }

    /// A neighbour's baseband chroma as this line's comb sees it: `delta` samples later and
    /// turned by the subcarrier's phase over that time.
    fn align(&self, b: &Base, delta: f64, switch: f64) -> (Vec<f32>, Vec<f32>) {
        let (mut u, mut v) = (b.u.clone(), b.v.clone());
        if delta != 0.0 {
            self.interpolator.fractional_delay(&b.u, delta, &mut u);
            self.interpolator.fractional_delay(&b.v, delta, &mut v);
            // A late line's subcarrier is behind by fsc·Δ (in the physical U/±V plane).
            let deg = -360.0 * self.fsc_per_sample * delta;
            rotate(&mut u, &mut v, switch * deg, 1.0);
        }
        (u, v)
    }

    /// The frame comb's weight per sample: 0 where the picture is still (use the frame comb),
    /// 1 where it moves (use the line comb). Each frame's line is compared as the frame store
    /// holds it, aligned like the comb's (this line's timing offset is `tau`): a time-base
    /// wander between the frames (a line TBC leaves the slow one) moves the edges, the detector
    /// sees them as motion, and the line comb takes over there instead of the frame comb
    /// averaging two edges apart into luma and cross-colour.
    ///
    /// The detector reads luma below 1 MHz, so it can't see the chroma of a frame that arrives
    /// a fraction of a subcarrier cycle off, which doesn't cancel. As a real 3D decoder's
    /// non-standard-signal check does (it switches a VCR's playback to the line comb), a line
    /// whose frames are further off than [`FRAME_PHASE_DEG`] goes to the line comb whole.
    fn motion(&self, base: &Base, frames: &[Option<&Prepared>], n: u32, tau: f32) -> Vec<f32> {
        let here = base
            .motion
            .as_ref()
            .expect("motion is prepared with a frame comb");
        let mut m = vec![0.0f32; here.len()];
        let mut any = false;
        let mut worst_delta = 0.0f64;
        for p in frames.iter().flatten() {
            let Some(Some(b)) = p.lines.get(n as usize) else {
                continue;
            };
            let other = b.motion.as_ref().expect("motion is prepared");
            let delta = f64::from(p.field.timing_offsets()[n as usize] - tau);
            worst_delta = worst_delta.max(delta.abs());
            let shifted;
            let other = if delta == 0.0 {
                other
            } else {
                let mut out = vec![0.0f32; other.len()];
                self.interpolator.fractional_delay(other, delta, &mut out);
                shifted = out;
                &shifted
            };
            any = true;
            for (o, (a, b)) in m.iter_mut().zip(here.iter().zip(other)) {
                *o = o.max((a - b).abs());
            }
        }
        if !any {
            return vec![1.0; here.len()];
        }
        let phase = 360.0 * self.fsc_per_sample * worst_delta;
        let (lo, hi) = FRAME_PHASE_DEG;
        let unstable = ((phase - lo) / (hi - lo)).clamp(0.0, 1.0) as f32;
        // Spread over about a microsecond, then map to 0–1.
        let w = (self.raster.fs_mhz() as usize).max(1);
        let smoothed = box_max(&m, w);
        let t = self.motion_threshold_v;
        smoothed
            .iter()
            .map(|d| ((d - t) / t).clamp(0.0, 1.0).max(unstable))
            .collect()
    }
}

/// Combs `u`, `v` (the current line) with `others` at weights ¼ ½ ¼ (or ½ ½ with one).
fn comb(u: &mut [f32], v: &mut [f32], others: &[Option<(Vec<f32>, Vec<f32>)>]) {
    let present: Vec<&(Vec<f32>, Vec<f32>)> = others.iter().flatten().collect();
    if present.is_empty() {
        return;
    }
    // The line itself always weighs ½; the others share the rest.
    let w_self = 0.5;
    let w_other = (1.0 - w_self) / present.len() as f32;
    for i in 0..u.len() {
        let (mut a, mut b) = (w_self * u[i], w_self * v[i]);
        for (ou, ov) in &present {
            a += w_other * ou[i];
            b += w_other * ov[i];
        }
        u[i] = a;
        v[i] = b;
    }
}

/// The largest value within `w` samples either side.
fn box_max(x: &[f32], w: usize) -> Vec<f32> {
    (0..x.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(w), (i + w + 1).min(x.len()));
            x[a..b].iter().fold(0.0f32, |m, v| m.max(*v))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The notch luma's trap pair: 16 dB down or more across fsc ± 0.5 MHz, about −6 dB at
    /// ± 1 MHz, flat at low frequencies; and a step through it moves nothing ahead of itself.
    #[test]
    fn the_trap_rings_only_after_an_edge() {
        use mrvs_dsp::response::FrequencyResponse;
        let fs = 54.0e6;
        for fsc in [3_579_545.0, 4_433_618.75] {
            let trap = trap(fs, fsc);
            let db = |f: f64| mrvs_dsp::math::db(trap.response(f, fs).norm());
            for k in -5..=5 {
                let f = fsc + f64::from(k) * 0.1e6;
                assert!(db(f) < -16.0, "{} dB at {f}", db(f));
            }
            for f in [fsc - 1.0e6, fsc + 1.0e6] {
                assert!((-9.0..-4.0).contains(&db(f)), "{} dB at {f}", db(f));
            }
            assert!(
                db(0.0).abs() < 0.01 && db(1.0e6).abs() < 1.0,
                "{}",
                db(1.0e6)
            );
            let at = 400;
            let x: Vec<f32> = (0..1000).map(|i| if i < at { 0.0 } else { 1.0 }).collect();
            let y = trap.apply_vec(&x);
            assert!(y[..at - trap.delay()].iter().all(|v| v.abs() < 1e-6));
        }
    }

    #[test]
    fn comb_distances_come_from_the_system() {
        use ColorSystem::*;
        assert_eq!(comb_distance(NtscM), Some(1));
        assert_eq!(comb_distance(NtscJ), Some(1));
        for system in [Pal, PalM, PalN] {
            assert_eq!(comb_distance(system), Some(2), "{system:?}");
        }
        for system in [Pal60, Ntsc443, Ntsc50] {
            assert_eq!(comb_distance(system), None, "{system:?}");
        }
        assert_eq!(frame_distance(NtscM, LineStandard::Sd525), Some(2));
        assert_eq!(frame_distance(Pal, LineStandard::Sd625), Some(4));
        assert_eq!(frame_distance(PalM, LineStandard::Sd525), Some(4));
        assert_eq!(frame_distance(PalN, LineStandard::Sd625), Some(4));
        assert_eq!(
            frame_distance(NtscM, LineStandard::P240 { lines: 262 }),
            None
        );
        assert_eq!(frame_distance(Pal60, LineStandard::Sd525), None);
        assert_eq!(frame_distance(Ntsc50, LineStandard::Sd625), None);
    }
}
