//! The direct-FM analog engine (ARCHITECTURE §3): the whole composite signal frequency-modulates
//! the carrier, with no colour-under. LaserDisc, 1-inch B and C and quadruplex are each a
//! [`DirectFmFormat`].
//!
//! A field is recorded onto its own track and played back:
//!
//! 1. **Record** (`record`): the composite signal is low-passed, its sync tip brought to
//!    nominal (AGC), pre-emphasised, clipped and frequency-modulated (optionally high-passed,
//!    to clear room below the carrier).
//! 2. **Tape and heads** (the shared `track` model): the gap and spacing losses, the
//!    neighbouring track's crosstalk (the previous field), white RF noise, and the tape's and
//!    the deck's condition ([`Condition`]).
//! 3. **Playback** (`playback`): an equaliser undoes the nominal head losses, the FM is
//!    demodulated, low-passed and de-emphasised, back to composite.
//! 4. **TBC** ([`DirectFmSettings::tbc`]): the machine's own time-base corrector
//!    (`mrvs_video::tbc`), on by default as on every broadcast machine, takes out the timing
//!    error and fills the flagged dropouts. Without it the timing errors stay in the output.
//!
//! A field is either one track ([`Recording::Field`], 1-inch B and C) or many short ones
//! ([`Recording::Segmented`], quadruplex): there the heads take turns every few lines, each with
//! its own gain, response and timing ([`HeadMatch`]), and the picture comes back in bands.
//!
//! The chroma rides on the FM like any other part of the signal, so the FM's sidebands do to
//! it what they did on the real machines: where the chroma's second-order lower sideband sits
//! near the carrier, the demodulator's band edges and the head's response leave a beat in the
//! picture (moiré), which nothing paints on.
//!
//! The RF runs at 4 × 13.5 MHz (or the input's rate, if higher), line-locked. Input and output
//! are composite at the input's rate, any colour system (QAM, SECAM or B/W: all of it is
//! baseband to the FM).

pub mod format;
mod playback;
mod record;
mod segments;

pub use crate::track::{Condition, HeadModel, Speed};
pub use format::{DirectFmFormat, Medium, Recording, reference};

use mrvs_core::error::CoreError;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SyncType};
use mrvs_core::standards::{LineStandard, SampleRate};
use mrvs_dsp::resample::Interpolator;
use mrvs_video::raster::Raster;
use mrvs_video::tbc::{Tbc, TbcSpec};

use crate::track::channel::{Channel, ChannelSettings};
use crate::track::impair::Impairments;
use crate::track::{Lines, flag_dropouts, generation_tag, resample_field};
use playback::Playback;
use record::Record;
use segments::Segments;

/// The RF's sample rate multiplier (× 13.5 MHz) unless the input's is higher.
pub const RF_MULTIPLIER: u32 = 4;

/// What isn't part of the format: the machine's settings and the medium's condition.
#[derive(Debug, Clone, PartialEq)]
pub struct DirectFmSettings {
    /// Scales the RF noise (0: none).
    pub noise: f64,
    /// Scales the neighbouring track's crosstalk (0: none).
    pub crosstalk: f64,
    /// Dropouts, time-base error, tracking, head wear and clogging (default: none).
    pub condition: Condition,
    /// The RF's sample rate as a multiple of 13.5 MHz, unless the input's is higher:
    /// [`RF_MULTIPLIER`], or 2 for a fast preview (the upper sidebands of the higher carriers
    /// then alias).
    pub rf_multiplier: u32,
    /// The machine's TBC (`None`: the timing errors stay in the output, a broken machine's
    /// look). It reads the burst as arriving with its line (a direct signal).
    pub tbc: Option<TbcSpec>,
    /// How far a segmented machine's heads are from each other (ignored on
    /// [`Recording::Field`]).
    pub heads: HeadMatch,
}

/// How far a segmented machine's heads are from each other ([`Recording::Segmented`]). Each
/// head's gain, spacing and timing are drawn once per tape copy (generation) as Gaussians of
/// these r.m.s. spreads, times `mismatch`. On FM the gain shows as noise, the spacing as a
/// different response (the chroma's level and phase through the FM sidebands), the timing as a
/// step at each band that a TBC takes out.
#[derive(Debug, Clone, PartialEq)]
pub struct HeadMatch {
    /// Scales the spreads (0: perfectly matched heads, no banding).
    pub mismatch: f64,
    /// The heads' RF gain, r.m.s. dB.
    pub gain_db: f64,
    /// The heads' spacing, r.m.s. µm.
    pub spacing_um: f64,
    /// The heads' timing, r.m.s. ns.
    pub timing_ns: f64,
    /// Scalloping: the RF falls by this towards both ends of each pass, dB (0: flat).
    pub scallop_db: f64,
}

impl Default for HeadMatch {
    fn default() -> Self {
        HeadMatch {
            mismatch: 1.0,
            gain_db: 1.0,
            spacing_um: 0.03,
            timing_ns: 10.0,
            scallop_db: 0.0,
        }
    }
}

impl Default for DirectFmSettings {
    fn default() -> Self {
        DirectFmSettings {
            noise: 1.0,
            crosstalk: 1.0,
            condition: Condition::default(),
            rf_multiplier: RF_MULTIPLIER,
            tbc: Some(TbcSpec::default()),
            heads: HeadMatch::default(),
        }
    }
}

/// One machine recording and playing back a direct-FM format: composite in, composite out, one
/// field at a time, in order (the previous field is the next one's neighbouring track).
pub struct DirectFm {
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
    /// [`Recording::Field`]'s heads (1 when segmented).
    heads: u8,
    /// [`Recording::Segmented`]'s heads.
    segments: Option<Segments>,
    tbc: Option<Tbc>,
    generation_tag: u32,
    /// The previous field's recorded RF: the neighbouring track.
    previous: Option<Vec<f32>>,
}

impl DirectFm {
    /// A machine for composite `input` on `format`, the `generation`th copy (0: the first
    /// recording; each has its own random streams). Refuses anything but composite with
    /// embedded sync on the format's line rate.
    pub fn new(
        input: AnalogFormat,
        format: &DirectFmFormat,
        settings: &DirectFmSettings,
        generation: u32,
    ) -> Result<DirectFm, CoreError> {
        input.validate()?;
        if input.form != SignalForm::Composite || input.sync != SyncType::Embedded {
            return Err(CoreError::Incompatible(format!(
                "{} records composite video with embedded sync",
                format.name
            )));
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
        let tag = generation_tag(generation);
        let Medium::Tape {
            head,
            writing_speed_m_s,
            speed,
        } = &format.medium;
        let (heads, head_switch_lines, segments) = match format.recording {
            Recording::Field {
                heads,
                head_switch_lines,
            } => (heads, head_switch_lines, None),
            Recording::Segmented {
                heads,
                lines_per_segment,
                switch_transient_us,
            } => {
                if !(lines_per_segment.is_finite() && lines_per_segment >= 1.0) {
                    return Err(CoreError::Incompatible(format!(
                        "{}: a segment needs at least 1 line",
                        format.name
                    )));
                }
                // The transient starts the front porch, as far ahead of the next line's sync
                // edge as it can be (the playback filters smear it).
                let fs_mhz = raster.fs_mhz();
                let porch = raster.timing().front_porch_us;
                let width = switch_transient_us.clamp(0.0, porch / 2.0);
                let start = spl_rf - (porch * fs_mhz) as usize;
                let len = (width * fs_mhz) as usize;
                let segments = Segments::new(
                    heads,
                    lines_per_segment,
                    (len > 0).then_some(start..(start + len).min(spl_rf)),
                    settings.condition.worn(head),
                    *writing_speed_m_s,
                    fs,
                    &settings.heads,
                );
                // The head switch's skew and transient are the segments'.
                (1, 0.0, Some(segments))
            }
        };
        let tbc = settings
            .tbc
            .as_ref()
            .map(|spec| Tbc::new(input, spec))
            .transpose()?;
        Ok(DirectFm {
            input,
            spl_in,
            spl_rf,
            record: Record::new(fs, &raster, format),
            channel: Channel::new(
                fs,
                head,
                *writing_speed_m_s,
                speed,
                ChannelSettings {
                    condition: &settings.condition,
                    noise: settings.noise,
                    crosstalk: settings.crosstalk,
                },
                tag,
            ),
            impairments: Impairments::new(
                &settings.condition,
                fs,
                spl_rf,
                format.lines,
                0.0,
                head_switch_lines,
                tag,
            )
            .with_guard(speed.guard_um / speed.track_um),
            playback: Playback::new(fs, &raster, format),
            interp: Interpolator::new(),
            fs_in: input.sample_rate.hz().to_f64(),
            heads: heads.max(1),
            segments,
            tbc,
            generation_tag: tag,
            previous: None,
        })
    }

    pub fn format(&self) -> AnalogFormat {
        self.input
    }

    /// Records `field` (composite) and plays it back. The output keeps the input's timing
    /// offsets and dropout map, plus the machine's own: its timing error, and the dropouts its
    /// detector flags. Then the TBC, if any, corrects the timing and fills the dropouts.
    pub fn process(
        &mut self,
        field: &AnalogField,
        seeder: &Seeder,
    ) -> Result<AnalogField, CoreError> {
        let lines = Lines {
            field,
            spl: self.spl_rf,
            head: (field.field_index() % u64::from(self.heads)) as u8,
        };
        let x = resample_field(&self.interp, field.channel(0), self.spl_in, self.spl_rf);
        let rf = self.record.process(&lines, &x);
        let mut imp = self.impairments.field(&lines, seeder);
        let played = match &mut self.segments {
            None => self
                .channel
                .play(&lines, &rf, self.previous.as_deref(), &imp, seeder),
            Some(s) => {
                s.draw(seeder, self.generation_tag);
                let clogged = self.impairments.clogged(&lines, seeder);
                let read = s.read(&lines, &rf, clogged);
                s.retime(&lines, &mut imp.timing_s);
                let neighbour = s.neighbour(self.previous.as_deref(), &rf, lines.spl);
                self.channel
                    .finish(&lines, read, Some(&neighbour), &imp, seeder)
            }
        };
        self.previous = Some(rf);
        let y = self.playback.process(&played);
        let mut out = AnalogField::new(self.input, field.field_index())?;
        out.channel_mut(0).copy_from_slice(&resample_field(
            &self.interp,
            &y,
            self.spl_rf,
            self.spl_in,
        ));
        out.copy_playback_from(field);
        for (o, tau) in out.timing_offsets_mut().iter_mut().zip(&imp.timing_s) {
            *o += (tau * self.fs_in) as f32;
        }
        flag_dropouts(&mut out, &imp.dropouts, self.spl_rf, self.spl_in)?;
        Ok(match &mut self.tbc {
            Some(tbc) => tbc.process(&out),
            None => out,
        })
    }
}

#[cfg(test)]
mod tests {
    use mrvs_core::standards::ColorSystem;

    use super::*;

    /// The record and playback paths alone, on a field with no sync (the AGC holds 1): a level
    /// with a 2 MHz tone comes back as it went in.
    #[test]
    fn record_playback_round_trip() {
        let format = reference(625).unwrap();
        let input = AnalogFormat::composite(ColorSystem::Pal, RF_MULTIPLIER);
        let raster = Raster::new(input).unwrap();
        let fs = input.sample_rate.hz().to_f64();
        let mut field = AnalogField::new(input, 0).unwrap();
        let x: Vec<f32> = (0..field.channel(0).len())
            .map(|i| {
                let t = i as f64 / fs;
                (0.3 + 0.2 * libm::sin(core::f64::consts::TAU * 2.0e6 * t)) as f32
            })
            .collect();
        field.channel_mut(0).copy_from_slice(&x);
        let lines = Lines {
            field: &field,
            spl: input.samples_per_line().unwrap() as usize,
            head: 0,
        };
        let rf = Record::new(fs, &raster, &format).process(&lines, &x);
        let y = Playback::new(fs, &raster, &format).process(&rf);
        // Away from the field's ends (the filters' and the emphasis's start-up).
        let middle = x.len() / 4..3 * x.len() / 4;
        let worst = x[middle.clone()]
            .iter()
            .zip(&y[middle])
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(worst < 2e-3, "{worst} V");
    }
}
