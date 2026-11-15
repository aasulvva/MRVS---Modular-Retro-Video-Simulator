//! The modulator: composite or S-Video to the RF envelope.

use mrvs_core::CoreError;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SyncType};
use mrvs_dsp::cfir::{ComplexFir, ComplexFirScratch};
use mrvs_dsp::math::sin_cos_turns;
use mrvs_dsp::pulse::cosine_edge;
use mrvs_dsp::response::Complex;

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
}

impl Default for ModulatorSpec {
    fn default() -> Self {
        ModulatorSpec {
            system: None,
            strength_dbuv: 70.0,
            sound_carrier: true,
            sound_level_db: 0.0,
        }
    }
}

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
    peak_v: f64,
    sound: Option<Sound>,
}

/// An unmodulated carrier: its amplitude (of the peak envelope), and its cycles per sample and
/// per line.
#[derive(Debug, Clone, Copy)]
struct Sound {
    amplitude: f64,
    per_sample: f64,
    per_line: f64,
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
            }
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

    /// Modulates one field.
    pub fn process(&self, field: &AnalogField) -> Result<AnalogField, CoreError> {
        if *field.format() != self.input {
            return Err(CoreError::Incompatible(format!(
                "the modulator was set up for {:?}, not {:?}",
                self.input,
                field.format()
            )));
        }
        let composite: Vec<f32> = match self.input.form {
            SignalForm::SVideo => field
                .channel(0)
                .iter()
                .zip(field.channel(1))
                .map(|(y, c)| y + c)
                .collect(),
            _ => field.channel(0).to_vec(),
        };
        // Carrier amplitude, cut off at zero (a transmitter can't go below no carrier).
        let envelope: Vec<f32> = composite
            .iter()
            .map(|v| self.map.envelope(f64::from(*v)).max(0.0) as f32)
            .collect();
        let mut out = AnalogField::new(self.output, field.field_index())?;
        out.timing_offsets_mut()
            .copy_from_slice(field.timing_offsets());
        let (mut i, mut q) = (vec![0.0f32; envelope.len()], vec![0.0f32; envelope.len()]);
        self.vsb.apply_real(
            &envelope,
            (&mut i, &mut q),
            &mut ComplexFirScratch::default(),
        );
        if let Some(s) = self.sound {
            let spl = field.samples_per_line() as usize;
            let a = s.amplitude as f32;
            for n in 0..field.line_count() {
                let start = (field.absolute_line(n) as f64 * s.per_line).fract();
                let range = n as usize * spl..(n as usize + 1) * spl;
                for (k, (x, y)) in i[range.clone()].iter_mut().zip(&mut q[range]).enumerate() {
                    let turns = (start + k as f64 * s.per_sample).fract();
                    let (sin, cos) = sin_cos_turns(turns as f32);
                    *x += a * cos;
                    *y += a * sin;
                }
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
