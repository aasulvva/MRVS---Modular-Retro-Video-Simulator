//! The colour-under (heterodyne) tape engine (ARCHITECTURE §4): VHS, S-VHS, Betamax, Video8,
//! Hi8, U-matic, Philips VCR and Video 2000 are each a [`ColourUnderFormat`].
//!
//! A field is recorded onto its own track and played back, as a deck does it:
//!
//! 1. **Record** (`record`): luma is low-passed, its sync tip brought to nominal (AGC),
//!    pre-emphasised (level-dependent), clipped and frequency-modulated, then high-passed out of
//!    the colour-under band. SECAM's FM chroma is mixed down against a fixed oscillator
//!    (MESECAM). QAM chroma is band-limited to U/V at baseband against the exact
//!    subcarrier phase, its burst brought to nominal (ACC), turned by the head's per-line phase
//!    scheme (counted along the track) and put on the colour-under carrier, whose phase is exact too (cycles per line as a
//!    fraction, from the absolute line). The two are summed.
//! 2. **Tape and heads** (`channel`, `impair`): the gap and spacing losses, the neighbouring
//!    track's crosstalk (the previous field, recorded by the other head, through the azimuth loss
//!    as well) and white RF noise; and the tape's and the deck's condition ([`Condition`]):
//!    dropouts, time-base errors and the head switch, tracking, head wear and clogs.
//! 3. **Playback** (`playback`): an equaliser undoes the nominal head losses (up to its
//!    largest boost); luma is high-passed, FM-demodulated, low-passed and de-emphasised. Chroma
//!    is heterodyned back to baseband, the playing head's rotation undone, averaged with the
//!    line one or two before (the comb: the neighbour's crosstalk turns 180° over that
//!    distance and cancels, and the vertical chroma resolution halves), its burst brought to nominal, and put back on a
//!    crystal-stable subcarrier: its phase is the exact one at each sample's *actual* time, the
//!    line's timing offset included, as the deck's AFC and APC make it.
//!
//! The record path's APC follows the input's burst in absolute time, so another deck's output
//! records cleanly; the built-in TBC ([`DeckSettings::tbc`]) corrects the timing and keeps the
//! chroma on the subcarrier.
//!
//! The RF runs at 4 × 13.5 MHz (or the input's rate, if higher), line-locked. Input and output
//! are S-Video at the input's rate; the deck modules ([`crate::modules::colour_under`]) split
//! composite and sum the output.

mod channel;
pub mod format;
mod impair;
mod playback;
mod record;

pub use format::{
    ChromaUnder, ColourUnderFormat, Detail, Emphasis, HeadModel, LumaFm, PhaseScheme, RecordedTone,
    SecamUnder, Speed, ToneKind, head_of,
};
pub use impair::Condition;

use mrvs_core::error::CoreError;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SyncType};
use mrvs_core::standards::{ColorSystem, LineStandard, SampleRate};
use mrvs_dsp::pll::TrackingLoop;
use mrvs_dsp::resample::Interpolator;
use mrvs_video::raster::Raster;
use mrvs_video::tbc::TbcMode;

use channel::Channel;
use impair::Impairments;
use playback::Playback;
use record::Record;

/// The RF's sample rate multiplier (× 13.5 MHz) unless the input's is higher.
pub const RF_MULTIPLIER: u32 = 4;

/// What isn't part of the format: the deck's playback settings and the tape's condition.
#[derive(Debug, Clone, PartialEq)]
pub struct DeckSettings {
    /// The playback comb, where the format has one.
    pub comb: bool,
    /// Scales the RF noise (0: none).
    pub noise: f64,
    /// Scales the neighbouring track's crosstalk (0: none).
    pub crosstalk: f64,
    /// Dropouts, time-base error, tracking, head wear and clogging (default: none).
    pub condition: Condition,
    /// The deck's built-in TBC. It works on Y and on the chroma at baseband, as in-deck TBCs
    /// did, so the corrected timing keeps the chroma on a stable subcarrier: a line TBC leaves
    /// the slow wander (the timing a loop of [`LINE_TBC_LINES`] follows), a full one nothing.
    pub tbc: TbcMode,
    /// Chroma noise reduction on playback (VHS HQ's CNR): a recursive line comb on the chroma
    /// at baseband whose correction is limited, so it acts on noise and small changes only.
    pub cnr: bool,
    /// How late the chroma comes out against the luma, s (consumer decks: about 0.1 µs, the
    /// colour bleeding to the right).
    pub chroma_delay_s: f64,
    /// The RF's sample rate as a multiple of 13.5 MHz, unless the input's is higher:
    /// [`RF_MULTIPLIER`], or 2 for a fast preview ([`mrvs_core::module::Quality::Fast`]); the
    /// highest FM carrier (Hi8's 7.7 MHz white) still sits well below 13.5 MHz.
    pub rf_multiplier: u32,
    /// Scales the recorded AFM carrier's level (1: nominal; more: a misaligned deck).
    pub afm: f64,
    /// Scales the recorded ATF pilots' level.
    pub atf: f64,
}

/// The line TBC's reference loop, lines (as `mrvs_video::tbc`'s).
pub const LINE_TBC_LINES: f64 = 100.0;

impl Default for DeckSettings {
    fn default() -> Self {
        DeckSettings {
            comb: true,
            noise: 1.0,
            crosstalk: 1.0,
            condition: Condition::default(),
            tbc: TbcMode::None,
            cnr: false,
            chroma_delay_s: 0.0,
            rf_multiplier: RF_MULTIPLIER,
            afm: 1.0,
            atf: 1.0,
        }
    }
}

/// What a field's lines need from the field: where they are in the stream and which head.
pub(crate) struct Lines<'a> {
    pub field: &'a AnalogField,
    /// Samples per line at the RF rate.
    pub spl: usize,
    pub head: u8,
}

impl Lines<'_> {
    pub fn count(&self) -> usize {
        self.field.line_count() as usize
    }

    pub fn abs(&self, n: usize) -> u64 {
        self.field.absolute_line(n as u32)
    }
}

/// The colour-under carrier's phase in turns at sample `i` of absolute line `abs`, exactly:
/// (p/q)·(abs + i/spl) cycles, modulo 1.
pub(crate) fn under_turns((p, q): (u64, u64), abs: u64, i: usize, spl: usize) -> f64 {
    let den = u128::from(q) * spl as u128;
    let num = u128::from(p) * (u128::from(abs) * spl as u128 + i as u128);
    (num % den) as f64 / den as f64
}

/// What a generation's seeder streams are or'ed with (generation 0: nothing, so its streams are
/// the plain tags).
fn generation_tag(generation: u32) -> u32 {
    generation << 16
}

/// The QAM colour system the chroma path works in, or `None` for B/W.
fn qam(format: &AnalogFormat) -> Option<ColorSystem> {
    format.color_system.filter(|s| s.subcarrier().is_some())
}

/// One deck recording and playing back a colour-under format: S-Video in, S-Video out, one
/// field at a time, in order (the previous field is the next one's neighbouring track).
pub struct ColourUnder {
    input: AnalogFormat,
    spl_in: usize,
    spl_rf: usize,
    record: Record,
    channel: Channel,
    impairments: Impairments,
    playback: Playback,
    interp: Interpolator,
    /// The input's sample rate, Hz.
    fs_in: f64,
    tbc: TbcMode,
    /// The line TBC's reference.
    reference: TrackingLoop,
    /// The previous field's recorded RF: the neighbouring track.
    previous: Option<Vec<f32>>,
    /// Takes a dub pair in (see [`ColourUnder::with_dub`]).
    dub_in: bool,
    /// Hands a dub pair on.
    dub_out: bool,
    /// The RF rate, Hz, raster and settings the playback was built from (to rebuild it for
    /// another deck: see [`ColourUnder::played_on`]).
    fs: f64,
    raster: Raster,
    settings: DeckSettings,
    /// The parameter set the tape was recorded on.
    recorded: ColourUnderFormat,
}

impl ColourUnder {
    /// A deck for S-Video `input` on `format` at `speed`, the `generation`th copy (0: the
    /// first recording; each has its own random streams). Refuses anything but S-Video with
    /// embedded sync on the format's line rate, and colour systems other than QAM, B/W and (where
    /// the format has a way to record it) SECAM.
    pub fn new(
        input: AnalogFormat,
        format: &ColourUnderFormat,
        speed: &Speed,
        settings: &DeckSettings,
        generation: u32,
    ) -> Result<ColourUnder, CoreError> {
        input.validate()?;
        if input.form != SignalForm::SVideo || input.sync != SyncType::Embedded {
            return Err(CoreError::Incompatible(
                "the colour-under engine takes S-Video with embedded sync".into(),
            ));
        }
        let lines = match input.line_standard {
            LineStandard::Sd525 | LineStandard::P240 { .. } => 525,
            LineStandard::Sd625 | LineStandard::P288 { .. } => 625,
            other => {
                return Err(CoreError::Incompatible(format!(
                    "{} records standard definition, not {other:?}",
                    format.name
                )));
            }
        };
        if lines != format.lines {
            return Err(CoreError::Incompatible(format!(
                "this {} parameter set is for {} lines, not {lines}",
                format.name, format.lines
            )));
        }
        let system = input.color_system;
        let secam = system == Some(ColorSystem::Secam) && format.chroma.secam.is_some();
        if system.is_some_and(|s| s.subcarrier().is_none() && !s.is_monochrome()) && !secam {
            return Err(CoreError::Incompatible(format!(
                "{} records QAM colour (NTSC, PAL) or B/W here, not {system:?}",
                format.name
            )));
        }
        let rf_format = AnalogFormat {
            sample_rate: SampleRate::for_standard(
                input.line_standard,
                input
                    .sample_rate
                    .multiplier
                    .max(settings.rf_multiplier.max(1)),
            ),
            ..input
        };
        let raster = Raster::new(rf_format)?;
        let spl_in = input.samples_per_line()? as usize;
        let spl_rf = rf_format.samples_per_line()? as usize;
        let fs = rf_format.sample_rate.hz().to_f64();
        let (p, q) = format.chroma.cycles_per_line;
        let tag = generation_tag(generation);
        Ok(ColourUnder {
            input,
            spl_in,
            spl_rf,
            record: Record::new(fs, &raster, format, settings),
            channel: Channel::new(fs, format, speed, settings, tag),
            impairments: Impairments::new(
                &settings.condition,
                fs,
                spl_rf,
                format.lines,
                p as f64 / q as f64,
                format.head_switch_lines,
                tag,
            )
            .with_guard(speed.guard_um / speed.track_um),
            playback: Playback::new(fs, &raster, format, settings),
            interp: Interpolator::new(),
            fs_in: input.sample_rate.hz().to_f64(),
            tbc: settings.tbc,
            reference: TrackingLoop::with_time_constant(LINE_TBC_LINES),
            previous: None,
            dub_in: false,
            dub_out: false,
            fs,
            raster,
            settings: settings.clone(),
            recorded: format.clone(),
        })
    }

    /// The tape plays on a deck built for `deck`, another parameter set of the same format
    /// (U-matic: another band). The recording, channel and impairments stay the tape's; the
    /// head stays the recording's (approximate: U-matic's bands differ there only in wear).
    /// Where `deck` differs from the recording, the deck clamps its demodulated luma to the
    /// sync tip, and kills the colour if the colour-under isn't where it looks for it.
    pub fn played_on(mut self, deck: &ColourUnderFormat) -> ColourUnder {
        if *deck == self.recorded {
            return self;
        }
        self.playback =
            Playback::new(self.fs, &self.raster, deck, &self.settings).reading(&self.recorded);
        self
    }

    /// U-matic's dub link (Y/688): `input`, the field's second channel is another deck's
    /// colour-under band (its dub output) instead of chroma on the subcarrier, recorded as it
    /// is; `output`, the deck hands on such a pair, its timing as played (the built-in TBC
    /// can't take it) and the dropouts left in the picture (the next deck's detector can't
    /// see them).
    pub fn with_dub(mut self, input: bool, output: bool) -> ColourUnder {
        self.dub_in = input;
        self.dub_out = output;
        self
    }

    pub fn format(&self) -> AnalogFormat {
        self.input
    }

    /// Records `field` (S-Video) and plays it back. The output keeps the input's timing offsets
    /// and dropout map, plus the deck's own: its timing error (less what its TBC corrects), and
    /// the dropouts its detector flags.
    pub fn process(
        &mut self,
        field: &AnalogField,
        seeder: &Seeder,
    ) -> Result<AnalogField, CoreError> {
        let lines = Lines {
            field,
            spl: self.spl_rf,
            head: head_of(field.field_index()),
        };
        let (y, c) = rayon::join(|| self.up(field.channel(0)), || self.up(field.channel(1)));
        let rf = if self.dub_in {
            self.record.process_dub(&lines, &y, &c)
        } else {
            self.record.process(&lines, &y, &c)
        };
        let imp = self.impairments.field(&lines, seeder);
        let played = self
            .channel
            .play(&lines, &rf, self.previous.as_deref(), &imp, seeder);
        self.previous = Some(rf);
        let mut offsets: Vec<f64> = field
            .timing_offsets()
            .iter()
            .zip(&imp.timing_s)
            .map(|(o, tau)| f64::from(*o) + tau * self.fs_in)
            .collect();
        match self.tbc {
            _ if self.dub_out => {}
            TbcMode::None => {}
            TbcMode::Line => offsets
                .iter_mut()
                .for_each(|o| *o = self.reference.update(*o)),
            TbcMode::Full => offsets.fill(0.0),
        }
        let ratio = self.spl_rf as f64 / self.spl_in as f64;
        let rf_offsets: Vec<f64> = offsets.iter().map(|o| o * ratio).collect();
        let (y, c) = if self.dub_out {
            self.playback.dub(&lines, &played)
        } else {
            self.playback
                .process(&lines, &played, &rf_offsets, &imp.hue_turns)
        };
        let mut out = AnalogField::new(self.input, field.field_index())?;
        let (y, c) = rayon::join(|| self.down(&y), || self.down(&c));
        out.channel_mut(0).copy_from_slice(&y);
        out.channel_mut(1).copy_from_slice(&c);
        out.copy_playback_from(field);
        for (o, v) in out.timing_offsets_mut().iter_mut().zip(&offsets) {
            *o = *v as f32;
        }
        if self.dub_out {
            out.clear_dropouts();
            return Ok(out);
        }
        // The detector's flags, at the input's rate, line by line.
        let (spl_rf, spl_in) = (self.spl_rf, self.spl_in);
        for span in &imp.dropouts {
            let mut at = span.start;
            while at < span.end {
                let line = at / spl_rf;
                let end = span.end.min((line + 1) * spl_rf);
                let to_in = |s: usize| ((s - line * spl_rf) * spl_in / spl_rf) as u32;
                let (a, b) = (to_in(at), to_in(end - 1) + 1);
                out.add_dropout(line as u32, a..b.min(spl_in as u32))?;
                at = end;
            }
        }
        Ok(out)
    }

    /// A whole field's channel from the input's rate to the RF's.
    fn up(&self, x: &[f32]) -> Vec<f32> {
        if self.spl_rf == self.spl_in {
            return x.to_vec();
        }
        let mut out = vec![0.0; x.len() / self.spl_in * self.spl_rf];
        let ratio = self.spl_rf as f64 / self.spl_in as f64;
        self.interp.resample(x, ratio, 0.0, &mut out);
        out
    }

    /// And back.
    fn down(&self, x: &[f32]) -> Vec<f32> {
        if self.spl_rf == self.spl_in {
            return x.to_vec();
        }
        let mut out = vec![0.0; x.len() / self.spl_rf * self.spl_in];
        let ratio = self.spl_in as f64 / self.spl_rf as f64;
        self.interp.resample(x, ratio, 0.0, &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_under_phase_is_exact() {
        // VHS PAL: 40⅛ cycles a line, so each line starts 45° on from the one before.
        let spl = 3456;
        for abs in [0u64, 1, 7, 1_000_003] {
            let t = under_turns((321, 8), abs, 0, spl);
            let want = (abs % 8) as f64 * 0.125;
            assert!((t - want).abs() < 1e-12, "{abs}: {t}");
        }
        // Halfway along a line: 20 1/16 cycles on.
        let t = under_turns((321, 8), 0, spl / 2, spl);
        assert!((t - 0.0625).abs() < 1e-12, "{t}");
        // NTSC: 40 whole cycles a line, so every line starts at 0.
        assert_eq!(under_turns((40, 1), 12345, 0, 3432), 0.0);
    }

    #[test]
    fn phase_schemes() {
        let ps = PhaseScheme::Shift90 { advancing_head: 0 };
        assert_eq!(ps.turns(0, 5), 0.25);
        assert_eq!(ps.turns(1, 5), -0.25);
        // Between the heads the rotation differs by 180° more on each line.
        for n in 0..8u64 {
            let a = ps.turns(0, n + 1) - ps.turns(0, n);
            let b = ps.turns(1, n + 1) - ps.turns(1, n);
            let d = (a - b).rem_euclid(1.0);
            assert!((d - 0.5).abs() < 1e-12, "{n}: {d}");
        }
        let lag = PhaseScheme::Lag90 { head: 1 };
        assert_eq!((lag.turns(1, 3), lag.turns(0, 3)), (-0.75, 0.0));
        let pi = PhaseScheme::Invert { head: 1 };
        assert_eq!(
            (pi.turns(1, 3), pi.turns(1, 4), pi.turns(0, 3)),
            (0.5, 0.0, 0.0)
        );
    }
}
