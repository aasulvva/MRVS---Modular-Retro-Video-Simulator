//! The modulator: composite or S-Video to the RF envelope.

use mrvs_core::CoreError;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SyncType};
use mrvs_core::standards::ColorSystem;
use mrvs_dsp::cfir::{ComplexFir, ComplexFirScratch};
use mrvs_dsp::fir::{Fir, FirScratch};
use mrvs_dsp::math::sin_cos_turns;
use mrvs_dsp::noise::gaussian_pair;
use mrvs_dsp::pulse::cosine_edge;
use mrvs_dsp::response::Complex;

use super::nicam;
use super::sound::{A2_LEVEL_DB, SoundModulator, a2_offset_hz};
use super::{LevelMap, RfSystem, dbuv_to_volts, filter_len, system_for};

/// What the modulator sends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModulatorSpec {
    /// `None` picks the colour system's usual one ([`RfSystem::auto`]).
    pub system: Option<RfSystem>,
    /// The peak envelope at the receiver's input, in dBµV (75 Ω).
    pub strength_dbuv: f64,
    pub sound_carrier: bool,
    /// The sound carrier's level relative to the system's, in dB.
    pub sound_level_db: f64,
    /// The video level into the modulator, in dB: above 0 the whites over-modulate (negative
    /// modulation runs out of carrier) and the sync tips go past 100%.
    pub video_gain_db: f64,
    /// How much later the chroma band leaves the modulator's video stage than the luma, in ns.
    pub chroma_delay_ns: f64,
    /// The chroma band's gain in the video stage, in dB.
    pub chroma_level_db: f64,
    /// Programme-like modulation of the sound carrier: the r.m.s. deviation (FM) or depth (AM)
    /// as a fraction of a third of the system's peak deviation (or of full AM depth).
    pub sound_noise: f64,
    /// Video leaking into the sound modulator (a cheap modulator's buzz): each line's mean level
    /// deviates the sound carrier by this fraction of the system's peak deviation per volt of
    /// white.
    pub sound_buzz: f64,
}

impl Default for ModulatorSpec {
    fn default() -> Self {
        ModulatorSpec {
            system: None,
            strength_dbuv: 70.0,
            sound_carrier: true,
            sound_level_db: 0.0,
            video_gain_db: 0.0,
            chroma_delay_ns: 0.0,
            chroma_level_db: 0.0,
            sound_noise: 0.0,
            sound_buzz: 0.0,
        }
    }
}

/// The random stream of the sound modulation.
const SOUND_STREAM: u32 = 0x534E;
/// The modulator's chroma band: flat this far either side of the subcarrier, then a raised
/// cosine this wide down to the luma.
const CHROMA_FLAT_HZ: f64 = 1.0e6;
const CHROMA_EDGE_HZ: f64 = 0.6e6;

/// The width of the transmitter's sideband edges.
const EDGE_HZ: f64 = 0.5e6;
/// The width of the upper sideband's edge.
const UPPER_EDGE_HZ: f64 = 0.25e6;

/// Composite (or S-Video, summed) to RF.
#[derive(Debug, Clone)]
pub struct Modulator {
    input: AnalogFormat,
    output: AnalogFormat,
    system: RfSystem,
    map: LevelMap,
    vsb: ComplexFir,
    /// The video stage's chroma delay and level, when they aren't neutral.
    video: Option<Fir>,
    video_gain: f64,
    peak_v: f64,
    sound: Option<Sound>,
}

/// The sound carrier: its amplitude (of the peak envelope), its cycles per sample and per line,
/// and its modulation.
#[derive(Debug, Clone, Copy)]
struct Sound {
    amplitude: f64,
    per_sample: f64,
    per_line: f64,
    /// The peak deviation in cycles per sample (FM), or 0 for AM.
    deviation: f64,
    noise: f64,
    buzz: f64,
}

impl Modulator {
    pub fn new(input: AnalogFormat, spec: &ModulatorSpec) -> Result<Modulator, CoreError> {
        input.validate()?;
        if !matches!(input.form, SignalForm::Composite | SignalForm::SVideo) {
            return Err(CoreError::Incompatible(format!(
                "the modulator takes composite or S-Video, not {:?}; encode it first",
                input.form
            )));
        }
        let system = system_for(&input, spec.system)?;
        let rf = system.params();
        let fs = input.sample_rate.hz().to_f64();
        if rf.sound_hz >= fs / 2.0 {
            return Err(CoreError::Incompatible(format!(
                "system {}'s sound carrier ({} MHz) needs a sample rate above {} MHz",
                system.id().to_uppercase(),
                rf.sound_hz / 1.0e6,
                2.0 * rf.sound_hz / 1.0e6
            )));
        }
        let vsb = ComplexFir::from_response(fs, filter_len(fs), 60.0, |f| {
            Complex::new(transmitter_response(system, f), 0.0)
        });
        let spl = f64::from(input.samples_per_line()?);
        let sound = spec.sound_carrier.then(|| {
            let per_sample = rf.sound_hz / fs;
            Sound {
                amplitude: libm::pow(10.0, (spec.sound_level_db - rf.sound_ratio_db) / 20.0),
                per_sample,
                per_line: (per_sample * spl).fract(),
                deviation: rf.sound_deviation_hz / fs,
                noise: spec.sound_noise.max(0.0),
                buzz: spec.sound_buzz.max(0.0),
            }
        });
        // B/W has no chroma band for the stage to act on.
        let centre = colour_centre_hz(&input);
        let chroma_stage = spec.chroma_delay_ns != 0.0 || spec.chroma_level_db != 0.0;
        let video = centre.filter(|_| chroma_stage).map(|fsc| {
            let gain = libm::pow(10.0, spec.chroma_level_db / 20.0);
            let tau = spec.chroma_delay_ns * 1.0e-9;
            let filter = ComplexFir::from_response(fs, filter_len(fs), 60.0, |f| {
                video_response(fsc, gain, tau, f)
            });
            filter.parts().0.clone()
        });
        Ok(Modulator {
            input,
            output: AnalogFormat {
                form: SignalForm::Rf,
                sync: SyncType::Embedded,
                ..input
            },
            system,
            map: LevelMap::new(&input.levels, &rf),
            vsb,
            video,
            video_gain: libm::pow(10.0, spec.video_gain_db / 20.0),
            peak_v: dbuv_to_volts(spec.strength_dbuv),
            sound,
        })
    }

    pub fn format(&self) -> AnalogFormat {
        self.output
    }

    pub fn system(&self) -> RfSystem {
        self.system
    }

    /// Modulates one field. `seeder` serves the sound carrier's noise modulation.
    pub fn process(&self, field: &AnalogField, seeder: &Seeder) -> Result<AnalogField, CoreError> {
        self.modulate(field, seeder, None)
    }

    /// Modulates one field with programme sound from `sound` (fields in order, once
    /// [`SoundModulator::covers`] it). The FM phase runs on from the field before.
    pub fn process_with_sound(
        &self,
        field: &AnalogField,
        seeder: &Seeder,
        sound: &mut SoundModulator,
    ) -> Result<AnalogField, CoreError> {
        self.modulate(field, seeder, Some(sound))
    }

    fn modulate(
        &self,
        field: &AnalogField,
        seeder: &Seeder,
        programme: Option<&mut SoundModulator>,
    ) -> Result<AnalogField, CoreError> {
        if *field.format() != self.input {
            return Err(CoreError::Incompatible(format!(
                "the modulator was set up for {:?}, not {:?}",
                self.input,
                field.format()
            )));
        }
        let mut composite: Vec<f32> = match self.input.form {
            SignalForm::SVideo => field
                .channel(0)
                .iter()
                .zip(field.channel(1))
                .map(|(y, c)| y + c)
                .collect(),
            _ => field.channel(0).to_vec(),
        };
        if let Some(video) = &self.video {
            let mut out = vec![0.0f32; composite.len()];
            video.apply(&composite, &mut out, &mut FirScratch::default());
            composite = out;
        }
        if self.video_gain != 1.0 {
            let g = self.video_gain as f32;
            composite.iter_mut().for_each(|v| *v *= g);
        }
        // Carrier amplitude, cut off at zero (a transmitter can't go below no carrier).
        let envelope: Vec<f32> = composite
            .iter()
            .map(|v| self.map.envelope(f64::from(*v)).max(0.0) as f32)
            .collect();
        let mut out = AnalogField::new(self.output, field.field_index())?;
        out.copy_playback_from(field);
        let (mut i, mut q) = (vec![0.0f32; envelope.len()], vec![0.0f32; envelope.len()]);
        self.vsb.apply_real(
            &envelope,
            (&mut i, &mut q),
            &mut ComplexFirScratch::default(),
        );
        if let (Some(s), Some(programme)) = (self.sound, programme) {
            let modulation = self.sound_modulation(&s, &composite, field, seeder);
            let audio = programme.take(field)?;
            programme.phase = add_programme(
                &s,
                field,
                &modulation,
                &audio.main,
                programme.phase,
                (&mut i, &mut q),
            );
            if let Some(second) = &audio.second {
                // A2's second carrier, above the first and weaker, with the programme alone.
                let spl = field.samples_per_line() as f64;
                let per_sample = s.per_sample
                    + a2_offset_hz(&self.output)? / self.output.sample_rate.hz().to_f64();
                let s2 = Sound {
                    amplitude: s.amplitude * libm::pow(10.0, A2_LEVEL_DB / 20.0),
                    per_sample,
                    per_line: (per_sample * spl).fract(),
                    ..s
                };
                programme.phase2 = add_programme(
                    &s2,
                    field,
                    &vec![0.0; modulation.len()],
                    second,
                    programme.phase2,
                    (&mut i, &mut q),
                );
            }
            if let Some((ni, nq)) = &audio.nicam {
                // NICAM's carrier, at its level against peak vision (moved with the sound's).
                let rf = self.system.params();
                let a = (s.amplitude
                    * libm::pow(10.0, (rf.sound_ratio_db + nicam::LEVEL_DB) / 20.0))
                    as f32;
                for (o, v) in i.iter_mut().zip(ni) {
                    *o += a * v;
                }
                for (o, v) in q.iter_mut().zip(nq) {
                    *o += a * v;
                }
            }
        } else if let Some(s) = self.sound {
            let spl = field.samples_per_line() as usize;
            let lines = field.line_count() as usize;
            let modulation = self.sound_modulation(&s, &composite, field, seeder);
            let a = s.amplitude;
            // The FM phase (turns) from the field's start: it restarts in vertical sync.
            let mut fm = 0.0f64;
            for n in 0..lines {
                let (m0, m1) = (modulation[n], modulation[(n + 1).min(lines - 1)]);
                let slope = (m1 - m0) / spl as f64;
                let start = (field.absolute_line(n as u32) as f64 * s.per_line).fract();
                let range = n * spl..(n + 1) * spl;
                for (k, (x, y)) in i[range.clone()].iter_mut().zip(&mut q[range]).enumerate() {
                    let k = k as f64;
                    let m = m0 + slope * k;
                    let (turns, amplitude) = if s.deviation > 0.0 {
                        let phase = fm + s.deviation * (m0 * k + slope * k * k / 2.0);
                        (start + k * s.per_sample + phase, a)
                    } else {
                        (start + k * s.per_sample, a * (1.0 + m).max(0.0))
                    };
                    let (sin, cos) = sin_cos_turns(turns.fract() as f32);
                    *x += amplitude as f32 * cos;
                    *y += amplitude as f32 * sin;
                }
                fm = (fm + s.deviation * (m0 + m1) / 2.0 * spl as f64).fract();
            }
        }
        let peak = self.peak_v as f32;
        for (o, v) in out.channel_mut(0).iter_mut().zip(&i) {
            *o = v * peak;
        }
        for (o, v) in out.channel_mut(1).iter_mut().zip(&q) {
            *o = v * peak;
        }
        Ok(out)
    }
}

impl Modulator {
    /// The sound carrier's modulation at each line's start, as a fraction of the peak deviation
    /// (or of full AM depth): programme-like noise and the picture's buzz.
    fn sound_modulation(
        &self,
        s: &Sound,
        composite: &[f32],
        field: &AnalogField,
        seeder: &Seeder,
    ) -> Vec<f64> {
        let spl = field.samples_per_line() as usize;
        let white = self.input.levels.white_v;
        let seeder = seeder.stream(SOUND_STREAM);
        composite
            .chunks_exact(spl)
            .enumerate()
            .map(|(n, line)| {
                let mut m = 0.0;
                if s.noise > 0.0 {
                    let mut rng = seeder.rng(field.field_index(), n as u32);
                    // Linear interpolation between the lines takes the r.m.s. to √⅔ of
                    // the points'; this puts it back.
                    m += f64::from(gaussian_pair(&mut rng).0) * s.noise / 3.0 * libm::sqrt(1.5);
                }
                if s.buzz > 0.0 {
                    let mean = line.iter().map(|v| f64::from(*v)).sum::<f64>() / spl as f64;
                    m += s.buzz * mean / white;
                }
                m
            })
            .collect()
    }
}

/// Adds the sound carrier with programme modulation `audio` (per sample) on top of the
/// per-line `modulation`, the FM phase starting at `phase` (turns); returns the phase at the
/// field's end.
fn add_programme(
    s: &Sound,
    field: &AnalogField,
    modulation: &[f64],
    audio: &[f32],
    mut phase: f64,
    (i, q): (&mut [f32], &mut [f32]),
) -> f64 {
    let spl = field.samples_per_line() as usize;
    let lines = field.line_count() as usize;
    let a = s.amplitude;
    for n in 0..lines {
        let (m0, m1) = (modulation[n], modulation[(n + 1).min(lines - 1)]);
        let slope = (m1 - m0) / spl as f64;
        let start = (field.absolute_line(n as u32) as f64 * s.per_line).fract();
        let range = n * spl..(n + 1) * spl;
        for (k, ((x, y), p)) in i[range.clone()]
            .iter_mut()
            .zip(&mut q[range.clone()])
            .zip(&audio[range])
            .enumerate()
        {
            let m = m0 + slope * k as f64 + f64::from(*p);
            let (turns, amplitude) = if s.deviation > 0.0 {
                let t = start + k as f64 * s.per_sample + phase;
                phase = (phase + s.deviation * m).fract();
                (t, a)
            } else {
                (start + k as f64 * s.per_sample, a * (1.0 + m).max(0.0))
            };
            let (sin, cos) = sin_cos_turns(turns.fract() as f32);
            *x += amplitude as f32 * cos;
            *y += amplitude as f32 * sin;
        }
    }
    phase
}

/// Where the chroma band is centred: the subcarrier, or SECAM's D'B rest frequency (`None` for
/// B/W).
fn colour_centre_hz(format: &AnalogFormat) -> Option<f64> {
    format
        .color_system
        .and_then(ColorSystem::fsc)
        .map(|f| f.to_f64())
}

/// The ∫ of [`cosine_edge`] from −∞ to `x`.
fn cosine_edge_integral(x: f64) -> f64 {
    if x <= -0.5 {
        0.0
    } else if x >= 0.5 {
        x
    } else {
        0.5 * (x + 0.5) - libm::cos(std::f64::consts::PI * x) / (2.0 * std::f64::consts::PI)
    }
}

/// The modulator's video stage: gain `gain` and group delay `tau` (s) in a band around `fsc`
/// (flat ±[`CHROMA_FLAT_HZ`], raised-cosine edges [`CHROMA_EDGE_HZ`] wide), unity elsewhere.
/// The phase is −2π·τ·∫w, odd in f, so the filter is real; burst and chroma share it, so the hue
/// holds.
pub(crate) fn video_response(fsc: f64, gain: f64, tau: f64, f: f64) -> Complex<f64> {
    let (e, u) = (CHROMA_EDGE_HZ, f.abs());
    let a = fsc - CHROMA_FLAT_HZ - e / 2.0;
    let b = fsc + CHROMA_FLAT_HZ + e / 2.0;
    let w = cosine_edge((u - a) / e) * cosine_edge((b - u) / e);
    let integral = e * (cosine_edge_integral((u - a) / e) - cosine_edge_integral((u - b) / e));
    let phase = -std::f64::consts::TAU * tau * integral * f.signum();
    let magnitude = 1.0 + (gain - 1.0) * w;
    Complex::new(magnitude * libm::cos(phase), magnitude * libm::sin(phase))
}

/// The transmitter's sideband filter: flat from the vestige's edge to the main sideband's, with
/// raised-cosine edges outside them (to nothing at 0.5 MHz past the vestige, which meets
/// BT.1701's 20 dB at −1.25 MHz, and 0.25 MHz past the main sideband, short of the sound
/// carrier).
pub(crate) fn transmitter_response(system: RfSystem, f: f64) -> f64 {
    let rf = system.params();
    let lower = cosine_edge((f + rf.vestige_hz + EDGE_HZ / 2.0) / EDGE_HZ);
    let upper = cosine_edge((rf.video_hz + UPPER_EDGE_HZ / 2.0 - f) / UPPER_EDGE_HZ);
    lower * upper
}
