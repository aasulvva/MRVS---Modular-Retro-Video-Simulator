//! The composite and S-Video encoder: component `[ANALOG-VIDEO]` (YPbPr or RGB) to CVBS or Y/C as
//! real encoders made it, and the errors of a composite or S-Video link.
//!
//! [`Encoder`] works on whole fields at the input's sample rate, on the same line-locked grid,
//! so the subcarrier comes from the exact phase in [`ColorSystem::subcarrier_phase_at`] and the
//! NTSC 4-field and PAL 8-field sequences hold. Time-base errors are metadata
//! (`AnalogField::timing_offsets`) and are carried through, so the picture and sync move with
//! them. The subcarrier is the encoder's own crystal, steady in absolute time: a line moved by
//! an offset has its burst and chroma phase moved by the subcarrier cycles in it, as a deck's
//! playback chroma does, so a decoder after a transcoder from a deck holds the hue.
//!
//! - **Encoding** (component in): the picture is matrixed to U/V (or I/Q), the colour
//!   difference signals are low-passed (and delayed, for a chroma/luma delay error), luma is optionally low-passed and notched at fsc, and
//!   chroma is modulated in quadrature. Blanking, setup, burst and sync follow, then the level
//!   errors and noise.
//! - **Link errors** (composite or S-Video in): the same level, chroma, burst, sync, bandwidth
//!   and noise errors applied to an encoded signal, as a proc amp or a long cable would.
//!   Composite chroma is band-split around fsc to change its level, phase and delay; S-Video's
//!   C is changed directly. A delay moves the chroma's envelope at baseband, so the hue stays. S-Video can be summed into composite; composite becomes S-Video
//!   through a Y/C separator first ([`crate::decode::YcSplitter`]).
//! - **B/W** (`ColorSystem::Mono525`/`Mono625`): luma, setup and sync only; no chroma, no
//!   burst (S-Video's C is silent), and the link's chroma errors have nothing to act on.
//! - **SECAM** (`secam`): line-sequential D'R and D'B, each frequency-modulated on its own
//!   subcarrier with low- and high-frequency (bell) pre-emphasis, per ITU-R BT.470/BT.1700.

pub(crate) mod baseband;
mod encoder;
mod link;
pub mod secam;

use mrvs_core::CoreError;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SyncType};
use mrvs_core::standards::{ColorSystem, Levels, LineStandard};
use mrvs_dsp::fir::Fir;
use mrvs_dsp::hilbert::Hilbert;
use mrvs_dsp::resample::Interpolator;

use crate::analog_out::{Lowpass, Shape};
use crate::raster::Raster;

/// The axes the colour-difference signals are filtered on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Axes {
    /// U and V with the same bandwidth (equiband), as most encoders did.
    #[default]
    Uv,
    /// NTSC's I (wide) and Q (narrow) axes, as early broadcast encoders did.
    Iq,
}

/// Level, phase and noise errors. [`Errors::default`] is error-free.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Errors {
    /// Gain of the active video against blanking (1 = nominal).
    pub video_level: f64,
    /// Black level offset, in IRE.
    pub black_level_ire: f64,
    /// Chroma gain against the burst (1 = nominal).
    pub chroma_level: f64,
    /// Chroma phase against the burst, in degrees (a hue error on NTSC).
    pub hue_deg: f64,
    /// Chroma later than luma, in ns (negative: earlier). Only the chroma's envelope moves: its
    /// phase against the burst, and so the hue, stays.
    pub chroma_delay_ns: f64,
    /// Burst gain (1 = nominal).
    pub burst_level: f64,
    /// Sync gain (1 = nominal).
    pub sync_level: f64,
    /// Unweighted SNR in the standard video band (4.2 MHz on 525 lines, 5.0 on 625), against
    /// the nominal black-to-white amplitude; `None` for no noise.
    pub snr_db: Option<f64>,
}

impl Default for Errors {
    fn default() -> Self {
        Errors {
            video_level: 1.0,
            black_level_ire: 0.0,
            chroma_level: 1.0,
            hue_deg: 0.0,
            chroma_delay_ns: 0.0,
            burst_level: 1.0,
            sync_level: 1.0,
            snr_db: None,
        }
    }
}

impl Errors {
    /// Whether these change nothing.
    pub fn is_neutral(&self) -> bool {
        *self == Errors::default()
    }

    fn chroma_changes(&self) -> bool {
        self.chroma_level != 1.0 || self.hue_deg != 0.0 || self.chroma_delay_ns != 0.0
    }
}

/// What the encoder makes, and how.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EncoderSpec {
    /// The colour system; `None` is NTSC-M on 525 lines and PAL on 625 (or, for an encoded
    /// input, the input's own system).
    pub system: Option<ColorSystem>,
    /// [`SignalForm::Composite`] or [`SignalForm::SVideo`].
    pub form: SignalForm,
    pub axes: Axes,
    /// −3 dB bandwidth of U and V (or of I), MHz.
    pub chroma_bandwidth_mhz: f64,
    /// −3 dB bandwidth of Q with [`Axes::Iq`], MHz.
    pub q_bandwidth_mhz: f64,
    /// −3 dB bandwidth of luma, MHz; `None` leaves it as it comes. On an encoded input it
    /// low-passes the whole signal (Y of S-Video).
    pub luma_bandwidth_mhz: Option<f64>,
    /// Notches luma at fsc before chroma is added, against cross-colour.
    pub luma_notch: bool,
    /// Whether black is raised 7.5 IRE above blanking; `None` follows the system (NTSC-M and
    /// PAL-M yes, the others no).
    pub setup: Option<bool>,
    /// SECAM's settings (used only when the system is SECAM).
    pub secam: Secam,
    pub errors: Errors,
}

/// How a SECAM encoder modulates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Secam {
    /// The frequency deviation against the standard's (280 kHz per unit D'R, 230 kHz per unit
    /// D'B): 1 is nominal.
    pub deviation: f64,
    /// The quality factor of the bell (anti-cloche) pre-emphasis: 16 in the standard.
    pub bell_q: f64,
    /// Whether the vertical identification ("bottle") signals are sent on lines 7–15 and
    /// 320–328.
    pub bottles: bool,
}

impl Default for Secam {
    fn default() -> Self {
        Secam {
            deviation: 1.0,
            bell_q: 16.0,
            bottles: true,
        }
    }
}

impl EncoderSpec {
    /// A consumer-grade composite encoder: equiband 1.3 MHz chroma, no luma filtering.
    pub fn new(form: SignalForm) -> EncoderSpec {
        EncoderSpec {
            system: None,
            form,
            axes: Axes::Uv,
            chroma_bandwidth_mhz: 1.3,
            q_bandwidth_mhz: 0.5,
            luma_bandwidth_mhz: None,
            luma_notch: false,
            setup: None,
            secam: Secam::default(),
            errors: Errors::default(),
        }
    }
}

/// The system a component signal on `standard` is encoded in by default.
pub fn default_system(standard: LineStandard) -> ColorSystem {
    match standard {
        LineStandard::Sd625 | LineStandard::P288 { .. } => ColorSystem::Pal,
        _ => ColorSystem::NtscM,
    }
}

/// Half-width of the chroma band split out of composite, MHz.
const BAND_HALF_MHZ: f64 = 1.3;

/// The chroma band a link splits out of composite, MHz: fsc ± 1.3 MHz, or SECAM's whole FM
/// band (3.9–4.756 MHz and its sidebands).
fn chroma_band(system: ColorSystem) -> (f64, f64) {
    if system == ColorSystem::Secam {
        (3.3, 5.4)
    } else {
        let fsc = system.fsc().expect("a colour system").to_f64() / 1e6;
        (fsc - BAND_HALF_MHZ, fsc + BAND_HALF_MHZ)
    }
}

/// Turns component fields into composite or S-Video, or applies link errors to encoded ones.
#[derive(Debug, Clone)]
pub struct Encoder {
    input: AnalogFormat,
    output: AnalogFormat,
    spec: EncoderSpec,
    raster: Raster,
    /// The output raster's levels and the encoding's black-to-white span, V.
    span_v: f64,
    pedestal_v: f64,
    /// Noise standard deviation over the whole band, V.
    noise_sigma: f32,
    mode: Mode,
}

#[derive(Debug, Clone)]
enum Mode {
    Encode {
        /// Low-passes for U and V (or I and Q); `None` for B/W, which has no chroma.
        chroma: Option<[Fir; 2]>,
        luma: Option<Fir>,
        notch: Option<Fir>,
    },
    Secam {
        tools: Box<secam::Tools>,
        luma: Option<Fir>,
        notch: Option<Fir>,
    },
    Link {
        /// Splits composite chroma out (None on S-Video, whose C is all chroma).
        band: Option<Fir>,
        hilbert: Hilbert,
        luma: Option<Fir>,
        /// Delays the chroma envelope (for a chroma delay error).
        interpolator: Interpolator,
    },
}

impl Encoder {
    pub fn new(input: AnalogFormat, spec: &EncoderSpec) -> Result<Encoder, CoreError> {
        input.validate()?;
        let standard = input.line_standard;
        let refuse = |msg: String| Err(CoreError::Incompatible(msg));
        if standard.is_hd() {
            return refuse("composite and S-Video are SD only (525/625 lines, 240p, 288p)".into());
        }
        if !matches!(spec.form, SignalForm::Composite | SignalForm::SVideo) {
            return refuse(format!(
                "the encoder makes composite or S-Video, not {:?}",
                spec.form
            ));
        }
        let system = match input.form {
            SignalForm::Rf => {
                return refuse(
                    "RF needs a receiver first: convert.a2a or convert.adc demodulates it".into(),
                );
            }
            SignalForm::YPbPr | SignalForm::Rgb => {
                let system = spec.system.unwrap_or_else(|| default_system(standard));
                if !system.supports(standard) {
                    return refuse(format!(
                        "{system:?} is a {}-line system and the input has {} lines",
                        system.line_standard().total_lines(),
                        standard.total_lines()
                    ));
                }
                system
            }
            SignalForm::Composite | SignalForm::SVideo => {
                let own = input.color_system.expect("validated");
                if spec.system.is_some_and(|s| s != own) {
                    return refuse(format!(
                        "the input is already {own:?}; changing the colour system needs a \
                         decoder and an encoder (convert.a2a or convert.standards_converter)"
                    ));
                }
                if input.form == SignalForm::Composite && spec.form == SignalForm::SVideo {
                    return refuse(
                        "composite has to go through a Y/C separator (decode::YcSplitter) \
                         before it can be S-Video"
                            .into(),
                    );
                }
                own
            }
        };
        let is_secam = system == ColorSystem::Secam;
        let mono = system.is_monochrome();
        if spec.axes == Axes::Iq && (system.is_pal() || is_secam) {
            return refuse("I/Q axes are NTSC only; PAL is equiband U/V and SECAM D'R/D'B".into());
        }
        let output = AnalogFormat {
            line_standard: standard,
            color_system: Some(system),
            form: spec.form,
            sync: SyncType::Embedded,
            sample_rate: input.sample_rate,
            levels: Levels::for_system(system),
        };
        output.validate()?;
        let raster = Raster::new(output)?;
        let fs = raster.fs_mhz();
        // B/W has no chroma band to fit under the sample rate.
        let fsc = system.fsc().map_or(0.0, |f| f.to_f64() / 1e6);
        let encoding = !input.form.is_encoded();
        let chroma_top = match (encoding, is_secam) {
            _ if mono => 0.0,
            // The FM band's top and its first sidebands.
            (true, true) => secam::F_MAX_MHZ + spec.chroma_bandwidth_mhz.min(0.5),
            (true, false) => fsc + spec.chroma_bandwidth_mhz,
            (false, _) => chroma_band(system).1,
        };
        if chroma_top > fs / 4.0 {
            return refuse(format!(
                "chroma reaches {chroma_top:.2} MHz, which needs a sample rate of at least \
                 {:.1} MHz ({fs:.1} MHz now); raise the sample rate",
                4.0 * chroma_top
            ));
        }
        let delay_us = spec.errors.chroma_delay_ns / 1000.0;
        let lowpass = |mhz: f64, delay_us: f64| -> Result<Fir, CoreError> {
            if mhz <= 0.0 {
                return Err(CoreError::InvalidFormat(format!(
                    "bandwidth {mhz} MHz must be positive"
                )));
            }
            let lp = Lowpass::new(Shape::Gaussian, mhz);
            lp.check(fs)?;
            Ok(lp.fir_delayed(fs, delay_us))
        };
        let luma = spec
            .luma_bandwidth_mhz
            .map(|mhz| lowpass(mhz, 0.0))
            .transpose()?;
        let notch_at = if is_secam { secam::BELL_MHZ } else { fsc };
        // B/W has no subcarrier to notch for.
        let notch = (spec.luma_notch && !mono)
            .then(|| Fir::notch(fs * 1e6, notch_at * 1e6, 2.0e6, 1.0e6, 40.0));
        let mode = if encoding && is_secam {
            if !(spec.secam.deviation > 0.0 && spec.secam.bell_q > 1.26) {
                return Err(CoreError::InvalidFormat(format!(
                    "SECAM needs a positive deviation and a bell Q above 1.26 (got {} and {})",
                    spec.secam.deviation, spec.secam.bell_q
                )));
            }
            Mode::Secam {
                tools: Box::new(secam::Tools::new(
                    fs,
                    lowpass(spec.chroma_bandwidth_mhz, delay_us)?,
                    &spec.secam,
                )),
                luma,
                notch,
            }
        } else if encoding {
            let second = match spec.axes {
                Axes::Uv => spec.chroma_bandwidth_mhz,
                Axes::Iq => spec.q_bandwidth_mhz,
            };
            let chroma = if mono {
                None
            } else {
                Some([
                    lowpass(spec.chroma_bandwidth_mhz, delay_us)?,
                    lowpass(second, delay_us)?,
                ])
            };
            Mode::Encode {
                chroma,
                luma,
                notch,
            }
        } else {
            Mode::Link {
                band: (input.form == SignalForm::Composite && !mono).then(|| {
                    let (low, high) = chroma_band(system);
                    Fir::bandpass(fs * 1e6, low * 1e6, high * 1e6, 0.6e6, 50.0)
                }),
                hilbert: Hilbert::new(fs * 1e6, 0.5e6, 50.0),
                luma,
                interpolator: Interpolator::new(),
            }
        };
        let levels = output.levels;
        let setup = spec.setup.unwrap_or(system.has_setup());
        let pedestal_v = if setup { 7.5 * levels.ire_v } else { 0.0 };
        let span_v = levels.white_v - pedestal_v;
        let noise_sigma = spec.errors.snr_db.map_or(0.0, |snr| {
            let band = match system.line_standard() {
                LineStandard::Sd625 => 5.0,
                _ => 4.2,
            };
            let nominal = levels.white_v - levels.black_v;
            (nominal / libm::pow(10.0, snr / 20.0) * libm::sqrt(fs / 2.0 / band)) as f32
        });
        Ok(Encoder {
            input,
            output,
            spec: *spec,
            raster,
            span_v,
            pedestal_v,
            noise_sigma,
            mode,
        })
    }

    /// The format of the fields this encoder makes.
    pub fn format(&self) -> AnalogFormat {
        self.output
    }

    /// Whether an input field comes out unchanged (an encoded input of the output's form with
    /// no errors, no bandwidth limit and no noise), so it can be passed on as it is.
    pub fn passes_through(&self) -> bool {
        matches!(self.mode, Mode::Link { luma: None, .. })
            && self.input.form == self.output.form
            && self.spec.errors.is_neutral()
    }

    /// Encodes (or applies the link errors to) one field. Noise comes from `seeder`, one
    /// generator per line, so the output doesn't depend on threading.
    pub fn process(&self, field: &AnalogField, seeder: &Seeder) -> Result<AnalogField, CoreError> {
        assert_eq!(
            field.format(),
            &self.input,
            "the field is not in the format the encoder was made for"
        );
        let mut out = AnalogField::new(self.output, field.field_index())?;
        out.copy_playback_from(field);
        match &self.mode {
            Mode::Encode {
                chroma,
                luma,
                notch,
            } => self.encode(
                field,
                &mut out,
                chroma.as_ref(),
                luma.as_ref(),
                notch.as_ref(),
            ),
            Mode::Secam { tools, luma, notch } => {
                self.encode_secam(field, &mut out, tools, luma.as_ref(), notch.as_ref())
            }
            Mode::Link {
                band,
                hilbert,
                luma,
                interpolator,
            } => self.link(
                field,
                &mut out,
                band.as_ref(),
                (hilbert, interpolator),
                luma.as_ref(),
            ),
        }
        self.add_noise(&mut out, seeder);
        Ok(out)
    }

    /// Where chroma and burst go: channel 0 (composite) or 1 (S-Video C).
    fn chroma_channel(&self) -> usize {
        usize::from(self.output.form == SignalForm::SVideo)
    }

    fn add_noise(&self, field: &mut AnalogField, seeder: &Seeder) {
        if self.noise_sigma == 0.0 {
            return;
        }
        let index = field.field_index();
        let spl = field.samples_per_line() as usize;
        let channels = self.output.form.channel_count();
        let mut noise = vec![0.0f32; spl];
        for n in 0..field.line_count() {
            for ch in 0..channels {
                let mut rng = seeder.stream(ch as u32).rng(index, n);
                mrvs_dsp::noise::white_gaussian(&mut rng, self.noise_sigma, &mut noise);
                for (o, v) in field.line_mut(ch, n).iter_mut().zip(&noise) {
                    *o += *v;
                }
            }
        }
    }

    /// The output gate (0 outside the active window) at every sample of frame line `line`, or
    /// `None` for lines with no picture.
    fn gate(&self, line: u32) -> Option<Vec<f32>> {
        let active = self.raster.active(line)?;
        let window = self.raster.gate_samples(&active);
        let mut gate = vec![0.0f32; self.raster.samples_per_line() as usize];
        for i in window {
            gate[i as usize] = self.raster.gate(&active, self.raster.time_us(i)) as f32;
        }
        Some(gate)
    }
}
