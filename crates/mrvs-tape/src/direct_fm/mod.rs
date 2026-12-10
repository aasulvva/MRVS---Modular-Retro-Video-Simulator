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

pub use crate::track::{Condition, HeadModel, Speed};
pub use format::{DirectFmFormat, Medium, Recording, reference};

use mrvs_core::error::CoreError;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SyncType};
use mrvs_core::standards::{LineStandard, SampleRate};
use mrvs_dsp::resample::Interpolator;
use mrvs_video::raster::Raster;
use mrvs_video::tbc::TbcSpec;

use crate::track::channel::{Channel, ChannelSettings};
use crate::track::impair::Impairments;
use crate::track::{Lines, flag_dropouts, generation_tag, resample_field};
use playback::Playback;
use record::Record;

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
    /// look). Not applied yet: #34's second part runs it.
    pub tbc: Option<TbcSpec>,
}

impl Default for DirectFmSettings {
    fn default() -> Self {
        DirectFmSettings {
            noise: 1.0,
            crosstalk: 1.0,
            condition: Condition::default(),
            rf_multiplier: RF_MULTIPLIER,
            tbc: Some(TbcSpec::default()),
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
    heads: u8,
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
        let Recording::Field {
            heads,
            head_switch_lines,
        } = format.recording;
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
            previous: None,
        })
    }

    pub fn format(&self) -> AnalogFormat {
        self.input
    }

    /// Records `field` (composite) and plays it back. The output keeps the input's timing
    /// offsets and dropout map, plus the machine's own: its timing error, and the dropouts its
    /// detector flags.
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
        let imp = self.impairments.field(&lines, seeder);
        let played = self
            .channel
            .play(&lines, &rf, self.previous.as_deref(), &imp, seeder);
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
        Ok(out)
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
