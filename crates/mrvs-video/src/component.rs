//! Component links: YPbPr and RGB, SD and HD, with the conversions and errors of a real
//! component path.
//!
//! [`ComponentLink`] works on whole fields at the input's sample rate, like the composite
//! [`Encoder`](crate::composite::Encoder). Per field:
//!
//! 1. **Conversion**, only when the form, the levels or the sync change. The active window is
//!    read at the input's levels, matrixed between Y'PbPr and R'G'B' (BT.601 on SD, BT.709 on
//!    HD) and written at the output's levels; sync is then written fresh for the output's sync
//!    type. Blanking-interval content other than sync (test lines, a burst) isn't carried
//!    across a conversion. Without a conversion the input's waveform is used as it is.
//! 2. **The link, per video channel**, on the whole channel (its sync too, as an amplifier or a
//!    cable would): a gain, a delay (the difference between channels is the skew that fringes
//!    colour edges) and a low-pass.
//! 3. **Cable HF loss** on every channel, the sync channels too: coax skin effect,
//!    H(f) = exp(−k·√(j·2πf)). Its loss in dB grows as √f, and the matching phase gives a fast
//!    edge followed by a slow tail. The filter is made by frequency sampling and keeps the
//!    step's 50% point where it was. It reaches one line, and the rest of its tail settles
//!    as a DC correction.
//! 4. **Noise**: white Gaussian on each video channel, one generator per line and channel.
//!
//! Time-base errors (`AnalogField::timing_offsets`) are carried through.
//!
//! Composite, S-Video and RF inputs are refused: they need a decoder first (`convert.a2a`).

use mrvs_core::CoreError;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SyncType};
use mrvs_core::standards::{Levels, LineStandard};
use mrvs_dsp::fft::impulse_response;
use mrvs_dsp::fir::{Fir, FirScratch};
use mrvs_dsp::resample::Interpolator;
use rayon::prelude::*;

use crate::analog_out::{Lowpass, Shape, default_bandwidths};
use crate::colour::Matrix;
use crate::raster::Raster;

/// The levels of a YPbPr signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ComponentLevels {
    /// SMPTE/EBU N10: 700 mV Y, 300 mV sync, Pb/Pr ±350 mV, no setup. The only levels on 625
    /// lines and HD.
    #[default]
    N10,
    /// Sony Betacam, US (525 lines): NTSC's Y with 7.5 IRE setup, Pb/Pr ±466.7 mV.
    BetacamUs,
    /// Sony Betacam, Japan (525 lines): no setup, Pb/Pr ±504.5 mV.
    BetacamJapan,
    /// Panasonic MII, US (525 lines): 700 mV Y with 7.5% setup, Pb/Pr ±323.75 mV.
    MiiUs,
}

impl ComponentLevels {
    pub const fn levels(self) -> Levels {
        match self {
            ComponentLevels::N10 => Levels::component(),
            ComponentLevels::BetacamUs => Levels::betacam(true),
            ComponentLevels::BetacamJapan => Levels::betacam(false),
            ComponentLevels::MiiUs => Levels::mii(),
        }
    }
}

/// The coax a component signal runs through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CableKind {
    /// RG-6 (low-loss, foam dielectric): about 0.65 dB per 100 m at 1 MHz.
    Rg6,
    /// RG-59, the usual studio video coax: about 0.95 dB per 100 m at 1 MHz.
    #[default]
    Rg59,
    /// A thin consumer RCA lead: about 2 dB per 100 m at 1 MHz, twice RG-59's.
    ThinLead,
}

impl CableKind {
    /// Skin-effect loss in dB per 100 m at 1 MHz (it grows as √f). From datasheet attenuation
    /// at 5–100 MHz scaled by √f.
    pub const fn db_per_100m_at_1mhz(self) -> f64 {
        match self {
            CableKind::Rg6 => 0.65,
            CableKind::Rg59 => 0.95,
            CableKind::ThinLead => 2.0,
        }
    }
}

/// A length of coax.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cable {
    pub kind: CableKind,
    pub length_m: f64,
}

impl Cable {
    /// The loss at `f_mhz`, in dB.
    pub fn loss_db(&self, f_mhz: f64) -> f64 {
        self.kind.db_per_100m_at_1mhz() * self.length_m / 100.0 * libm::sqrt(f_mhz.abs())
    }

    /// The time the step response takes to reach 50%, in µs (the delay [`ComponentLink`]
    /// removes).
    pub fn half_step_us(&self) -> f64 {
        let k = self.k();
        // erfc(k / 2√t) = ½ at k / 2√t = erfc⁻¹(½).
        k * k / (4.0 * ERFC_INV_HALF * ERFC_INV_HALF)
    }

    /// The step response at `t_us` after the input step: erfc(k / 2√t), with the 50% point at
    /// [`Cable::half_step_us`].
    pub fn step(&self, t_us: f64) -> f64 {
        if t_us <= 0.0 {
            0.0
        } else {
            libm::erfc(self.k() / (2.0 * libm::sqrt(t_us)))
        }
    }

    /// The loss per √MHz in nepers, a, with |H(f)| = exp(−a√f).
    fn a(&self) -> f64 {
        self.loss_db(1.0) * core::f64::consts::LN_10 / 20.0
    }

    /// k of H(s) = exp(−k√s), in √µs: exp(−k√(j2πf)) = exp(−k√(πf)·(1 + j)), so k = a/√π.
    fn k(&self) -> f64 {
        self.a() / libm::sqrt(core::f64::consts::PI)
    }

    /// The filter at `fs_mhz`, with its 50% point (for a step between two samples) moved to
    /// halfway between them, where the input's is. It reaches one line (`line_us`) at most;
    /// the tail beyond it is folded into its second half so DC passes unchanged.
    fn fir(&self, fs_mhz: f64, line_us: f64) -> Fir {
        // Start from the continuous response's 50% point, then correct for what sampling and
        // the band limit move it by.
        let first = self.kernel(fs_mhz, line_us, self.half_step_us());
        let shift = half_step_lag(&first) + 0.5;
        Fir::from_taps_f64(&self.kernel(fs_mhz, line_us, self.half_step_us() + shift / fs_mhz))
    }

    /// The taps, centred on t = 0, of the response advanced by `advance_us`.
    fn kernel(&self, fs_mhz: f64, line_us: f64, advance_us: f64) -> Vec<f64> {
        let a = self.a();
        // How far the tail reaches: until it holds < 1e-4 of the step, at most one line.
        // 1 − F(t) = erf(k/2√t) ≈ k/√(πt).
        let k = self.k();
        let reach_us = (k * k / (core::f64::consts::PI * 1e-8)).clamp(1.0, line_us);
        // The band-limited kernel rings either side of its sharp front; a taper from 0.3 to 0.5
        // fs (above any bandwidth the link allows) keeps that short.
        let pre = 48;
        let post = (libm::ceil(reach_us * fs_mhz) as usize).max(pre);
        let n = (8 * (pre + post)).next_power_of_two().max(1024);
        let df = fs_mhz / n as f64;
        let h = impulse_response(n, |bin| {
            let f = bin as f64 * df;
            let x = f / fs_mhz;
            let taper = if x <= 0.3 {
                1.0
            } else {
                let c = libm::cos(core::f64::consts::FRAC_PI_2 * (x - 0.3) / 0.2);
                c * c
            };
            let r = a * libm::sqrt(f);
            let mag = libm::exp(-r) * taper;
            let phase = -r + core::f64::consts::TAU * f * advance_us;
            let (s, c) = libm::sincos(phase);
            (mag * c, mag * s)
        });
        // Taps from −pre to +post (zero-padded before, to keep t = 0 in the middle).
        let mut taps: Vec<f64> = (0..=post).map(|i| h[i]).collect();
        let before: Vec<f64> = (1..=pre).map(|i| h[n - i]).collect();
        // Fold the tail past the end into the second half of what's kept.
        let missing = 1.0 - taps.iter().sum::<f64>() - before.iter().sum::<f64>();
        let half = post / 2;
        let late: f64 = taps[half..].iter().sum();
        if late.abs() > 1e-12 {
            let scale = 1.0 + missing / late;
            for t in &mut taps[half..] {
                *t *= scale;
            }
        } else {
            taps[0] += missing;
        }
        let mut kernel = vec![0.0; post - pre];
        kernel.extend(before.iter().rev());
        kernel.extend(taps);
        kernel
    }
}

/// Where a centred kernel's response to a unit step at sample 0 first reaches ½, in samples
/// from that step (interpolated).
fn half_step_lag(kernel: &[f64]) -> f64 {
    let centre = (kernel.len() - 1) / 2;
    let mut acc = 0.0;
    for (j, h) in kernel.iter().enumerate() {
        let next = acc + h;
        if acc < 0.5 && next >= 0.5 {
            return (j as f64 - 1.0 + (0.5 - acc) / h) - centre as f64;
        }
        acc = next;
    }
    0.0
}

/// erfc⁻¹(½) = erf⁻¹(½).
const ERFC_INV_HALF: f64 = 0.476_936_276_204_469_9;

/// One channel's errors. [`ChannelErrors::default`] changes nothing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChannelErrors {
    /// −3 dB bandwidth, MHz; `None` leaves it as it comes.
    pub bandwidth_mhz: Option<f64>,
    /// Delay, ns (positive: later). The difference between channels is their skew.
    pub delay_ns: f64,
    /// Gain of the whole channel (1 = nominal).
    pub gain: f64,
}

impl Default for ChannelErrors {
    fn default() -> Self {
        ChannelErrors {
            bandwidth_mhz: None,
            delay_ns: 0.0,
            gain: 1.0,
        }
    }
}

impl ChannelErrors {
    pub fn is_neutral(&self) -> bool {
        *self == ChannelErrors::default()
    }
}

/// What a component link makes of its input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ComponentSpec {
    /// [`SignalForm::YPbPr`] or [`SignalForm::Rgb`].
    pub form: SignalForm,
    /// YPbPr levels; `None` keeps the input's (N10 when the input is RGB). RGB is always
    /// 700 mV (N10).
    pub levels: Option<ComponentLevels>,
    /// How sync is carried; `None` keeps the input's where the output form allows it, or
    /// embeds it. [`SyncType::Embedded`] and [`SyncType::TriLevel`] both mean sync on Y (or on
    /// R, G and B): bi-level on SD, tri-level on HD.
    pub sync: Option<SyncType>,
    /// Per channel, in the output's order (Y, Pb, Pr or R, G, B).
    pub channels: [ChannelErrors; 3],
    /// The low-pass shape of the channel bandwidths.
    pub shape: Shape,
    pub cable: Option<Cable>,
    /// Every channel's bandwidth as a share (0 … 1] of the standard's ([`default_bandwidths`]:
    /// 5.5 MHz for Y on SD, half that for Pb and Pr); `None` leaves it as it comes. Where a
    /// channel's own bandwidth is narrower, that one applies.
    pub bandwidth_share: Option<f64>,
    /// Unweighted SNR of each video channel against black-to-white, over 5.75 MHz (SD) or
    /// 30 MHz (HD); `None` for no noise.
    pub snr_db: Option<f64>,
}

impl ComponentSpec {
    /// A link to `form` that changes nothing else.
    pub fn new(form: SignalForm) -> ComponentSpec {
        ComponentSpec {
            form,
            levels: None,
            sync: None,
            channels: [ChannelErrors::default(); 3],
            shape: Shape::Gaussian,
            cable: None,
            bandwidth_share: None,
            snr_db: None,
        }
    }
}

/// Converts component signals and applies a component link's errors.
#[derive(Debug, Clone)]
pub struct ComponentLink {
    input: AnalogFormat,
    output: AnalogFormat,
    in_raster: Raster,
    raster: Raster,
    convert: bool,
    /// Per video channel: the gain and the delay/low-pass filter, if any.
    channels: [(f32, Filter); 3],
    cable: Option<Fir>,
    noise_sigma: f32,
    interpolator: Interpolator,
}

#[derive(Debug, Clone)]
enum Filter {
    None,
    Delay(f64),
    Fir(Fir),
}

impl ComponentLink {
    pub fn new(input: AnalogFormat, spec: &ComponentSpec) -> Result<ComponentLink, CoreError> {
        input.validate()?;
        let refuse = |msg: String| Err(CoreError::Incompatible(msg));
        let invalid = |msg: String| Err(CoreError::InvalidFormat(msg));
        if input.form.is_encoded() {
            return refuse(format!(
                "{:?} carries encoded colour; decode it to component first (convert.a2a)",
                input.form
            ));
        }
        if spec.form.is_encoded() {
            return refuse(format!(
                "a component link makes YPbPr or RGB, not {:?}; use the encoder for composite \
                 and S-Video",
                spec.form
            ));
        }
        let standard = input.line_standard;
        let hd = standard.is_hd();
        let levels = match (spec.form, spec.levels) {
            (SignalForm::Rgb, None | Some(ComponentLevels::N10)) => Levels::component(),
            (SignalForm::Rgb, Some(l)) => {
                return refuse(format!("{l:?} levels are YPbPr only; RGB is 700 mV"));
            }
            (_, None) if input.form == SignalForm::YPbPr => input.levels,
            (_, None) => Levels::component(),
            (_, Some(l)) => {
                if l != ComponentLevels::N10
                    && !matches!(standard, LineStandard::Sd525 | LineStandard::P240 { .. })
                {
                    return refuse(format!(
                        "{l:?} levels are 525-line only; on 625 lines and HD, Betacam and MII \
                         used N10"
                    ));
                }
                l.levels()
            }
        };
        let embedded = if hd {
            SyncType::TriLevel
        } else {
            SyncType::Embedded
        };
        let sync = match spec.sync {
            Some(SyncType::Embedded | SyncType::TriLevel) => embedded,
            Some(SyncType::SyncOnGreen) if spec.form != SignalForm::Rgb => {
                return refuse("sync on green needs RGB".into());
            }
            Some(s) => s,
            None => match input.sync {
                SyncType::SyncOnGreen if spec.form != SignalForm::Rgb => embedded,
                s => s,
            },
        };
        let output = AnalogFormat {
            form: spec.form,
            sync,
            levels,
            ..input
        };
        output.validate()?;
        let raster = Raster::new(output)?;
        let fs = raster.fs_mhz();
        if let Some(s) = spec.bandwidth_share
            && !(s > 0.0 && s <= 1.0)
        {
            return invalid(format!("bandwidth share {s} must be above 0 and at most 1"));
        }
        let nominal = default_bandwidths(standard, spec.form);
        let mut channels = [
            (1.0, Filter::None),
            (1.0, Filter::None),
            (1.0, Filter::None),
        ];
        for (k, (e, slot)) in spec.channels.iter().zip(&mut channels).enumerate() {
            let name = spec.form.channel_names()[k];
            if !(e.gain.is_finite() && e.gain >= 0.0) {
                return invalid(format!("{name} gain {} must be 0 or more", e.gain));
            }
            if !(e.delay_ns.is_finite() && e.delay_ns.abs() <= 10_000.0) {
                return invalid(format!(
                    "{name} delay {} ns must be within ±10 µs",
                    e.delay_ns
                ));
            }
            let delay_us = e.delay_ns / 1000.0;
            slot.0 = e.gain as f32;
            if let Some(mhz) = e.bandwidth_mhz
                && (mhz.is_nan() || mhz <= 0.0)
            {
                return invalid(format!("{name} bandwidth {mhz} MHz must be positive"));
            }
            let shared = spec.bandwidth_share.map(|s| nominal[k] * s);
            let bandwidth = match (e.bandwidth_mhz, shared) {
                (Some(own), Some(shared)) => Some(own.min(shared)),
                (own, shared) => own.or(shared),
            };
            slot.1 = match bandwidth {
                Some(mhz) => {
                    let lp = Lowpass::new(spec.shape, mhz);
                    lp.check(fs)?;
                    Filter::Fir(lp.fir_delayed(fs, delay_us))
                }
                None if delay_us != 0.0 => Filter::Delay(delay_us * fs),
                None => Filter::None,
            };
        }
        let cable = match spec.cable {
            Some(c) if !(c.length_m.is_finite() && c.length_m >= 0.0) => {
                return invalid(format!("cable length {} m must be 0 or more", c.length_m));
            }
            Some(c) if c.length_m > 0.0 => Some(c.fir(fs, raster.line_us())),
            _ => None,
        };
        let noise_sigma = match spec.snr_db {
            Some(snr) if !snr.is_finite() => return invalid(format!("SNR {snr} dB")),
            Some(snr) => {
                let band = if hd { 30.0 } else { 5.75 };
                let nominal = levels.white_v - levels.black_v;
                (nominal / libm::pow(10.0, snr / 20.0) * libm::sqrt(fs / 2.0 / band)) as f32
            }
            None => 0.0,
        };
        let convert =
            output.form != input.form || output.levels != input.levels || output.sync != input.sync;
        Ok(ComponentLink {
            input,
            output,
            in_raster: Raster::new(input)?,
            raster,
            convert,
            channels,
            cable,
            noise_sigma,
            interpolator: Interpolator::new(),
        })
    }

    /// The format of the fields this link makes.
    pub fn format(&self) -> AnalogFormat {
        self.output
    }

    /// Whether an input field comes out unchanged (no conversion, no errors), so it can be
    /// passed on as it is.
    pub fn passes_through(&self) -> bool {
        !self.convert
            && self.cable.is_none()
            && self.noise_sigma == 0.0
            && self
                .channels
                .iter()
                .all(|(g, f)| *g == 1.0 && matches!(f, Filter::None))
    }

    /// Converts (if need be) and applies the link to one field. Noise comes from `seeder`, one
    /// generator per line and channel, so the output doesn't depend on threading.
    pub fn process(&self, field: &AnalogField, seeder: &Seeder) -> Result<AnalogField, CoreError> {
        assert_eq!(
            field.format(),
            &self.input,
            "the field is not in the format the link was made for"
        );
        let mut out = if self.convert {
            self.convert(field)?
        } else {
            field.clone()
        };
        // The link, per video channel, then the cable on every channel.
        let cable = self.cable.as_ref();
        let channels: Vec<(usize, Vec<f32>)> = (0..self.output.channel_count())
            .into_par_iter()
            .map_init(FirScratch::default, |scratch, ch| {
                let mut x = out.channel(ch).to_vec();
                let mut tmp = vec![0.0f32; x.len()];
                let mut changed = false;
                if let Some((gain, filter)) = self.channels.get(ch) {
                    match filter {
                        Filter::None => {}
                        Filter::Delay(samples) => {
                            self.interpolator.fractional_delay(&x, *samples, &mut tmp);
                            std::mem::swap(&mut x, &mut tmp);
                            changed = true;
                        }
                        Filter::Fir(fir) => {
                            fir.apply(&x, &mut tmp, scratch);
                            std::mem::swap(&mut x, &mut tmp);
                            changed = true;
                        }
                    }
                    if *gain != 1.0 {
                        for v in &mut x {
                            *v *= gain;
                        }
                        changed = true;
                    }
                }
                if let Some(fir) = cable {
                    fir.apply(&x, &mut tmp, scratch);
                    std::mem::swap(&mut x, &mut tmp);
                    changed = true;
                }
                if changed { Some((ch, x)) } else { None }
            })
            .flatten()
            .collect();
        for (ch, x) in channels {
            out.channel_mut(ch).copy_from_slice(&x);
        }
        self.add_noise(&mut out, seeder);
        Ok(out)
    }

    /// The input's active window at the output's form and levels, with fresh sync.
    fn convert(&self, field: &AnalogField) -> Result<AnalogField, CoreError> {
        let mut out = AnalogField::new(self.output, field.field_index())?;
        out.copy_playback_from(field);
        let fim = field.field_in_frame();
        let spl = field.samples_per_line() as usize;
        let (li, lo) = (self.input.levels, self.output.levels);
        let (in_span, out_span) = (li.white_v - li.black_v, lo.white_v - lo.black_v);
        let matrix = if self.input.line_standard.is_hd() {
            Matrix::BT709
        } else {
            Matrix::BT601
        };
        let rgb_in = self.input.form == SignalForm::Rgb;
        let rgb_out = self.output.form == SignalForm::Rgb;
        let rendered: Vec<Option<[Vec<f32>; 3]>> = (0..field.line_count())
            .into_par_iter()
            .map(|n| {
                let line = self.in_raster.frame_line(fim, n);
                let active = self.in_raster.active(line)?;
                let mut o = [vec![0.0f32; spl], vec![0.0; spl], vec![0.0; spl]];
                let read = |ch: usize, i: usize| f64::from(field.line(ch, n)[i]);
                for i in self.in_raster.gate_samples(&active) {
                    // Every value is already gated; so is a setup pedestal.
                    let g = self.in_raster.gate(&active, self.in_raster.time_us(i));
                    let i = i as usize;
                    let luma = |ch: usize| (read(ch, i) - g * li.black_v) / in_span;
                    let ypbpr = if rgb_in {
                        matrix.to_ypbpr([luma(0), luma(1), luma(2)])
                    } else {
                        [
                            luma(0),
                            li.volts_to_colour_difference(read(1, i)),
                            li.volts_to_colour_difference(read(2, i)),
                        ]
                    };
                    let v = if rgb_out {
                        let c = if rgb_in {
                            [luma(0), luma(1), luma(2)]
                        } else {
                            matrix.to_rgb(ypbpr)
                        };
                        c.map(|c| g * lo.black_v + out_span * c)
                    } else {
                        [
                            g * lo.black_v + out_span * ypbpr[0],
                            lo.colour_difference_to_volts(ypbpr[1]),
                            lo.colour_difference_to_volts(ypbpr[2]),
                        ]
                    };
                    for (ch, v) in v.iter().enumerate() {
                        o[ch][i] = *v as f32;
                    }
                }
                Some(o)
            })
            .collect();
        for (n, o) in rendered.into_iter().enumerate() {
            if let Some(o) = o {
                for (ch, v) in o.iter().enumerate() {
                    out.line_mut(ch, n as u32).copy_from_slice(v);
                }
            }
        }
        self.raster.write_sync(&mut out);
        Ok(out)
    }

    fn add_noise(&self, field: &mut AnalogField, seeder: &Seeder) {
        if self.noise_sigma == 0.0 {
            return;
        }
        let index = field.field_index();
        let spl = field.samples_per_line() as usize;
        let mut noise = vec![0.0f32; spl];
        for n in 0..field.line_count() {
            for ch in 0..self.output.form.channel_count() {
                let mut rng = seeder.stream(ch as u32).rng(index, n);
                mrvs_dsp::noise::white_gaussian(&mut rng, self.noise_sigma, &mut noise);
                for (o, v) in field.line_mut(ch, n).iter_mut().zip(&noise) {
                    *o += *v;
                }
            }
        }
    }
}
