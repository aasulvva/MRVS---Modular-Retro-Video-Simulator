//! [`AnalogRenderer`]: `[DIGITAL-VIDEO]` frames to complete component `[ANALOG-VIDEO]` fields.
//!
//! Frames are first converted (by [`Converter`]) to a **picture raster** whose rows are the
//! analog raster's active rows:
//! - **pure analog:** the picture is sampled on the analog grid itself, `active × m` samples
//!   wide (720 × m for SD, 1920 or 1280 × m for HD) starting at the BT.601 / SMPTE 274M/296M
//!   active-video start, so column `x` is line sample `zero_h_to_active·m + x`. The row is then
//!   low-passed per channel;
//! - **DAC:** the picture is `width` pixels at a dot clock, centred on the nominal picture (plus
//!   an offset), and `height` rows centred in the active rows. Each pixel is held for one dot
//!   period and the held staircase is filtered exactly: the output at time t is
//!   Σₖ Δpₖ·S(t − tₖ), with S the filter's step response and Δpₖ the step at pixel edge tₖ, so
//!   no dot clock aliases against the sample rate.
//!
//! Then the blanking gate, the levels (700 mV white, ±350 mV Pb/Pr), and sync.

use std::collections::VecDeque;

use mrvs_core::signal::{
    AnalogField, AnalogFormat, ChromaSiting, ColorModel, Colorimetry, FieldOrder, Frame,
    FrameFormat, Scan, SignalForm, Subsampling,
};
use mrvs_core::standards::{HdScan, LineStandard};
use mrvs_core::{CoreError, Rational};
use mrvs_dsp::fir::{Fir, FirScratch};
use rayon::prelude::*;

use super::filter::{Lowpass, Shape};
use crate::colour::{Matrix, Monochrome};
use crate::digital::aspect::{ASPECT_4_3, ASPECT_16_9, Rect};
use crate::digital::{Converter, Fit, ParConvention, RateMode, Scaling, Spec};
use crate::raster::Raster;

/// A DAC's digital picture and its non-idealities.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dac {
    /// Pixels per line.
    pub width: u32,
    /// Picture rows, centred in the active rows; `None` uses all of them.
    pub height: Option<u32>,
    pub dot_clock_mhz: f64,
    /// Moves the picture right (positive) from the nominal picture centre, in µs.
    pub h_offset_us: f64,
    /// Quantises each channel to this many bits (0: ideal).
    pub bits: u8,
    /// Output level (reference) error, as a fraction: 0.05 makes white 5% too high.
    pub level_error: f64,
    /// Glitch impulse at a full-scale (every bit toggling) code transition, in pV·s.
    pub glitch_pvs: f64,
}

/// How the picture is put on the line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Horizontal {
    /// No pixel structure: the picture is sampled on the analog grid.
    Analog,
    Dac(Dac),
}

/// What [`AnalogRenderer`] makes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalogSpec {
    /// A component format (YPbPr or RGB).
    pub format: AnalogFormat,
    pub horizontal: Horizontal,
    /// −3 dB bandwidth per channel (Y/R, Pb/G, Pr/B), MHz.
    pub bandwidth_mhz: [f64; 3],
    pub shape: Shape,
    /// The picture's aspect ratio on SD: 4:3, or 16:9 (anamorphic). HD is always 16:9.
    pub aspect: Rational,
    /// How the source fits the picture; `None` is automatic: pad for pure analog, and for a DAC
    /// the source fills the DAC's pixels (1:1 when the sizes match).
    pub fit: Option<Fit>,
    pub pan: f64,
    /// How the source's pixel aspect ratio is read.
    pub convention: ParConvention,
    pub scaling: Scaling,
    pub rate: RateMode,
    pub anti_flicker: f64,
    /// Renders the picture in B/W (`None`: colour). The signal stays component: YPbPr with
    /// Pb = Pr = 0, or RGB with R = G = B.
    pub monochrome: Option<Monochrome>,
}

impl AnalogSpec {
    /// Pure analog at the default bandwidths, 4:3 (SD) or 16:9 (HD).
    pub fn new(format: AnalogFormat) -> AnalogSpec {
        let standard = format.line_standard;
        AnalogSpec {
            format,
            horizontal: Horizontal::Analog,
            bandwidth_mhz: default_bandwidths(standard, format.form),
            shape: Shape::Gaussian,
            aspect: if standard.is_hd() {
                ASPECT_16_9
            } else {
                ASPECT_4_3
            },
            fit: None,
            pan: 0.0,
            convention: ParConvention::Itu,
            scaling: Scaling::Bicubic,
            rate: RateMode::DropDup,
            anti_flicker: 0.5,
            monochrome: None,
        }
    }
}

/// Default bandwidths: SD 5.5 MHz luma and 2.75 MHz colour difference; HD 30 MHz and 15 MHz
/// (60 and 30 for 1080p50/60, SMPTE 274M §11.2). R, G and B all get the luma bandwidth.
pub fn default_bandwidths(standard: LineStandard, form: SignalForm) -> [f64; 3] {
    let y = match standard {
        LineStandard::Hd1080 {
            rate,
            scan: HdScan::Progressive,
        } if rate.nominal().0 >= 50 => 60.0,
        s if s.is_hd() => 30.0,
        _ => 5.5,
    };
    match form {
        SignalForm::YPbPr => [y, y / 2.0, y / 2.0],
        _ => [y; 3],
    }
}

/// The default sample-rate multiplier: ×4 for SD (54 MHz), ×2 for HD, so the default bandwidths
/// sit well below a quarter of the sample rate.
pub fn default_multiplier(standard: LineStandard) -> u32 {
    if standard.is_hd() { 2 } else { 4 }
}

/// The colorimetry the picture is matrixed to: BT.601 for SD, BT.709 for HD.
pub fn colorimetry_for(standard: LineStandard) -> Colorimetry {
    match standard {
        LineStandard::Sd525 | LineStandard::P240 { .. } => Colorimetry::Bt601_525,
        LineStandard::Sd625 | LineStandard::P288 { .. } => Colorimetry::Bt601_625,
        _ => Colorimetry::Bt709,
    }
}

/// How rows become lines.
#[derive(Debug)]
enum Line {
    Analog {
        /// Line sample of picture column 0.
        offset: usize,
        firs: [Fir; 3],
    },
    Dac {
        dac: Dac,
        /// Time of the first pixel's leading edge, µs from 0H.
        start_us: f64,
        pixel_us: f64,
        filters: [Lowpass; 3],
        /// Glitch area at a full-scale transition, in signal units × µs.
        glitch_area: f64,
    },
}

/// Converts `[DIGITAL-VIDEO]` frames to `[ANALOG-VIDEO]` fields. Push frames in order, call
/// [`AnalogRenderer::finish`] after the last, and pop fields as they become ready.
#[derive(Debug)]
pub struct AnalogRenderer {
    format: AnalogFormat,
    raster: Raster,
    converter: Converter,
    picture: FrameFormat,
    line: Line,
    /// Active row of picture row 0.
    row_offset: u32,
    fs_mhz: f64,
    monochrome: Option<Monochrome>,
    fields: VecDeque<AnalogField>,
    next_field: u64,
}

/// Turns a picture-raster frame (Y'CbCr or R'G'B', 4:4:4) into B/W in place: Y' from `mono`,
/// with Cb = Cr = 0, or R = G = B.
fn to_monochrome(frame: &mut Frame, mono: Monochrome, matrix: Matrix) {
    let rgb_frame = frame.format().color_model == ColorModel::Rgb;
    if !rgb_frame && mono == Monochrome::Luma {
        // Y' is already the luma: only the colour goes.
        for p in 1..3 {
            frame.plane_mut(p).data_mut().fill(0.0);
        }
        return;
    }
    let [a, b, c] = frame.planes_mut();
    for ((x, y), z) in a
        .data_mut()
        .iter_mut()
        .zip(b.data_mut().iter_mut())
        .zip(c.data_mut().iter_mut())
    {
        let (p, q, r) = (f64::from(*x), f64::from(*y), f64::from(*z));
        let rgb = if rgb_frame {
            [p, q, r]
        } else {
            matrix.to_rgb([p, q, r])
        };
        let l = mono.luma(rgb, matrix) as f32;
        if rgb_frame {
            (*x, *y, *z) = (l, l, l);
        } else {
            (*x, *y, *z) = (l, 0.0, 0.0);
        }
    }
}

impl AnalogRenderer {
    pub fn new(source: FrameFormat, spec: &AnalogSpec) -> Result<AnalogRenderer, CoreError> {
        let format = spec.format;
        if !matches!(format.form, SignalForm::YPbPr | SignalForm::Rgb) {
            return Err(CoreError::Incompatible(format!(
                "{:?} output comes with the composite and S-Video encoders (#11); render YPbPr \
                 or RGB",
                format.form
            )));
        }
        let raster = Raster::new(format)?;
        let standard = format.line_standard;
        let fs_mhz = format.sample_rate.hz().to_f64() / 1e6;
        let m = format.sample_rate.multiplier;
        let dt = standard.digital_timing();
        let native_mhz = standard.native_clock().hz().to_f64() / 1e6;
        let rows = standard.active_lines();
        let hd = standard.is_hd();
        let aspect = if hd { ASPECT_16_9 } else { spec.aspect };
        // The nominal picture: 704 samples at 13.5 MHz on SD, the whole active line on HD.
        let picture_us = if hd {
            f64::from(dt.active) / native_mhz
        } else {
            704.0 / 13.5
        };
        let centre_us = (f64::from(dt.zero_h_to_active) + f64::from(dt.active) / 2.0) / native_mhz;

        let mut filters = Vec::new();
        for &bw in &spec.bandwidth_mhz {
            let lp = Lowpass::new(spec.shape, bw);
            lp.check(fs_mhz)?;
            filters.push(lp);
        }
        let filters: [Lowpass; 3] = filters.try_into().expect("three channels");

        let (width, height, row_offset, par, nominal, fit, line) = match spec.horizontal {
            Horizontal::Analog => {
                let width = dt.active * m;
                let nominal = if hd {
                    Rect::full(width, rows)
                } else {
                    Rect {
                        x: f64::from((dt.active - 704) / 2 * m),
                        w: f64::from(704 * m),
                        ..Rect::full(width, rows)
                    }
                };
                let par = Rational::new(
                    aspect.num() * i64::from(rows),
                    aspect.den() * nominal.w as i64,
                );
                let line = Line::Analog {
                    offset: (dt.zero_h_to_active * m) as usize,
                    firs: filters.each_ref().map(|f| f.fir(fs_mhz)),
                };
                (
                    width,
                    rows,
                    0,
                    par,
                    nominal,
                    spec.fit.unwrap_or(Fit::Pad),
                    line,
                )
            }
            Horizontal::Dac(dac) => {
                if dac.width == 0 || dac.dot_clock_mhz <= 0.0 {
                    return Err(CoreError::Incompatible(
                        "a DAC needs a width and a dot clock".into(),
                    ));
                }
                let height = dac.height.unwrap_or(rows);
                if height == 0 || height > rows {
                    return Err(CoreError::Incompatible(format!(
                        "a DAC picture of {height} rows doesn't fit the {rows} active rows"
                    )));
                }
                let pixel_us = 1.0 / dac.dot_clock_mhz;
                let length = f64::from(dac.width) * pixel_us;
                let room = raster.line_us() - raster.timing().sync_us;
                if length > room {
                    return Err(CoreError::Incompatible(format!(
                        "{} pixels at {} MHz last {length:.2} µs, longer than the line \
                         ({room:.2} µs without sync)",
                        dac.width, dac.dot_clock_mhz
                    )));
                }
                let row_offset = (rows - height) / 2;
                // The nominal picture in DAC pixels: it may reach past the DAC's pixels.
                let nominal_w = picture_us * dac.dot_clock_mhz;
                let nominal = Rect {
                    x: f64::from(dac.width) / 2.0
                        - dac.h_offset_us * dac.dot_clock_mhz
                        - nominal_w / 2.0,
                    y: -f64::from(row_offset),
                    w: nominal_w,
                    h: f64::from(rows),
                };
                let par_f = aspect.to_f64() * f64::from(rows) / nominal_w;
                let par = Rational::new(libm::round(par_f * 1e6) as i64, 1_000_000);
                let (fit, nominal) = match spec.fit {
                    Some(fit) => (fit, nominal),
                    None => (Fit::Stretch, Rect::full(dac.width, height)),
                };
                let span = format.levels.white_v - format.levels.black_v;
                let line = Line::Dac {
                    dac,
                    start_us: centre_us + dac.h_offset_us - length / 2.0,
                    pixel_us,
                    filters,
                    // pV·s = 10⁻⁶ V·µs.
                    glitch_area: dac.glitch_pvs * 1e-6 / span,
                };
                (dac.width, height, row_offset, par, nominal, fit, line)
            }
        };

        let scan = if standard.is_interlaced() {
            // The parity of the active rows the first field (in time) carries.
            let first = (1..=standard.lines_per_field()[0])
                .find_map(|l| raster.active(l))
                .map_or(0, |a| a.row % 2);
            if (first + row_offset) % 2 == 0 {
                Scan::Interlaced(FieldOrder::Tff)
            } else {
                Scan::Interlaced(FieldOrder::Bff)
            }
        } else {
            Scan::Progressive
        };
        let converter = Converter::new(
            source,
            &Spec {
                width,
                height,
                scan,
                frame_rate: standard.frame_rate(),
                par,
                color_model: match format.form {
                    SignalForm::Rgb => ColorModel::Rgb,
                    _ => ColorModel::YCbCr,
                },
                subsampling: Subsampling::S444,
                siting: ChromaSiting::Left,
                colorimetry: colorimetry_for(standard),
                bit_depth: 10,
                fit,
                pan: spec.pan,
                convention: spec.convention,
                scaling: spec.scaling,
                rate: spec.rate,
                anti_flicker: spec.anti_flicker,
                target_picture: Some(nominal),
            },
        )?;
        Ok(AnalogRenderer {
            format,
            raster,
            picture: converter.output(),
            converter,
            line,
            row_offset,
            fs_mhz,
            monochrome: spec.monochrome,
            fields: VecDeque::new(),
            next_field: 0,
        })
    }

    /// Numbers the fields from the one at `seconds` into the source (the time of the first
    /// frame pushed), so that a render of part of a file has the field indices, and so the
    /// subcarrier phase and random streams, of that part of a whole render.
    pub fn start_at(&mut self, seconds: f64) {
        let frame = (seconds * self.format.line_standard.frame_rate().to_f64()).round();
        self.next_field = frame.max(0.0) as u64 * self.fields_per_frame();
    }

    /// The index of the next field out (the first, before any is pushed).
    pub fn first_field(&self) -> u64 {
        self.next_field
    }

    /// The format of every field.
    pub fn format(&self) -> AnalogFormat {
        self.format
    }

    /// The picture raster frames are converted to before they are put on the lines.
    pub fn picture(&self) -> FrameFormat {
        self.picture
    }

    fn fields_per_frame(&self) -> u64 {
        if self.format.line_standard.is_interlaced() {
            2
        } else {
            1
        }
    }

    /// How many fields `n_in` source frames make (all of them, after [`AnalogRenderer::finish`]).
    pub fn output_count(&self, n_in: u64) -> u64 {
        self.converter.output_count(n_in) * self.fields_per_frame()
    }

    pub fn push(&mut self, frame: Frame) -> Result<(), CoreError> {
        self.converter.push(frame)?;
        self.drain()
    }

    /// Marks the end of the source.
    pub fn finish(&mut self) -> Result<(), CoreError> {
        self.converter.finish();
        self.drain()
    }

    /// The next field, if one is ready.
    pub fn pop(&mut self) -> Option<AnalogField> {
        self.fields.pop_front()
    }

    fn drain(&mut self) -> Result<(), CoreError> {
        while let Some(mut frame) = self.converter.pop()? {
            if let Some(mono) = self.monochrome {
                let matrix = Matrix::of(colorimetry_for(self.format.line_standard));
                to_monochrome(&mut frame, mono, matrix);
            }
            for _ in 0..self.fields_per_frame() {
                let field = self.render_field(&frame, self.next_field)?;
                self.next_field += 1;
                self.fields.push_back(field);
            }
        }
        Ok(())
    }

    /// Renders field `index` from a picture-raster frame.
    pub fn render_field(&self, frame: &Frame, index: u64) -> Result<AnalogField, CoreError> {
        let mut field = AnalogField::new(self.format, index)?;
        let fim = field.field_in_frame();
        let spl = field.samples_per_line() as usize;
        let levels = self.format.levels;
        let span = (levels.white_v - levels.black_v) as f32;
        let black = levels.black_v as f32;
        // Per channel: volts per unit and the offset of a luma (or R'G'B') channel's black.
        let scale = |ch: usize| -> (f32, f32) {
            if self.format.form == SignalForm::YPbPr && ch > 0 {
                (levels.colour_difference_to_volts(1.0) as f32, 0.0)
            } else {
                (span, black)
            }
        };
        let height = self.picture.height;
        let rendered: Vec<Option<[Vec<f32>; 3]>> = (0..field.line_count())
            .into_par_iter()
            .map_init(FirScratch::default, |scratch, n| {
                let line = self.raster.frame_line(fim, n);
                let active = self.raster.active(line)?;
                let row = active.row.checked_sub(self.row_offset)?;
                if row >= height {
                    return None;
                }
                let mut out = [vec![0.0f32; spl], vec![0.0; spl], vec![0.0; spl]];
                for (ch, o) in out.iter_mut().enumerate() {
                    self.render_channel(frame.plane(ch).row(row as usize), ch, o, scratch);
                }
                // Blanking.
                let gate = self.raster.gate_samples(&active);
                for (ch, o) in out.iter_mut().enumerate() {
                    let (k, offset) = scale(ch);
                    for (i, v) in o.iter_mut().enumerate() {
                        let g = if gate.contains(&(i as u32)) {
                            self.raster.gate(&active, self.raster.time_us(i as u32)) as f32
                        } else {
                            0.0
                        };
                        *v *= g * k;
                        if offset != 0.0 {
                            *v += g * offset;
                        }
                    }
                }
                Some(out)
            })
            .collect();
        for (n, out) in rendered.into_iter().enumerate() {
            if let Some(out) = out {
                for (ch, o) in out.iter().enumerate() {
                    for (d, s) in field.line_mut(ch, n as u32).iter_mut().zip(o) {
                        *d += *s;
                    }
                }
            }
        }
        self.raster.write_sync(&mut field);
        Ok(field)
    }

    /// One channel of one picture row, on the whole line, in signal units (0 black, 1 white;
    /// ±0.5 colour difference).
    fn render_channel(&self, row: &[f32], ch: usize, out: &mut [f32], scratch: &mut FirScratch) {
        match &self.line {
            Line::Analog { offset, firs } => {
                let mut buf = vec![0.0f32; out.len()];
                let end = (offset + row.len()).min(out.len());
                buf[*offset..end].copy_from_slice(&row[..end - offset]);
                firs[ch].apply(&buf, out, scratch);
            }
            Line::Dac {
                dac,
                start_us,
                pixel_us,
                filters,
                glitch_area,
            } => {
                let chroma = self.format.form == SignalForm::YPbPr && ch > 0;
                let (levels, codes) = quantise(row, dac, chroma);
                let filter = &filters[ch];
                let reach = filter.reach_us();
                let w = row.len() as i64;
                let level = |k: i64| -> f64 {
                    if (0..w).contains(&k) {
                        levels[k as usize]
                    } else {
                        0.0
                    }
                };
                // Code of blanking, for glitches at the picture's edges.
                let blank = blank_code(dac, chroma);
                let code = |k: i64| -> u32 {
                    if (0..w).contains(&k) {
                        codes[k as usize]
                    } else {
                        blank
                    }
                };
                let bits = if dac.bits > 0 { dac.bits } else { 8 };
                for (i, o) in out.iter_mut().enumerate() {
                    let t = i as f64 / self.fs_mhz;
                    let edge = |k: i64| start_us + k as f64 * pixel_us;
                    if t < edge(0) - reach || t > edge(w) + reach {
                        continue;
                    }
                    // Edges k (0 ..= w) step from level k − 1 to level k.
                    let lo = libm::ceil((t - reach - start_us) / pixel_us).max(0.0) as i64;
                    let hi = (libm::floor((t + reach - start_us) / pixel_us) as i64).min(w);
                    let mut y = level(lo - 1);
                    for k in lo..=hi {
                        let delta = level(k) - level(k - 1);
                        let dt = t - edge(k);
                        y += delta * filter.step(dt);
                        if *glitch_area > 0.0 && delta != 0.0 {
                            let toggled = (code(k) ^ code(k - 1)).count_ones();
                            let area = glitch_area * f64::from(toggled) / f64::from(bits);
                            y += area.copysign(delta) * filter.impulse(dt);
                        }
                    }
                    *o = y as f32;
                }
            }
        }
    }
}

/// The levels a DAC puts out for a row (after quantising and the level error), and their codes.
fn quantise(row: &[f32], dac: &Dac, chroma: bool) -> (Vec<f64>, Vec<u32>) {
    let bits = if dac.bits > 0 { dac.bits } else { 8 };
    let top = f64::from((1u32 << bits) - 1);
    let gain = 1.0 + dac.level_error;
    let offset = if chroma { 0.5 } else { 0.0 };
    row.iter()
        .map(|&v| {
            let v = f64::from(v);
            let code = libm::round((v + offset) * top).clamp(0.0, top);
            let out = if dac.bits > 0 { code / top - offset } else { v };
            (out * gain, code as u32)
        })
        .unzip()
}

fn blank_code(dac: &Dac, chroma: bool) -> u32 {
    let bits = if dac.bits > 0 { dac.bits } else { 8 };
    if chroma { 1 << (bits - 1) } else { 0 }
}
