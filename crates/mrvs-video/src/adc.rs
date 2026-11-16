//! The ADC: a component `[ANALOG]` signal sampled on a line-locked clock into `[DIGITAL]`
//! Y'CbCr 4:4:4 frames, as a BT.601 (or 4fsc, or HD) digitiser does.
//!
//! The input is YPbPr at standard levels with sync on Y (`convert.adc` puts the decoder or a
//! component conversion in front). Per line, optionally, the back porch is clamped to blanking;
//! per field, optionally, an AGC sets the gain from the sync depth. Each sample is read through
//! an anti-alias filter (or without one, so the picture aliases), at the line's timing offset,
//! and quantised to 8 or 10 bits.
//!
//! The sampling window is centred on the BT.601 one: 720 samples from `zero_h_to_active` at
//! 13.5 MHz (704 drops 8 at each side); 4fsc takes 768 (NTSC) or 948 (PAL) samples over the
//! same centre; a full raster is every sample of every line, from 0H.

use mrvs_core::signal::{
    AnalogField, AnalogFormat, ChromaSiting, ColorModel, Colorimetry, FieldOrder, Frame,
    FrameFormat, Range, Scan, SignalForm, Subsampling,
};
use mrvs_core::standards::{ColorSystem, LineStandard};
use mrvs_core::{CoreError, Rational};
use mrvs_dsp::resample::Interpolator;
use rayon::prelude::*;

use crate::analog_out::colorimetry_for;
use crate::colour::Matrix;
use crate::pattern::{Family, Geometry};
use crate::raster::Raster;

/// The sampling clock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Clock {
    /// 13.5 MHz (BT.601).
    Rec601,
    /// Four times the subcarrier of a colour system (14.32 MHz NTSC-M, 17.73 MHz PAL).
    FourFsc(ColorSystem),
    /// Any clock, MHz.
    Custom(f64),
}

/// How much of each line is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Width {
    /// The digital active line: 720 samples at 13.5 MHz (768 or 948 at 4fsc).
    #[default]
    Active,
    /// The middle 704 of the 720 (BT.601's nominal 4:3 or 16:9 picture; 13.5 MHz only).
    Nominal704,
    /// Every sample of the line, blanking and sync included.
    FullRaster,
}

/// Picture rows kept on 525 lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rows525 {
    /// 480 (lines 23–262 and 285–524, as DV and DVD store them).
    #[default]
    R480,
    /// All 486 active rows (lines 21–263 and 283–525, half lines included).
    R486,
}

/// What an [`Adc`] does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdcSpec {
    /// The SD clock (HD always samples at its own clock).
    pub clock: Clock,
    pub width: Width,
    pub rows_525: Rows525,
    /// The anti-alias filter's strength (0–1; 1 cuts at the ADC's Nyquist frequency, lower lets
    /// more through), or `None` for no filter.
    pub anti_alias: Option<f64>,
    /// Quantisation: 8 or 10 bits.
    pub bits: u8,
    /// Clamp each line's back porch to blanking.
    pub clamp: bool,
    /// Set each field's gain from its sync depth.
    pub agc: bool,
}

impl Default for AdcSpec {
    fn default() -> Self {
        AdcSpec {
            clock: Clock::Rec601,
            width: Width::Active,
            rows_525: Rows525::R480,
            anti_alias: Some(1.0),
            bits: 10,
            clamp: true,
            agc: false,
        }
    }
}

const MHZ_13_5: Rational = Rational::integer(13_500_000);

/// The BT.601 pixel aspect ratio of a 4:3 picture at 13.5 MHz (240p/288p rows are twice as
/// tall: half of it).
fn par_601(standard: LineStandard) -> Rational {
    match standard {
        LineStandard::Sd525 => Rational::new(10, 11),
        LineStandard::Sd625 => Rational::new(12, 11),
        LineStandard::P240 { .. } => Rational::new(5, 11),
        LineStandard::P288 { .. } => Rational::new(6, 11),
        _ => Rational::ONE,
    }
}

/// The clock, in Hz, an ADC of `spec` samples `standard` at.
fn clock_hz(standard: LineStandard, clock: Clock) -> Rational {
    if standard.is_hd() {
        return standard.native_clock().hz();
    }
    match clock {
        Clock::Rec601 => MHZ_13_5,
        Clock::FourFsc(system) => system
            .fsc()
            .expect("4fsc needs a subcarrier (convert.adc maps B/W to NTSC-M's or PAL's)")
            .mul(Rational::integer(4)),
        Clock::Custom(mhz) => Rational::integer(libm::round(mhz * 1e6) as i64),
    }
}

/// The ADC sample clock of a frame an [`Adc`] made, MHz, recovered from its pixel aspect ratio
/// (SD) or frame rate (HD): for measuring its pictures in µs.
pub fn clock_mhz(format: &FrameFormat) -> f64 {
    let ntsc_rate = format.frame_rate.den() == 1001;
    match format.colorimetry {
        Colorimetry::Bt709 => {
            let fast = format.scan == Scan::Progressive
                && format.height >= 1080
                && format.frame_rate.to_f64() > 49.0;
            let base = if fast { 148.5 } else { 74.25 };
            if ntsc_rate { base / 1.001 } else { base }
        }
        c => {
            let tall = format.height <= 312;
            let reference = match (c, tall) {
                (Colorimetry::Bt601_525, false) => Rational::new(10, 11),
                (Colorimetry::Bt601_525, true) => Rational::new(5, 11),
                (_, false) => Rational::new(12, 11),
                (_, true) => Rational::new(6, 11),
            };
            13.5 * reference.div(format.par).to_f64()
        }
    }
}

/// The geometry of a frame an [`Adc`] made (its width in µs, at [`clock_mhz`]), for finding the
/// parts of a test pattern in it.
pub fn geometry(format: &FrameFormat) -> Geometry {
    Geometry {
        family: match format.colorimetry {
            Colorimetry::Bt601_525 => Family::Sd525,
            Colorimetry::Bt601_625 => Family::Sd625,
            Colorimetry::Bt709 => Family::Hd,
        },
        width_us: f64::from(format.width) / clock_mhz(format),
        rows: format.height,
        matrix: Matrix::of(format.colorimetry),
        composite: false,
    }
}

/// Where the sampled part of a line sits.
#[derive(Debug, Clone, Copy)]
struct Window {
    /// Time of sample 0, µs from 0H.
    start_us: f64,
    samples: u32,
}

fn window(standard: LineStandard, fs_hz: Rational, spec: &AdcSpec) -> Result<Window, CoreError> {
    let fs = fs_hz.to_f64() / 1e6;
    let d = standard.digital_timing();
    let native = standard.native_clock().hz().to_f64() / 1e6;
    let line_us = f64::from(d.total) / native;
    if spec.width == Width::FullRaster {
        return Ok(Window {
            start_us: 0.0,
            samples: libm::round(line_us * fs) as u32,
        });
    }
    let centre = (f64::from(d.zero_h_to_active) + f64::from(d.active) / 2.0) / native;
    let samples = if standard.is_hd() {
        if spec.width == Width::Nominal704 {
            return Err(CoreError::Incompatible(
                "the 704-sample width is SD's; HD keeps all its samples".into(),
            ));
        }
        d.active
    } else {
        match (spec.width, spec.clock) {
            (Width::Nominal704, Clock::Rec601) => 704,
            (Width::Nominal704, _) => {
                return Err(CoreError::Incompatible(
                    "the 704-sample width is at 13.5 MHz".into(),
                ));
            }
            (_, Clock::Rec601) => 720,
            (_, Clock::FourFsc(ColorSystem::NtscM | ColorSystem::NtscJ)) => 768,
            (_, Clock::FourFsc(ColorSystem::Pal)) => 948,
            (_, _) => libm::round(720.0 * fs / 13.5) as u32,
        }
    };
    Ok(Window {
        start_us: centre - f64::from(samples) / (2.0 * fs),
        samples,
    })
}

/// Where a field's lines go in the frame.
#[derive(Debug, Clone, Copy)]
enum Rows {
    /// The picture rows `from .. from + count` of [`Raster::active`].
    Active { from: u32, count: u32 },
    /// Every line: line `n` of field `f` is row `2n + parity[f]` (interlaced) or `n`.
    Full { parity: [u32; 2] },
}

/// The ADC. Feed it fields with [`Adc::push`]; it returns each frame when both its fields have
/// arrived (or one, progressive).
#[derive(Debug)]
pub struct Adc {
    raster: Raster,
    spec: AdcSpec,
    format: FrameFormat,
    window: Window,
    /// ADC samples per µs.
    fs_mhz: f64,
    /// The anti-alias bandwidth, as a fraction of the input's Nyquist frequency.
    bandwidth: f64,
    rows: Rows,
    interp: Interpolator,
    /// The frame being filled: the index of its first field, the frame, which fields are in.
    pending: Option<(i64, Frame, [bool; 2])>,
}

impl Adc {
    pub fn new(input: AnalogFormat, spec: &AdcSpec) -> Result<Adc, CoreError> {
        let embedded = AnalogFormat::component(input.line_standard, SignalForm::YPbPr, 1).sync;
        if input.form != SignalForm::YPbPr || input.sync != embedded {
            return Err(CoreError::Incompatible(
                "the ADC samples YPbPr with sync on Y (convert.adc converts other forms first)"
                    .into(),
            ));
        }
        if !matches!(spec.bits, 8 | 10) {
            return Err(CoreError::Incompatible(format!(
                "the ADC quantises to 8 or 10 bits, not {}",
                spec.bits
            )));
        }
        if let Clock::Custom(mhz) = spec.clock {
            if !(4.0..=100.0).contains(&mhz) {
                return Err(CoreError::Incompatible(format!(
                    "an ADC clock of {mhz} MHz is outside 4–100 MHz"
                )));
            }
        }
        let raster = Raster::new(input)?;
        let standard = input.line_standard;
        let fs_hz = clock_hz(standard, spec.clock);
        let fs_mhz = fs_hz.to_f64() / 1e6;
        let window = window(standard, fs_hz, spec)?;
        let interlaced = standard.is_interlaced();
        let (rows, height) = if spec.width == Width::FullRaster {
            let [a, b] = standard.lines_per_field();
            if interlaced {
                // The fields' rows keep the parity they have in the picture.
                let first_odd = first_field_odd(standard);
                let parity = if first_odd { [1, 0] } else { [0, 1] };
                let height = (2 * (a - 1) + parity[0] + 1).max(2 * (b - 1) + parity[1] + 1);
                (Rows::Full { parity }, height.next_multiple_of(2))
            } else {
                (Rows::Full { parity: [0, 0] }, a)
            }
        } else {
            let all = standard.active_lines();
            let (from, count) = match (standard, spec.rows_525) {
                (LineStandard::Sd525, Rows525::R480) => (4, 480),
                _ => (0, all),
            };
            (Rows::Active { from, count }, count)
        };
        let scan = if !interlaced {
            Scan::Progressive
        } else if first_field_odd(standard) {
            Scan::Interlaced(FieldOrder::Bff)
        } else {
            Scan::Interlaced(FieldOrder::Tff)
        };
        let par = if standard.is_hd() {
            Rational::ONE
        } else {
            par_601(standard).mul(MHZ_13_5.div(fs_hz))
        };
        let format = FrameFormat {
            width: window.samples,
            height,
            color_model: ColorModel::YCbCr,
            subsampling: Subsampling::S444,
            siting: ChromaSiting::Left,
            bit_depth: spec.bits,
            range: Range::Limited,
            colorimetry: colorimetry_for(standard),
            scan,
            frame_rate: standard.frame_rate(),
            par,
        };
        format.validate()?;
        let ratio = fs_mhz / raster.fs_mhz();
        let bandwidth = match spec.anti_alias {
            Some(s) => (ratio * (2.0 - s.clamp(0.0, 1.0))).min(1.0),
            None => 1.0,
        };
        Ok(Adc {
            raster,
            spec: *spec,
            format,
            window,
            fs_mhz,
            bandwidth,
            rows,
            interp: Interpolator::new(),
            pending: None,
        })
    }

    /// The frames it makes.
    pub fn format(&self) -> FrameFormat {
        self.format
    }

    /// Samples `field`; returns a frame when one is complete (or when this field starts the
    /// next and the last is missing a field, which stays black).
    pub fn push(&mut self, field: &AnalogField) -> Result<Option<Frame>, CoreError> {
        if field.format() != self.raster.format() {
            return Err(CoreError::Incompatible("the field's format changed".into()));
        }
        let fim = field.field_in_frame().min(1);
        let key = field.field_index() as i64 - fim as i64;
        // A frame still waiting for its other field when the next starts goes out as it is.
        let mut done = None;
        if self.pending.as_ref().is_some_and(|(k, _, _)| *k != key) {
            done = self.finish();
        }
        let (_, mut frame, mut seen) = match self.pending.take() {
            Some(p) => p,
            None => (key, Frame::new(self.format)?, [false; 2]),
        };
        self.sample(field, &mut frame);
        seen[fim] = true;
        if !self.interlaced() || seen == [true, true] {
            // A field only completes a frame it started or shares, so nothing was left behind.
            debug_assert!(done.is_none());
            self.quantise(&mut frame);
            return Ok(Some(frame));
        }
        self.pending = Some((key, frame, seen));
        Ok(done)
    }

    /// The last frame, if one of its fields is still held (the other stays black).
    pub fn finish(&mut self) -> Option<Frame> {
        let (_, mut frame, _) = self.pending.take()?;
        self.quantise(&mut frame);
        Some(frame)
    }

    fn interlaced(&self) -> bool {
        matches!(self.format.scan, Scan::Interlaced(_))
    }

    fn quantise(&self, frame: &mut Frame) {
        let (bits, range) = (self.format.bit_depth, self.format.range);
        for (i, plane) in frame.planes_mut().iter_mut().enumerate() {
            let kind = self.format.plane_kind(i);
            let codes = plane.export_u16(kind, bits, range);
            plane.import_u16(&codes, kind, bits, range);
        }
    }

    /// The frame row of line `n` of field `fim`, if kept.
    fn row(&self, fim: usize, n: u32) -> Option<u32> {
        match self.rows {
            Rows::Full { parity } => Some(if self.interlaced() {
                2 * n + parity[fim]
            } else {
                n
            }),
            Rows::Active { from, count } => {
                let line = self.raster.frame_line(fim, n);
                let row = self.raster.active(line)?.row;
                (from..from + count).contains(&row).then(|| row - from)
            }
        }
    }

    /// The mean of `ch` on line `n` between `a` and `b` µs from 0H.
    fn mean(&self, field: &AnalogField, ch: usize, n: u32, (a, b): (f64, f64)) -> f64 {
        let fs = self.raster.fs_mhz();
        let line = field.line(ch, n);
        let i0 = (libm::ceil(a * fs) as usize).min(line.len());
        let i1 = (libm::floor(b * fs) as usize).clamp(i0, line.len());
        if i1 == i0 {
            return 0.0;
        }
        line[i0..i1].iter().map(|&v| f64::from(v)).sum::<f64>() / (i1 - i0) as f64
    }

    /// The back porch (between the sync, and the burst on SD, and the picture), µs from 0H.
    fn back_porch(&self) -> (f64, f64) {
        let t = self.raster.timing();
        let end = self.raster.active_start_us();
        (end - 0.5 * t.back_porch_us, end - 0.15 * t.back_porch_us)
    }

    /// The flat part of the sync pulse after 0H (the sync tip on SD, the positive half of the
    /// tri-level pulse on HD), µs from 0H.
    fn sync_tip(&self) -> (f64, f64) {
        let s = self.raster.timing().sync_us;
        (0.25 * s, 0.75 * s)
    }

    fn sample(&self, field: &AnalogField, frame: &mut Frame) {
        let fim = field.field_in_frame().min(1);
        let levels = field.format().levels;
        let lines: Vec<(u32, u32)> = (0..field.line_count())
            .filter_map(|n| self.row(fim, n).map(|r| (n, r)))
            .collect();
        let is_picture: Vec<bool> = (0..field.line_count())
            .map(|n| self.raster.active(self.raster.frame_line(fim, n)).is_some())
            .collect();
        let picture: Vec<u32> = (0..field.line_count())
            .filter(|&n| is_picture[n as usize])
            .collect();
        // Clamp: each picture line's back porch; other lines take the field's mean.
        let porch = self.back_porch();
        let mut clamp = vec![[0.0f64; 3]; field.line_count() as usize];
        if self.spec.clamp && !picture.is_empty() {
            let mut sum = [0.0; 3];
            for &n in &picture {
                for (ch, s) in sum.iter_mut().enumerate() {
                    let m = self.mean(field, ch, n, porch);
                    clamp[n as usize][ch] = m;
                    *s += m;
                }
            }
            let mean = sum.map(|s| s / picture.len() as f64);
            for (c, _) in clamp.iter_mut().zip(&is_picture).filter(|(_, p)| !**p) {
                *c = mean;
            }
        }
        // AGC: the mean sync depth over the picture lines against the nominal.
        let gain = if self.spec.agc && !picture.is_empty() {
            let tip = self.sync_tip();
            let hd = self.raster.format().line_standard.is_hd();
            let depth: f64 = picture
                .iter()
                .map(|&n| {
                    let (t, p) = (self.mean(field, 0, n, tip), self.mean(field, 0, n, porch));
                    if hd { t - p } else { p - t }
                })
                .sum::<f64>()
                / picture.len() as f64;
            let nominal = (levels.blanking_v - levels.sync_tip_v).abs();
            if depth > 0.1 * nominal {
                nominal / depth
            } else {
                1.0
            }
        } else {
            1.0
        };
        let fs_in = self.raster.fs_mhz();
        let (w, start, fs) = (
            self.window.samples as usize,
            self.window.start_us,
            self.fs_mhz,
        );
        let span = levels.white_v - levels.black_v;
        let offsets = field.timing_offsets();
        let bandwidth = self.bandwidth;
        let interp = &self.interp;
        let values: Vec<(u32, [Vec<f32>; 3])> = lines
            .par_iter()
            .map(|&(n, row)| {
                let delta = f64::from(offsets[n as usize]);
                let channel = |ch: usize| -> Vec<f32> {
                    let line = field.line(ch, n);
                    let c = clamp[n as usize][ch];
                    (0..w)
                        .map(|k| {
                            let t = (start + k as f64 / fs) * fs_in - delta;
                            let v = f64::from(interp.sample_at_bw(line, t, bandwidth));
                            let v = (v - c) * gain;
                            let value = if ch == 0 {
                                (v - levels.black_v) / span
                            } else {
                                levels.volts_to_colour_difference(v)
                            };
                            value as f32
                        })
                        .collect()
                };
                (row, [channel(0), channel(1), channel(2)])
            })
            .collect();
        for (row, planes) in values {
            for (i, v) in planes.iter().enumerate() {
                frame.plane_mut(i).row_mut(row as usize).copy_from_slice(v);
            }
        }
    }
}

/// Whether the first field of a frame (`field_in_frame` 0) is on the odd picture rows, so
/// the frame is bottom field first: 525 lines.
fn first_field_odd(standard: LineStandard) -> bool {
    matches!(standard, LineStandard::Sd525)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generate::render_field;
    use crate::pattern::Pattern;

    fn ypbpr(standard: LineStandard) -> AnalogFormat {
        AnalogFormat::component(standard, SignalForm::YPbPr, 4)
    }

    #[test]
    fn formats() {
        let fmt = |standard, spec: AdcSpec| Adc::new(ypbpr(standard), &spec).unwrap().format();
        let d = AdcSpec::default();
        let f = fmt(LineStandard::Sd525, d);
        assert_eq!((f.width, f.height), (720, 480));
        assert_eq!(f.scan, Scan::Interlaced(FieldOrder::Bff));
        assert_eq!(f.par, Rational::new(10, 11));
        assert_eq!(f.bit_depth, 10);
        let f = fmt(
            LineStandard::Sd525,
            AdcSpec {
                rows_525: Rows525::R486,
                width: Width::Nominal704,
                ..d
            },
        );
        assert_eq!((f.width, f.height), (704, 486));
        let f = fmt(LineStandard::Sd625, d);
        assert_eq!((f.width, f.height), (720, 576));
        assert_eq!(f.scan, Scan::Interlaced(FieldOrder::Tff));
        assert_eq!(f.par, Rational::new(12, 11));
        let ntsc = fmt(
            LineStandard::Sd525,
            AdcSpec {
                clock: Clock::FourFsc(ColorSystem::NtscM),
                ..d
            },
        );
        assert_eq!((ntsc.width, ntsc.par), (768, Rational::new(6, 7)));
        let pal = fmt(
            LineStandard::Sd625,
            AdcSpec {
                clock: Clock::FourFsc(ColorSystem::Pal),
                ..d
            },
        );
        assert_eq!(pal.width, 948);
        assert!((clock_mhz(&pal) - 17.734_475).abs() < 1e-6);
        assert!((clock_mhz(&ntsc) - 14.318_181_8).abs() < 1e-6);
        let full = AdcSpec {
            width: Width::FullRaster,
            ..d
        };
        let f = fmt(LineStandard::Sd525, full);
        assert_eq!((f.width, f.height), (858, 526));
        let f = fmt(LineStandard::Sd625, full);
        assert_eq!((f.width, f.height), (864, 626));
        let hd = LineStandard::Hd1080 {
            rate: mrvs_core::standards::HdRate::R25,
            scan: mrvs_core::standards::HdScan::Interlaced,
        };
        let f = fmt(hd, d);
        assert_eq!((f.width, f.height, f.par), (1920, 1080, Rational::ONE));
        assert_eq!(f.scan, Scan::Interlaced(FieldOrder::Tff));
        assert!((clock_mhz(&f) - 74.25).abs() < 1e-9);
        assert!(Adc::new(ypbpr(hd), &AdcSpec { bits: 12, ..d }).is_err());
        let composite = AnalogFormat::composite(ColorSystem::Pal, 4);
        assert!(Adc::new(composite, &d).is_err());
    }

    /// Bars at standard levels come out at their codes: 75% white is Y′ 0.75.
    #[test]
    fn samples_the_bars() {
        let mut adc = Adc::new(ypbpr(LineStandard::Sd625), &AdcSpec::default()).unwrap();
        let fmt = ypbpr(LineStandard::Sd625);
        let a = render_field(&Pattern::EbuBars, &fmt, 0).unwrap();
        let b = render_field(&Pattern::EbuBars, &fmt, 1).unwrap();
        assert!(adc.push(&a).unwrap().is_none());
        let frame = adc.push(&b).unwrap().unwrap();
        assert!(adc.finish().is_none());
        // EBU 100/0/75/0: the first bar is 100% white.
        let y = frame.plane(0).row(300)[45];
        assert!((y - 1.0).abs() < 2.0 / 876.0, "{y}");
        let cb = frame.plane(1).row(300)[45];
        assert!(cb.abs() < 2.0 / 896.0, "{cb}");
    }

    /// A DC shift and a gain error on every channel: the clamp takes out the shift, the AGC the
    /// gain.
    #[test]
    fn clamp_and_agc() {
        let fmt = ypbpr(LineStandard::Sd625);
        let fields: Vec<AnalogField> = (0..2)
            .map(|i| {
                let mut f = render_field(&Pattern::EbuBars, &fmt, i).unwrap();
                for ch in 0..3 {
                    for v in f.channel_mut(ch) {
                        *v = *v * 0.8 + 0.05;
                    }
                }
                f
            })
            .collect();
        let white = |spec: AdcSpec| {
            let mut adc = Adc::new(fmt, &spec).unwrap();
            adc.push(&fields[0]).unwrap();
            let frame = adc.push(&fields[1]).unwrap().unwrap();
            frame.plane(0).row(300)[45]
        };
        let d = AdcSpec::default();
        let unclamped = white(AdcSpec { clamp: false, ..d });
        let clamped = white(d);
        let agc = white(AdcSpec { agc: true, ..d });
        // 0.8 + a 50 mV lift (0.05 / 0.7 of white), then 0.8 alone, then 1.
        assert!((unclamped - (0.8 + 0.05 / 0.7)).abs() < 0.01, "{unclamped}");
        assert!((clamped - 0.8).abs() < 0.01, "{clamped}");
        assert!((agc - 1.0).abs() < 0.01, "{agc}");
    }

    /// A lone field (the last of a stream, or of a frame whose other field never came) still
    /// makes a frame, with black where the other field would be.
    #[test]
    fn lone_fields() {
        let fmt = ypbpr(LineStandard::Sd625);
        let mut adc = Adc::new(fmt, &AdcSpec::default()).unwrap();
        let f0 = render_field(&Pattern::EbuBars, &fmt, 0).unwrap();
        let f2 = render_field(&Pattern::EbuBars, &fmt, 2).unwrap();
        assert!(adc.push(&f0).unwrap().is_none());
        let first = adc.push(&f2).unwrap().unwrap();
        // Row 300 is from the first field, row 301 from the missing second.
        assert!(first.plane(0).row(300)[45] > 0.9);
        assert!(first.plane(0).row(301)[45].abs() < 1e-6);
        assert!(adc.finish().is_some());
        assert!(adc.finish().is_none());
    }

    /// A 10 MHz tone, above the 6.75 MHz Nyquist frequency of 13.5 MHz: the filter takes it
    /// out; without it, it folds back to 3.5 MHz at full amplitude.
    #[test]
    fn anti_alias() {
        let fmt = ypbpr(LineStandard::Sd625);
        let raster = Raster::new(fmt).unwrap();
        let fields: Vec<AnalogField> = (0..2)
            .map(|i| {
                let mut f = render_field(&Pattern::EbuBars, &fmt, i).unwrap();
                let (a, b) = (raster.active_start_us() + 0.5, 62.0);
                for n in 0..f.line_count() {
                    for (k, v) in f.line_mut(0, n).iter_mut().enumerate() {
                        let t = raster.time_us(k as u32);
                        if (a..b).contains(&t) {
                            let phase = 2.0 * core::f64::consts::PI * 10.0 * t;
                            *v = (0.35 + 0.1 * libm::sin(phase)) as f32;
                        }
                    }
                }
                f
            })
            .collect();
        let ripple = |anti_alias| {
            let spec = AdcSpec {
                anti_alias,
                ..AdcSpec::default()
            };
            let mut adc = Adc::new(fmt, &spec).unwrap();
            adc.push(&fields[0]).unwrap();
            let frame = adc.push(&fields[1]).unwrap().unwrap();
            let row = &frame.plane(0).row(300)[100..600];
            let mean = row.iter().sum::<f32>() / row.len() as f32;
            libm::sqrt(row.iter().map(|v| f64::from(v - mean).powi(2)).sum::<f64>() / 500.0)
        };
        let (on, off) = (ripple(Some(1.0)), ripple(None));
        // The tone is 0.1 / 0.7 of white: 0.101 r.m.s.
        assert!(on < 0.005, "filtered: {on}");
        assert!((off - 0.101).abs() < 0.01, "unfiltered: {off}");
        // Half strength lets part of it through.
        let half = ripple(Some(0.5));
        assert!(half > on && half < off, "{on} {half} {off}");
    }
}
