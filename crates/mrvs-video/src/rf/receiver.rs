//! The receiver: a TV's tuner, IF and video detector, RF to composite.

use std::ops::Range;

use mrvs_core::CoreError;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{AnalogAudioFormat, AnalogField, AnalogFormat, AudioBlock, SignalForm};
use mrvs_dsp::cfir::{ComplexFir, ComplexFirScratch};
use mrvs_dsp::noise::white_gaussian;
use mrvs_dsp::pll::TrackingLoop;
use mrvs_dsp::pulse::cosine_edge;
use mrvs_dsp::response::Complex;
use rayon::prelude::*;

use super::nicam::NicamStatus;
use super::sound::{Received, SoundReceiver, SoundSpec};
use super::{LevelMap, RfSystem, dbuv_to_volts, filter_len, sound, system_for};

/// How the vision carrier is detected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Detector {
    /// Against the carrier recovered by a PLL (later sets): only the in-phase part counts.
    #[default]
    Synchronous,
    /// The envelope (a diode, in older sets): the vestigial sideband's quadrature part adds
    /// distortion on edges, worse the further off tune.
    Envelope,
}

/// How the receiver is set up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReceiverSpec {
    /// The system the IF is built for; `None` picks the colour system's usual one.
    pub system: Option<RfSystem>,
    /// How far above the vision carrier the receiver is tuned, in Hz.
    pub fine_tuning_hz: f64,
    pub detector: Detector,
    /// The AGC's time constant in ms.
    pub agc_ms: f64,
    /// The weakest signal the AGC can still bring up to full level, in dBµV: below it the AGC
    /// runs out of gain and the video (sync, picture and burst) falls dB for dB.
    pub sensitivity_dbuv: f64,
    /// The tuner's noise figure in dB.
    pub noise_figure_db: f64,
    /// Where the tuner's front end compresses (a Rapp limiter's saturation), in dBµV.
    pub overload_dbuv: f64,
    /// How far the IF holds down everything outside its passband (adjacent channels, what
    /// the sound trap misses), in dB.
    pub selectivity_db: f64,
    /// The sound output, when it is wanted.
    pub sound: Option<SoundSpec>,
}

impl Default for ReceiverSpec {
    fn default() -> Self {
        ReceiverSpec {
            system: None,
            fine_tuning_hz: 0.0,
            detector: Detector::Synchronous,
            agc_ms: 20.0,
            sensitivity_dbuv: -20.0,
            noise_figure_db: 6.0,
            overload_dbuv: 95.0,
            selectivity_db: 50.0,
            sound: None,
        }
    }
}

/// Half the width of the Nyquist slope, around the vision carrier.
const NYQUIST_HZ: f64 = 0.75e6;
/// The IF's upper edge: a raised cosine this wide, centred this far below the main sideband's
/// width, so the skirt is well down at the sound carrier (as real IFs' were, with the chroma on
/// its shoulder).
const IF_EDGE_HZ: f64 = 0.6e6;
const IF_EDGE_BELOW_HZ: f64 = 0.2e6;
/// The sound trap: a Gaussian notch, 40 dB deep.
const TRAP_SIGMA_HZ: f64 = 0.15e6;
const TRAP_DEPTH: f64 = 0.99;
/// The IF's selectivity floor starts this far above the sound carrier.
const SELECTIVITY_ABOVE_SOUND_HZ: f64 = 0.5e6;
/// Thermal noise: k·T0 into 75 Ω.
const KT0: f64 = 1.380_649e-23 * 290.0;
const OHMS: f64 = 75.0;
/// Where the AGC reads the sync tip, in µs from 0H: inside every pulse, equalising ones too.
const SYNC_WINDOW_US: (f64, f64) = (0.5, 1.8);
/// The carrier-phase loop's time constant, in lines.
const PHASE_LINES: f64 = 4.0;
/// The Rapp limiter's smoothness.
const RAPP_P: f64 = 2.0;

/// RF to composite, field by field in order (the AGC and carrier loop run across fields).
#[derive(Debug, Clone)]
pub struct Receiver {
    input: AnalogFormat,
    output: AnalogFormat,
    system: RfSystem,
    spec: ReceiverSpec,
    map: LevelMap,
    filter: ComplexFir,
    /// Noise per I and Q sample, in V r.m.s.
    sigma: f32,
    /// The front end's saturation, in V.
    overload_v: f64,
    sync_window: Range<usize>,
    /// The AGC's update weight per line.
    agc_alpha: f64,
    phase: TrackingLoop,
    /// The AGC's sync-tip level, once it has seen a line.
    level: Option<f64>,
    sound: Option<SoundReceiver>,
}

impl Receiver {
    pub fn new(input: AnalogFormat, spec: &ReceiverSpec) -> Result<Receiver, CoreError> {
        input.validate()?;
        if input.form != SignalForm::Rf {
            return Err(CoreError::Incompatible(format!(
                "the receiver takes RF, not {:?}",
                input.form
            )));
        }
        let system = system_for(&input, spec.system)?;
        let fs = input.sample_rate.hz().to_f64();
        let filter = ComplexFir::from_response(fs, filter_len(fs), 60.0, |f| {
            Complex::new(
                if_shape(system, f - spec.fine_tuning_hz, spec.selectivity_db),
                0.0,
            )
        });
        let spl = input.samples_per_line()? as usize;
        let at = |us: f64| libm::round(us * fs / 1.0e6) as usize;
        let line_s = spl as f64 / fs;
        let n0 = KT0 * libm::pow(10.0, spec.noise_figure_db / 10.0) * OHMS;
        let sound = spec
            .sound
            .map(|s| {
                SoundReceiver::new(&input, system, spec.fine_tuning_hz, spec.selectivity_db, &s)
            })
            .transpose()?;
        Ok(Receiver {
            input,
            output: AnalogFormat {
                form: SignalForm::Composite,
                ..input
            },
            system,
            spec: *spec,
            map: LevelMap::new(&input.levels, &system.params()),
            filter,
            sigma: libm::sqrt(n0 * fs / 2.0) as f32,
            overload_v: dbuv_to_volts(spec.overload_dbuv),
            sync_window: at(SYNC_WINDOW_US.0)..at(SYNC_WINDOW_US.1),
            agc_alpha: 1.0 - libm::exp(-line_s / (spec.agc_ms.max(1e-3) * 1.0e-3)),
            phase: TrackingLoop::with_time_constant(PHASE_LINES).wrapping(),
            level: None,
            sound,
        })
    }

    /// The sound output's format, when the spec asks for one.
    pub fn sound_format(&self) -> Option<AnalogAudioFormat> {
        self.sound.as_ref().map(SoundReceiver::format)
    }

    /// What the sound's stereo multiplex is signalling, with a sound output.
    pub fn sound_received(&self) -> Option<Received> {
        self.sound.as_ref().map(SoundReceiver::received)
    }

    /// The NICAM decoder's counts, with a NICAM sound output.
    pub fn sound_nicam_status(&self) -> Option<NicamStatus> {
        self.sound.as_ref().and_then(SoundReceiver::nicam_status)
    }

    /// The sound blocks finished so far (a block per field, a field or two behind).
    pub fn take_audio(&mut self) -> Vec<AudioBlock<AnalogAudioFormat>> {
        self.sound
            .as_mut()
            .map(SoundReceiver::take)
            .unwrap_or_default()
    }

    /// The input is over: the sound blocks still held back.
    pub fn finish_audio(&mut self) -> Result<Vec<AudioBlock<AnalogAudioFormat>>, CoreError> {
        let Some(s) = &mut self.sound else {
            return Ok(Vec::new());
        };
        s.finish()?;
        Ok(s.take())
    }

    /// The sound's SNR in dB (the permitted maximum's sine over the noise, through the audio
    /// low-pass and de-emphasis, unweighted) that receiver noise alone gives at
    /// `strength_dbuv` with the system's sound carrier level. Valid above the FM threshold.
    /// The IF's sound shelf scales the carrier and the noise alike, so it drops out.
    pub fn expected_sound_snr_db(&self, strength_dbuv: f64) -> f64 {
        let rf = self.system.params();
        let carrier = dbuv_to_volts(strength_dbuv) * libm::pow(10.0, -rf.sound_ratio_db / 20.0);
        let n0 = KT0 * libm::pow(10.0, self.spec.noise_figure_db / 10.0) * OHMS;
        sound::expected_snr_db(self.system, carrier, n0)
    }

    pub fn format(&self) -> AnalogFormat {
        self.output
    }

    pub fn system(&self) -> RfSystem {
        self.system
    }

    /// The IF response (as designed) at `f_hz` from the incoming vision carrier: the Nyquist
    /// slope, the upper edge and the sound trap, moved by the fine tuning.
    pub fn if_response(&self, f_hz: f64) -> f64 {
        if_shape(
            self.system,
            f_hz - self.spec.fine_tuning_hz,
            self.spec.selectivity_db,
        )
    }

    /// The front end's output envelope for an input envelope of `volts`: a Rapp limiter,
    /// v / (1 + (v/A)^2p)^(1/2p), saturating at the overload level A.
    pub fn front_end(&self, volts: f64) -> f64 {
        rapp(volts, self.overload_v)
    }

    /// The video SNR in dB (as `measure::snr` reads it: black to white over the r.m.s. noise up
    /// to the system's main sideband width) that receiver noise alone gives at `strength_dbuv`,
    /// from the noise figure, the modulation depth and the IF's noise bandwidth.
    pub fn expected_snr_db(&self, strength_dbuv: f64) -> f64 {
        let rf = self.system.params();
        let levels = &self.input.levels;
        let depth = (rf.peak_white - rf.blanking).abs() * (levels.white_v - levels.black_v)
            / levels.white_v;
        let signal = dbuv_to_volts(strength_dbuv) * self.if_response(0.0).abs() * depth;
        let n0 = KT0 * libm::pow(10.0, self.spec.noise_figure_db / 10.0) * OHMS;
        // The in-phase noise in 0…B: N0/2 · ∫ |H(f)|² + |H(−f)|² df.
        let steps = 4000;
        let df = rf.video_hz / f64::from(steps);
        let integral: f64 = (0..steps)
            .map(|k| {
                let f = (f64::from(k) + 0.5) * df;
                (self.if_response(f).powi(2) + self.if_response(-f).powi(2)) * df
            })
            .sum();
        let noise = n0 / 2.0 * integral;
        10.0 * libm::log10(signal * signal / noise)
    }

    /// Receives one field.
    pub fn process(
        &mut self,
        field: &AnalogField,
        seeder: &Seeder,
    ) -> Result<AnalogField, CoreError> {
        if *field.format() != self.input {
            return Err(CoreError::Incompatible(format!(
                "the receiver was set up for {:?}, not {:?}",
                self.input,
                field.format()
            )));
        }
        let spl = field.samples_per_line() as usize;
        let index = field.field_index();
        let (mut i, mut q) = (field.channel(0).to_vec(), field.channel(1).to_vec());
        if self.sigma > 0.0 {
            i.par_chunks_mut(spl)
                .zip(q.par_chunks_mut(spl))
                .enumerate()
                .for_each(|(n, (li, lq))| {
                    let mut rng = seeder.rng(index, n as u32);
                    let mut noise = vec![0.0f32; spl];
                    for line in [li, lq] {
                        white_gaussian(&mut rng, self.sigma, &mut noise);
                        line.iter_mut().zip(&noise).for_each(|(v, n)| *v += n);
                    }
                });
        }
        let a = self.overload_v;
        i.par_iter_mut().zip(q.par_iter_mut()).for_each(|(x, y)| {
            let v = f64::from(x.hypot(*y));
            if v > 0.0 {
                let g = (rapp(v, a) / v) as f32;
                *x *= g;
                *y *= g;
            }
        });
        if let Some(s) = &mut self.sound {
            s.push(&i, &q, index)?;
        }
        let (mut yi, mut yq) = (vec![0.0f32; i.len()], vec![0.0f32; i.len()]);
        self.filter.apply(
            (&i, &q),
            (&mut yi, &mut yq),
            &mut ComplexFirScratch::default(),
        );

        let mut out = AnalogField::new(self.output, index)?;
        out.copy_playback_from(field);
        // The sync tip, after the Nyquist slope's ½, of a signal at the sensitivity: below it
        // the AGC has no more gain to give.
        let floor = dbuv_to_volts(self.spec.sensitivity_dbuv) * self.map.sync() * 0.5;
        let mut detected = vec![0.0f32; yi.len()];
        let mut tips = Vec::with_capacity(field.line_count() as usize);
        for ((d, li), lq) in detected
            .chunks_exact_mut(spl)
            .zip(yi.chunks_exact(spl))
            .zip(yq.chunks_exact(spl))
        {
            match self.spec.detector {
                Detector::Synchronous => {
                    // The carrier is the line's mean: the sidebands' quadrature part has none.
                    let (si, sq) = li.iter().zip(lq).fold((0.0f64, 0.0f64), |(a, b), (x, y)| {
                        (a + f64::from(*x), b + f64::from(*y))
                    });
                    let turns = libm::atan2(sq, si) / std::f64::consts::TAU;
                    let phase = self.phase.update(turns);
                    let (s, c) = libm::sincos(std::f64::consts::TAU * phase);
                    let (s, c) = (s as f32, c as f32);
                    for ((d, x), y) in d.iter_mut().zip(li).zip(lq) {
                        *d = x * c + y * s;
                    }
                }
                Detector::Envelope => {
                    for ((d, x), y) in d.iter_mut().zip(li).zip(lq) {
                        *d = (x * x + y * y).sqrt();
                    }
                }
            }
            let tip = &d[self.sync_window.clone()];
            tips.push(tip.iter().map(|v| f64::from(*v)).sum::<f64>() / tip.len() as f64);
        }
        // The AGC starts from the first field's average.
        let mut level = self
            .level
            .unwrap_or_else(|| tips.iter().sum::<f64>() / tips.len() as f64);
        for ((o, d), tip) in out
            .channel_mut(0)
            .chunks_exact_mut(spl)
            .zip(detected.chunks_exact(spl))
            .zip(&tips)
        {
            level += self.agc_alpha * (tip - level);
            let gain = self.map.sync() / level.max(floor);
            // What the AGC could not make up: the video comes out this much down.
            let scale = if level >= floor {
                1.0
            } else {
                (level / floor).max(0.0)
            };
            for (o, d) in o.iter_mut().zip(d) {
                *o = self.map.volts_at(f64::from(*d) * gain, scale) as f32;
            }
        }
        self.level = Some(level);
        Ok(out)
    }
}

/// A Rapp limiter: `v` through a stage saturating at `a`.
fn rapp(v: f64, a: f64) -> f64 {
    v / libm::pow(1.0 + libm::pow(v / a, 2.0 * RAPP_P), 1.0 / (2.0 * RAPP_P))
}

/// The IF response at `f` from where the receiver is tuned: a Nyquist slope rising linearly
/// through ½ at the carrier over ±[`NYQUIST_HZ`], flat, then a raised-cosine edge centred
/// 0.2 MHz below the main sideband's width, and a Gaussian trap on the sound carrier. Outside
/// the channel (below the slope, and from [`SELECTIVITY_ABOVE_SOUND_HZ`] past the sound carrier,
/// where the neighbours are) it never goes below the selectivity's floor; inside it the sound
/// trap keeps its depth, as the set's later traps did.
pub(crate) fn if_shape(system: RfSystem, f: f64, selectivity_db: f64) -> f64 {
    if_shape_with(system, f, selectivity_db, true)
}

/// [`if_shape`], with or without the sound trap (an intercarrier set's common IF has none).
pub(crate) fn if_shape_with(system: RfSystem, f: f64, selectivity_db: f64, trap: bool) -> f64 {
    let rf = system.params();
    let slope = ((f + NYQUIST_HZ) / (2.0 * NYQUIST_HZ)).clamp(0.0, 1.0);
    let upper = cosine_edge((rf.video_hz - IF_EDGE_BELOW_HZ - f) / IF_EDGE_HZ);
    let x = (f - rf.sound_hz) / TRAP_SIGMA_HZ;
    let trap = if trap {
        1.0 - TRAP_DEPTH * libm::exp(-0.5 * x * x)
    } else {
        1.0
    };
    let shape = slope * upper * trap;
    if f <= -NYQUIST_HZ || f >= rf.sound_hz + SELECTIVITY_ABOVE_SOUND_HZ {
        shape.max(libm::pow(10.0, -selectivity_db / 20.0))
    } else {
        shape
    }
}
