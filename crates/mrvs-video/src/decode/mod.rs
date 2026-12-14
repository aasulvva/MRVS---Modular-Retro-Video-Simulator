//! The composite and S-Video decoder: `[ANALOG-VIDEO]` CVBS or Y/C to component YPbPr, the way real
//! TVs, VCRs and capture cards decoded it, and the Y/C separator alone (composite to S-Video).
//!
//! Like the encoder, [`Decoder`] works on whole fields on the line-locked grid, and time-base
//! errors stay in `timing_offsets`. It is stateful: fields go in in order (its PLLs run across
//! them) and come out [`Decoder::latency`] fields later (the adaptive comb looks ahead).
//!
//! 1. **Sync separation**: a slicer finds each line's leading sync edge, a horizontal
//!    PLL follows it, and what it doesn't follow becomes the output's timing offsets (flagging
//!    after a head switch, jitter from noise). A vertical integrator finds vertical sync.
//! 2. **Burst lock**: the burst PLL, PAL ident, ACC and the colour killer (on a weak burst, or
//!    a noisy one).
//! 3. **Y/C separation**: the notch, the line combs or the adaptive frame comb,
//!    at baseband, with their taps taken from the colour system; or, on PAL, Transform PAL in
//!    2D or 3D (adapted from ld-decode), which separates in the frequency domain.
//! 4. **Demodulation:** the chroma is turned by what the burst PLL didn't follow, averaged with
//!    the previous line on delay-line PAL, scaled by ACC, low-passed on U/V or I/Q, and
//!    matrixed to Pb/Pr. Luma is clamped on the back porch and the setup taken off.
//!
//! SECAM has its own path (`decode/secam.rs`): an FM decoder with line identification and a 1H delay
//! line, and a luma trap in place of the separator.
//!
//! B/W (`ColorSystem::Mono525`/`Mono625`) has sync separation and the porch clamp only: luma is
//! the whole signal (Y on S-Video), as on a B/W monitor or a colour set that switches its trap
//! out, and Pb/Pr are zero.
//!
//! A decoder set to another system on the same line count ([`DecoderSpec::system`]) reads the
//! samples as that system: its subcarrier, burst, V switch, ident, separator and setup, against
//! the signal's own. NTSC-M and PAL-M sit 3.9 kHz apart, beyond the burst PLL's pull range, so
//! the colour is killed (or rolls with the killer off); PAL-60 and NTSC-4.43 share a subcarrier,
//! so the burst locks and only the V switch is wrong.

pub(crate) mod burst;
mod secam;
mod separate;
pub(crate) mod sync;
mod transform;

use mrvs_core::CoreError;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SyncType};
use mrvs_core::standards::{ColorSystem, Levels};
use mrvs_dsp::fir::{Fir, FirScratch};
use rayon::prelude::*;

pub use secam::{SecamDecode, SecamIdent};
pub use separate::{Resolved, comb_distance, frame_distance};
pub use transform::TransformDims;

use crate::analog_out::{Lowpass, Shape};
use crate::colour::{iq_to_uv, uv_to_iq, uv_to_pbpr};
use crate::composite::Axes;
use crate::composite::baseband::rotate;
use crate::encode::v_switch;
use crate::raster::Raster;
use burst::{BurstLock, Killer, LineChroma};
use secam::SecamDecoder;
use separate::{Separator, Split};
use sync::{SyncResult, SyncSeparator};

/// How luma and chroma are separated on a composite input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Separation {
    /// A notch at fsc for luma and a band-pass for chroma, as cheap TVs and VCRs had: soft
    /// luma, heavy cross-colour, dot crawl at colour edges.
    Notch,
    /// The "1H comb": the line and the nearest line with inverted subcarrier (on PAL two lines
    /// away). Hanging dots on vertical colour transitions.
    Comb2Line,
    /// The "2H comb": three lines, ¼ ½ ¼. Fewer hanging dots, more vertical chroma smear.
    #[default]
    Comb3Line,
    /// Motion adaptive: a frame comb where the picture is still, the three-line comb where it
    /// moves, as late-1990s TVs and capture cards did.
    Adaptive3D,
    /// Transform PAL within each field (ld-decode's 2D filter): chroma is what is symmetric
    /// about the subcarrier in the frequency domain. PAL, PAL-M and PAL-N only; elsewhere the
    /// 2H comb.
    TransformPal2D,
    /// Transform PAL across eight fields (ld-decode's 3D filter), 7 fields of delay. PAL,
    /// PAL-M and PAL-N only; elsewhere the adaptive comb.
    TransformPal3D,
}

/// How a PAL decoder uses the line before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PalMode {
    /// No averaging: a phase error shows as Hanover bars.
    Simple,
    /// U and V averaged with the previous line (the glass delay line), so a phase error becomes
    /// a small saturation loss.
    #[default]
    DelayLine,
}

/// What the decoder does, and how.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecoderSpec {
    /// The colour system the decoder is set to: `None` follows the signal; another system on
    /// the same line count misreads it, as a set switched to the wrong standard did.
    pub system: Option<ColorSystem>,
    pub separation: Separation,
    pub pal: PalMode,
    pub axes: Axes,
    /// −3 dB bandwidth of the demodulated U and V (or I), MHz.
    pub chroma_bandwidth_mhz: f64,
    /// −3 dB bandwidth of Q with [`Axes::Iq`], MHz.
    pub q_bandwidth_mhz: f64,
    /// Whether black is taken as 7.5 IRE above blanking; `None` follows the system.
    pub setup: Option<bool>,
    /// Noise bandwidth of the burst PLL, Hz.
    pub burst_pll_hz: f64,
    /// The burst PLL's pull range (its VCXO's), ±Hz: a subcarrier further off slips.
    pub burst_pull_hz: f64,
    /// Automatic chroma control: chroma scaled by nominal over measured burst.
    pub acc: bool,
    /// The colour killer turns chroma off below this burst level, % of nominal (0: never).
    pub killer_percent: f64,
    /// The noise killer turns chroma off when the burst's SNR falls below this, dB (0: never).
    /// Weak RF keeps its burst level (the receiver's AGC holds it) but buries it in noise.
    pub killer_noise_db: f64,
    /// The killer turns chroma back on this much (% of the threshold) above where it turned it
    /// off, so a level near the threshold doesn't flicker.
    pub killer_hysteresis_percent: f64,
    /// Time constant of the horizontal PLL, in lines.
    pub h_pll_lines: f64,
    /// Time constant of the vertical sync integrator, µs.
    pub v_integrator_us: f64,
    /// Adaptive comb: the low-frequency frame difference (% of black-to-white) where the frame
    /// comb starts giving way to the line comb (it is gone at twice this).
    pub motion_threshold_percent: f64,
    /// Transform PAL: how similar (0–1) a bin and its reflection must be to count as chroma.
    pub transform_threshold: f64,
    /// SECAM's line identification and cloche.
    pub secam: SecamDecode,
}

impl Default for DecoderSpec {
    fn default() -> Self {
        DecoderSpec {
            system: None,
            separation: Separation::default(),
            pal: PalMode::default(),
            axes: Axes::Uv,
            chroma_bandwidth_mhz: 1.3,
            q_bandwidth_mhz: 0.5,
            setup: None,
            burst_pll_hz: 500.0,
            burst_pull_hz: 500.0,
            acc: true,
            killer_percent: 20.0,
            killer_noise_db: 10.0,
            killer_hysteresis_percent: 25.0,
            h_pll_lines: 20.0,
            v_integrator_us: 20.0,
            motion_threshold_percent: 2.0,
            transform_threshold: DEFAULT_TRANSFORM_THRESHOLD,
            secam: SecamDecode::default(),
        }
    }
}

/// Transform PAL's threshold, as in ld-decode.
pub const DEFAULT_TRANSFORM_THRESHOLD: f64 = 0.4;

/// Checks a Transform PAL threshold.
fn check_threshold(t: f64) -> Result<(), CoreError> {
    if !(0.0..=1.0).contains(&t) {
        return Err(CoreError::InvalidFormat(format!(
            "the Transform PAL threshold {t} must be between 0 and 1"
        )));
    }
    Ok(())
}

/// The band-pass reaches this far past the chroma bandwidth, so the decoder's chroma response
/// is its low-pass's.
const BAND_MARGIN_MHZ: f64 = 0.5;

fn refuse<T>(why: impl Into<String>) -> Result<T, CoreError> {
    Err(CoreError::Incompatible(why.into()))
}

/// Checks that `input` is a decodable SD composite or S-Video signal with room for the chroma
/// band reaching `band_half_mhz` past fsc (on SECAM, its own band).
fn check_input(
    input: &AnalogFormat,
    band_half_mhz: f64,
) -> Result<(Raster, ColorSystem), CoreError> {
    if !matches!(input.form, SignalForm::Composite | SignalForm::SVideo) {
        return refuse(format!(
            "the decoder takes composite or S-Video, not {:?}",
            input.form
        ));
    }
    if input.line_standard.is_hd() {
        return refuse("composite and S-Video are SD only");
    }
    let Some(system) = input.color_system else {
        return refuse("an encoded signal needs a colour system");
    };
    let raster = Raster::new(*input)?;
    if system.is_monochrome() {
        return Ok((raster, system));
    }
    let fs = raster.fs_mhz();
    let top = if system == ColorSystem::Secam {
        secam::BAND_MHZ.1 + 0.3
    } else {
        system.fsc().expect("a colour system").to_f64() / 1e6 + band_half_mhz + 0.3
    };
    if top > fs / 4.0 {
        return refuse(format!(
            "the chroma band reaches {top:.2} MHz, which needs a sample rate of at least \
             {:.1} MHz ({fs:.1} MHz now); raise the sample rate",
            4.0 * top
        ));
    }
    Ok((raster, system))
}

/// The system a decoder set to `forced` reads `input` as, where that isn't the input's own:
/// one on the input's line count (another line count is a sync problem, not a decoding one).
fn forced_system(
    input: &AnalogFormat,
    forced: Option<ColorSystem>,
) -> Result<Option<ColorSystem>, CoreError> {
    let (Some(forced), Some(own)) = (forced, input.color_system) else {
        return Ok(None);
    };
    if forced == own {
        return Ok(None);
    }
    if !forced.supports(input.line_standard) {
        return refuse(format!(
            "the decoder is set to {forced:?}, a {}-line system, and the input ({own:?}) has \
             {} lines; a decoder can only misread the colour system on the same line count",
            forced.line_standard().total_lines(),
            own.line_standard().total_lines()
        ));
    }
    Ok(Some(forced))
}

/// A composite or S-Video decoder.
pub struct Decoder {
    input: AnalogFormat,
    /// The system the fields are read as, where it isn't their own.
    read_as: Option<ColorSystem>,
    inner: Inner,
}

enum Inner {
    Qam {
        separator: Box<Separator>,
        state: Box<State>,
    },
    Secam(Box<SecamDecoder>),
    Mono(Box<MonoDecoder>),
}

/// A B/W decoder: sync separation and the porch clamp, luma only.
struct MonoDecoder {
    output: AnalogFormat,
    in_raster: Raster,
    out_raster: Raster,
    sync: SyncSeparator,
    pedestal_v: f64,
    span_v: f64,
    porch: std::ops::Range<usize>,
}

/// What a SECAM input's separation resolves to: the trap (a notch).
const NOTCH: Resolved = Resolved {
    comb: None,
    frame: None,
    transform: None,
};

/// Everything but the separator (which owns the field history).
struct State {
    system: ColorSystem,
    output: AnalogFormat,
    in_raster: Raster,
    out_raster: Raster,
    sync: SyncSeparator,
    burst: BurstLock,
    lowpass: [Fir; 2],
    axes: Axes,
    delay_line: bool,
    pedestal_v: f64,
    span_v: f64,
    porch: std::ops::Range<usize>,
}

impl Decoder {
    pub fn new(input: AnalogFormat, spec: &DecoderSpec) -> Result<Decoder, CoreError> {
        let widest = match spec.axes {
            Axes::Uv => spec.chroma_bandwidth_mhz,
            Axes::Iq => spec.chroma_bandwidth_mhz.max(spec.q_bandwidth_mhz),
        };
        let band_half = widest + BAND_MARGIN_MHZ;
        let read_as = forced_system(&input, spec.system)?;
        let format = AnalogFormat {
            color_system: read_as.or(input.color_system),
            ..input
        };
        let (raster, system) = check_input(&format, band_half)?;
        if spec.axes == Axes::Iq && (system.is_pal() || system == ColorSystem::Secam) {
            return refuse("I/Q demodulation is NTSC only");
        }
        for (what, v) in [
            ("burst PLL bandwidth", spec.burst_pll_hz),
            ("burst PLL pull range", spec.burst_pull_hz),
            ("H-PLL time constant", spec.h_pll_lines),
            ("V integrator time constant", spec.v_integrator_us),
        ] {
            if v.is_nan() || v <= 0.0 {
                return Err(CoreError::InvalidFormat(format!(
                    "the {what} must be positive"
                )));
            }
        }
        check_threshold(spec.transform_threshold)?;
        let fs = raster.fs_mhz();
        let lowpass = |mhz: f64| -> Result<Fir, CoreError> {
            if mhz.is_nan() || mhz <= 0.0 {
                return Err(CoreError::InvalidFormat(format!(
                    "bandwidth {mhz} MHz must be positive"
                )));
            }
            let lp = Lowpass::new(Shape::Gaussian, mhz);
            lp.check(fs)?;
            Ok(lp.fir(fs))
        };
        let second = match spec.axes {
            Axes::Uv => spec.chroma_bandwidth_mhz,
            Axes::Iq => spec.q_bandwidth_mhz,
        };
        let lowpass = [lowpass(spec.chroma_bandwidth_mhz)?, lowpass(second)?];
        let output = AnalogFormat {
            line_standard: input.line_standard,
            color_system: None,
            form: SignalForm::YPbPr,
            sync: SyncType::Embedded,
            sample_rate: input.sample_rate,
            levels: Levels::component(),
        };
        output.validate()?;
        if system == ColorSystem::Secam {
            return Ok(Decoder {
                input,
                read_as,
                inner: Inner::Secam(Box::new(SecamDecoder::new(raster, output, spec)?)),
            });
        }
        let levels = input.levels;
        let setup = spec.setup.unwrap_or(system.has_setup());
        let pedestal_v = if setup { 7.5 * levels.ire_v } else { 0.0 };
        let span_v = levels.white_v - pedestal_v;
        let (a, b) = sync::porch_window(&raster);
        let porch = (libm::ceil(a * fs) as usize)..(libm::floor(b * fs) as usize);
        if system.is_monochrome() {
            return Ok(Decoder {
                input,
                read_as,
                inner: Inner::Mono(Box::new(MonoDecoder {
                    output,
                    out_raster: Raster::new(output)?,
                    sync: SyncSeparator::new(
                        raster.clone(),
                        spec.h_pll_lines,
                        spec.v_integrator_us,
                    ),
                    pedestal_v,
                    span_v,
                    porch,
                    in_raster: raster,
                })),
            });
        }
        let motion_v = spec.motion_threshold_percent / 100.0 * (levels.white_v - levels.black_v);
        let separator = Separator::new(
            raster.clone(),
            spec.separation,
            band_half,
            motion_v,
            spec.transform_threshold,
        );
        Ok(Decoder {
            input,
            read_as,
            inner: Inner::Qam {
                separator: Box::new(separator),
                state: Box::new(State {
                    system,
                    output,
                    out_raster: Raster::new(output)?,
                    sync: SyncSeparator::new(
                        raster.clone(),
                        spec.h_pll_lines,
                        spec.v_integrator_us,
                    ),
                    burst: BurstLock::new(
                        raster.clone(),
                        spec.burst_pll_hz,
                        spec.burst_pull_hz,
                        spec.acc,
                        Killer {
                            fraction: spec.killer_percent / 100.0,
                            noise_db: spec.killer_noise_db,
                            hysteresis: 1.0 + spec.killer_hysteresis_percent / 100.0,
                        },
                    ),
                    lowpass,
                    axes: spec.axes,
                    delay_line: system.is_pal() && spec.pal == PalMode::DelayLine,
                    pedestal_v,
                    span_v,
                    porch,
                    in_raster: raster,
                }),
            },
        })
    }

    /// The format of the decoded fields: YPbPr at the input's standard and sample rate.
    pub fn format(&self) -> AnalogFormat {
        match &self.inner {
            Inner::Qam { state, .. } => state.output,
            Inner::Secam(d) => d.format(),
            Inner::Mono(d) => d.output,
        }
    }

    /// What the separator really does on this input (after the fallbacks); on SECAM the trap.
    pub fn resolved(&self) -> Resolved {
        match &self.inner {
            Inner::Qam { separator, .. } => separator.resolved(),
            Inner::Secam(_) | Inner::Mono(_) => NOTCH,
        }
    }

    /// Fields of delay between [`Decoder::push`] and its output.
    pub fn latency(&self) -> usize {
        match &self.inner {
            Inner::Qam { separator, .. } => separator.latency(),
            Inner::Secam(_) | Inner::Mono(_) => 0,
        }
    }

    /// Decodes the next field. Returns the field that is now complete, if any.
    pub fn push(&mut self, field: AnalogField) -> Vec<AnalogField> {
        assert_eq!(
            field.format(),
            &self.input,
            "the field is not in the format the decoder was made for"
        );
        let field = match self.read_as {
            Some(system) => field.read_as(system).expect("checked in Decoder::new"),
            None => field,
        };
        match &mut self.inner {
            Inner::Qam { separator, state } => {
                let mut out = Vec::new();
                separator.push(field, |f, lines| out.push(state.decode(f, lines)));
                out
            }
            Inner::Secam(d) => vec![d.decode(&field)],
            Inner::Mono(d) => vec![d.decode(&field)],
        }
    }

    /// At the end of the stream: the fields still held back.
    pub fn finish(&mut self) -> Vec<AnalogField> {
        match &mut self.inner {
            Inner::Qam { separator, state } => {
                let mut out = Vec::new();
                separator.finish(|f, lines| out.push(state.decode(f, lines)));
                out
            }
            Inner::Secam(_) | Inner::Mono(_) => Vec::new(),
        }
    }
}

impl MonoDecoder {
    fn decode(&mut self, field: &AnalogField) -> AnalogField {
        let sync = self.sync.process(field);
        let spl = field.samples_per_line() as usize;
        let fim = field.field_in_frame();
        let scale = (self.output.levels.white_v - self.output.levels.black_v) / self.span_v;
        let porch = self.porch.start.min(spl)..self.porch.end.min(spl);
        let decoded: Vec<Option<[Vec<f32>; 3]>> = (0..field.line_count())
            .into_par_iter()
            .map(|n| {
                let line = self.in_raster.frame_line(fim, n);
                let active = self.out_raster.active(line)?;
                let x = field.line(0, n);
                let clamp = if porch.is_empty() {
                    0.0
                } else {
                    x[porch.clone()].iter().map(|v| f64::from(*v)).sum::<f64>() / porch.len() as f64
                };
                let mut y = vec![0.0f32; spl];
                for i in self.out_raster.gate_samples(&active) {
                    let i = i as usize;
                    let g = self
                        .out_raster
                        .gate(&active, self.out_raster.time_us(i as u32));
                    y[i] = (g * (f64::from(x[i]) - clamp - self.pedestal_v) * scale) as f32;
                }
                Some([y, vec![0.0f32; spl], vec![0.0f32; spl]])
            })
            .collect();
        assemble(&self.out_raster, self.output, field, &decoded, &sync)
    }
}

impl State {
    fn decode(&mut self, field: &AnalogField, lines: Vec<Option<Split>>) -> AnalogField {
        let sync = self.sync.process(field);
        let chroma = self.burst.process(field);
        let spl = field.samples_per_line() as usize;
        let fim = field.field_in_frame();
        // Turn by what the burst PLL didn't follow; fix the V switch on a wrong PAL ident.
        let turned: Vec<Option<Split>> = lines
            .into_par_iter()
            .enumerate()
            .map(|(n, split)| {
                let mut s = split?;
                let LineChroma {
                    rotate_deg, flip_v, ..
                } = chroma[n];
                let switch = v_switch(self.system, field.absolute_line(n as u32));
                rotate(&mut s.u, &mut s.v, switch * rotate_deg, 1.0);
                if flip_v {
                    s.v.iter_mut().for_each(|v| *v = -*v);
                }
                Some(s)
            })
            .collect();
        let decoded: Vec<Option<[Vec<f32>; 3]>> = (0..turned.len())
            .into_par_iter()
            .map_init(FirScratch::default, |scratch, n| {
                let s = turned[n].as_ref()?;
                let line = self.in_raster.frame_line(fim, n as u32);
                let active = self.out_raster.active(line)?;
                let (mut u, mut v) = (s.u.clone(), s.v.clone());
                if self.delay_line
                    && let Some(Some(prev)) = n.checked_sub(1).map(|m| &turned[m])
                {
                    for i in 0..spl {
                        u[i] = 0.5 * (u[i] + prev.u[i]);
                        v[i] = 0.5 * (v[i] + prev.v[i]);
                    }
                }
                let gain = chroma[n].gain as f32;
                // On I/Q, filter I and Q; otherwise U and V.
                let iq = self.axes == Axes::Iq;
                if iq {
                    for i in 0..spl {
                        let (a, b) = uv_to_iq(f64::from(u[i]), f64::from(v[i]));
                        u[i] = a as f32;
                        v[i] = b as f32;
                    }
                }
                let mut tmp = vec![0.0f32; spl];
                self.lowpass[0].apply(&u, &mut tmp, scratch);
                std::mem::swap(&mut u, &mut tmp);
                self.lowpass[1].apply(&v, &mut tmp, scratch);
                std::mem::swap(&mut v, &mut tmp);
                let x = field.line(0, n as u32);
                let porch = self.porch.start.min(spl)..self.porch.end.min(spl);
                let clamp = if porch.is_empty() {
                    0.0
                } else {
                    x[porch.clone()].iter().map(|v| f64::from(*v)).sum::<f64>() / porch.len() as f64
                };
                let out_span = self.output.levels.white_v - self.output.levels.black_v;
                let scale = out_span / self.span_v;
                let (mut y_out, mut pb_out, mut pr_out) =
                    (vec![0.0f32; spl], vec![0.0f32; spl], vec![0.0f32; spl]);
                for i in self.out_raster.gate_samples(&active) {
                    let i = i as usize;
                    let g = self
                        .out_raster
                        .gate(&active, self.out_raster.time_us(i as u32));
                    let (mut a, mut b) = (f64::from(u[i]), f64::from(v[i]));
                    if iq {
                        (a, b) = iq_to_uv(a, b);
                    }
                    let (pb, pr) = uv_to_pbpr(a * f64::from(gain), b * f64::from(gain));
                    y_out[i] = (g * (f64::from(s.y[i]) - clamp - self.pedestal_v) * scale) as f32;
                    pb_out[i] = (g * pb * scale) as f32;
                    pr_out[i] = (g * pr * scale) as f32;
                }
                Some([y_out, pb_out, pr_out])
            })
            .collect();
        assemble(&self.out_raster, self.output, field, &decoded, &sync)
    }
}

/// The decoded field: each picture line's planes, moved by the vertical sync's shift (the
/// output's own blanking stays where it is), the output's sync, and the timing offsets.
fn assemble(
    out_raster: &Raster,
    output: AnalogFormat,
    field: &AnalogField,
    decoded: &[Option<[Vec<f32>; 3]>],
    sync: &SyncResult,
) -> AnalogField {
    let fim = field.field_in_frame();
    let mut out =
        AnalogField::new(output, field.field_index()).expect("the output format is valid");
    let count = field.line_count() as i64;
    for n in 0..count {
        let from = n + i64::from(sync.shift);
        if !(0..count).contains(&from) {
            continue;
        }
        let line = out_raster.frame_line(fim, n as u32);
        if out_raster.active(line).is_none() {
            continue;
        }
        if let Some(planes) = &decoded[from as usize] {
            for (ch, plane) in planes.iter().enumerate() {
                out.line_mut(ch, n as u32).copy_from_slice(plane);
            }
        }
    }
    out_raster.write_sync(&mut out);
    out.timing_offsets_mut().copy_from_slice(&sync.offsets);
    out.copy_dropouts_shifted(field, sync.shift);
    out
}

/// The Y/C separator alone: composite in, S-Video out, as a comb-filter box or a VCR's S-Video
/// output made it. Y + C equals the input; burst goes to C.
pub struct YcSplitter {
    input: AnalogFormat,
    output: AnalogFormat,
    kind: SplitKind,
    raster: Raster,
}

enum SplitKind {
    Qam(Box<Separator>),
    /// SECAM: a band split around the FM subcarrier.
    Secam(Fir),
    /// B/W: all of it is Y, and C is silent.
    Mono,
}

impl YcSplitter {
    /// `transform_threshold` is used by the Transform PAL separations
    /// ([`DEFAULT_TRANSFORM_THRESHOLD`] is ld-decode's).
    pub fn new(
        input: AnalogFormat,
        separation: Separation,
        transform_threshold: f64,
    ) -> Result<YcSplitter, CoreError> {
        if input.form != SignalForm::Composite {
            return refuse("the Y/C separator takes composite");
        }
        let band_half = 1.3 + BAND_MARGIN_MHZ;
        let (raster, system) = check_input(&input, band_half)?;
        check_threshold(transform_threshold)?;
        let levels = input.levels;
        let motion_v = DecoderSpec::default().motion_threshold_percent / 100.0
            * (levels.white_v - levels.black_v);
        let kind = if system.is_monochrome() {
            SplitKind::Mono
        } else if system == ColorSystem::Secam {
            SplitKind::Secam(secam::band(raster.fs_mhz() * 1e6))
        } else {
            SplitKind::Qam(Box::new(Separator::new(
                raster.clone(),
                separation,
                band_half,
                motion_v,
                transform_threshold,
            )))
        };
        Ok(YcSplitter {
            input,
            output: AnalogFormat {
                form: SignalForm::SVideo,
                ..input
            },
            kind,
            raster,
        })
    }

    pub fn format(&self) -> AnalogFormat {
        self.output
    }

    pub fn resolved(&self) -> Resolved {
        match &self.kind {
            SplitKind::Qam(separator) => separator.resolved(),
            SplitKind::Secam(_) | SplitKind::Mono => NOTCH,
        }
    }

    pub fn latency(&self) -> usize {
        match &self.kind {
            SplitKind::Qam(separator) => separator.latency(),
            SplitKind::Secam(_) | SplitKind::Mono => 0,
        }
    }

    pub fn push(&mut self, field: AnalogField) -> Vec<AnalogField> {
        assert_eq!(
            field.format(),
            &self.input,
            "not the splitter's input format"
        );
        let YcSplitter {
            kind,
            raster,
            output,
            ..
        } = self;
        match kind {
            SplitKind::Qam(separator) => {
                let mut out = Vec::new();
                separator.push(field, |f, lines| {
                    out.push(split(raster, *output, separator_band(f, raster), f, lines))
                });
                out
            }
            SplitKind::Secam(band) => vec![secam::split(raster, band, *output, &field)],
            SplitKind::Mono => {
                let mut out = AnalogField::new(*output, field.field_index())
                    .expect("the output format is valid");
                for n in 0..field.line_count() {
                    out.line_mut(0, n).copy_from_slice(field.line(0, n));
                }
                out.copy_playback_from(&field);
                vec![out]
            }
        }
    }

    pub fn finish(&mut self) -> Vec<AnalogField> {
        let YcSplitter {
            kind,
            raster,
            output,
            ..
        } = self;
        let SplitKind::Qam(separator) = kind else {
            return Vec::new();
        };
        let mut out = Vec::new();
        separator.finish(|f, lines| {
            out.push(split(raster, *output, separator_band(f, raster), f, lines))
        });
        out
    }
}

/// The burst window of each line with sync, band-passed (C's burst).
fn separator_band(field: &AnalogField, raster: &Raster) -> Vec<Option<Vec<f32>>> {
    let system = field.format().color_system.expect("encoded");
    let fs = raster.fs_mhz() * 1e6;
    let fsc = system.fsc().expect("a colour system").to_f64();
    let half = (1.3 + BAND_MARGIN_MHZ) * 1e6;
    let band = Fir::bandpass(fs, fsc - half, fsc + half, 0.6e6, 50.0);
    let fim = field.field_in_frame();
    (0..field.line_count())
        .into_par_iter()
        .map_init(FirScratch::default, |scratch, n| {
            if !raster.has_hsync(raster.frame_line(fim, n)) {
                return None;
            }
            let x = field.line(0, n);
            let mut bp = vec![0.0f32; x.len()];
            band.apply(x, &mut bp, scratch);
            Some(bp)
        })
        .collect()
}

/// Builds the S-Video field: C is the separated chroma in the active window and the
/// band-passed burst; Y is the rest.
fn split(
    raster: &Raster,
    output: AnalogFormat,
    bursts: Vec<Option<Vec<f32>>>,
    field: &AnalogField,
    lines: Vec<Option<Split>>,
) -> AnalogField {
    let fim = field.field_in_frame();
    let mut out =
        AnalogField::new(output, field.field_index()).expect("the output format is valid");
    let burst = raster.burst_samples();
    for n in 0..field.line_count() {
        let x = field.line(0, n);
        let mut c = vec![0.0f32; x.len()];
        let line = raster.frame_line(fim, n);
        if let (Some(s), Some(active)) = (&lines[n as usize], raster.active(line)) {
            for i in raster.gate_samples(&active) {
                let g = raster.gate(&active, raster.time_us(i)) as f32;
                let i = i as usize;
                c[i] = g * (x[i] - s.y[i]);
            }
        }
        if let Some(bp) = &bursts[n as usize] {
            for i in burst.clone() {
                c[i as usize] = bp[i as usize];
            }
        }
        let y: Vec<f32> = x.iter().zip(&c).map(|(a, b)| a - b).collect();
        out.line_mut(0, n).copy_from_slice(&y);
        out.line_mut(1, n).copy_from_slice(&c);
    }
    out.copy_playback_from(field);
    out
}
