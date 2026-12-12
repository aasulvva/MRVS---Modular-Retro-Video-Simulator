//! [`Converter`]: a stream of `[DIGITAL-VIDEO]` frames in one format to another.
//!
//! Each source frame is brought to a working form (4:4:4 in the target colour model and
//! colorimetry); each output frame is then assembled from source pictures ([`Timing`]), scaled
//! onto its rows ([`Scaler`]), and decimated to the target subsampling. When nothing but labels
//! changes, frames are passed through with their samples untouched.
//!
//! **Scaling on push:** when the output is smaller than the source, each source picture is
//! scaled onto the output rows it will be used for as soon as no later source frame can be
//! needed for it, and only those output-sized results are kept: just the newest source frame is
//! held at full size, whatever the source's size. Scaling is linear, so the output is the same,
//! sample for sample, as scaling each picture at its weight when the output frame is made.

use std::collections::VecDeque;

use mrvs_core::signal::{
    ChromaSiting, ColorModel, Colorimetry, Frame, FrameFormat, Parity, Scan, Subsampling,
};
use mrvs_core::{CoreError, Rational};

use super::aspect::{Fit, Geometry, ParConvention, Placement, Rect, nominal, place, place_in};
use super::chroma::{Decimator, Upsampler};
use super::kernel::Scaling;
use super::matrix;
use super::scale::{Rows, ScaleSpec, Scaler, blend_rows};
use super::temporal::{Pic, RateMode, Timing};

/// What to convert to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spec {
    pub width: u32,
    pub height: u32,
    pub scan: Scan,
    pub frame_rate: Rational,
    pub par: Rational,
    pub color_model: ColorModel,
    pub subsampling: Subsampling,
    pub siting: ChromaSiting,
    pub colorimetry: Colorimetry,
    pub bit_depth: u8,
    pub fit: Fit,
    /// Crop position, −1 … 1.
    pub pan: f64,
    pub convention: ParConvention,
    pub scaling: Scaling,
    pub rate: RateMode,
    /// Anti-flicker strength, 0–1.
    pub anti_flicker: f64,
    /// The target's nominal picture, in target pixels, when it isn't the one `convention`
    /// gives (an analog line's picture, say). `None` follows the convention.
    pub target_picture: Option<Rect>,
}

impl Spec {
    /// A spec that keeps `format` as it is.
    pub fn keep(format: &FrameFormat) -> Spec {
        Spec {
            width: format.width,
            height: format.height,
            scan: format.scan,
            frame_rate: format.frame_rate,
            par: format.par,
            color_model: format.color_model,
            subsampling: format.subsampling,
            siting: format.siting,
            colorimetry: format.colorimetry,
            bit_depth: format.bit_depth,
            fit: Fit::Pad,
            pan: 0.0,
            convention: ParConvention::Itu,
            scaling: Scaling::Bicubic,
            rate: RateMode::DropDup,
            anti_flicker: 0.0,
            target_picture: None,
        }
    }
}

/// How the converter works for a given pair of formats.
#[derive(Debug)]
enum Mode {
    /// Same samples, new labels.
    Relabel(VecDeque<Frame>),
    Convert(Box<Pipeline>),
}

#[derive(Debug)]
struct Pipeline {
    upsample: Option<Upsampler>,
    /// The working format of buffered source frames.
    work: FrameFormat,
    /// The 4:4:4 format output frames are assembled in.
    assemble: FrameFormat,
    decimate: Decimator,
    timing: Timing,
    placement: Placement,
    scaling: Scaling,
    anti_flicker: f64,
    scalers: Vec<((Rows, Rows), Scaler)>,
    /// Buffered working frames; the first is source frame `base`. When scaling on push, only the
    /// newest.
    frames: VecDeque<Frame>,
    base: u64,
    /// Whether source pictures are scaled once, ahead of use (see the module notes).
    scale_on_push: bool,
    /// Scaling on push: source pictures scaled onto output rows at weight one (in the
    /// `assemble` format; only those rows are meaningful).
    scaled: Vec<((Pic, Rows), Frame)>,
    /// The parity of a source frame's first field.
    first_parity: Parity,
}

/// Converts a stream of frames. Push source frames in order, call [`Converter::finish`] after
/// the last, and pop output frames as they become ready.
#[derive(Debug)]
pub struct Converter {
    source: FrameFormat,
    output: FrameFormat,
    mode: Mode,
    /// Source frames pushed.
    pushed: u64,
    /// Output frames popped.
    popped: u64,
    ended: bool,
}

impl Converter {
    pub fn new(source: FrameFormat, spec: &Spec) -> Result<Converter, CoreError> {
        source.validate()?;
        let output = FrameFormat {
            width: spec.width,
            height: spec.height,
            color_model: spec.color_model,
            subsampling: spec.subsampling,
            siting: spec.siting,
            bit_depth: spec.bit_depth,
            range: source.range,
            colorimetry: spec.colorimetry,
            scan: spec.scan,
            frame_rate: spec.frame_rate,
            par: spec.par,
        };
        output.validate()?;
        let timing = Timing {
            in_rate: spec.rate.source_rate(source.frame_rate, output.frame_rate),
            in_scan: source.scan,
            out_rate: output.frame_rate,
            out_scan: output.scan,
            mode: spec.rate,
        };
        let (src_geo, dst_geo) = (
            Geometry {
                width: source.width,
                height: source.height,
                par: source.par,
            },
            Geometry {
                width: output.width,
                height: output.height,
                par: output.par,
            },
        );
        let placement = match spec.target_picture {
            None => place(src_geo, dst_geo, spec.convention, spec.fit, spec.pan),
            Some(picture) => place_in(
                src_geo,
                nominal(source.width, source.height, spec.convention),
                dst_geo,
                picture,
                spec.fit,
                spec.pan,
            ),
        };
        let same_samples = timing.is_identity()
            && placement.is_identity(src_geo, dst_geo)
            && !matrix::needs_conversion(
                (source.color_model, source.colorimetry),
                (output.color_model, output.colorimetry),
            )
            && source.color_model == output.color_model
            && source.subsampling == output.subsampling
            && (source.siting == output.siting || source.subsampling == Subsampling::S444);
        let mode = if same_samples {
            Mode::Relabel(VecDeque::new())
        } else {
            let upsample =
                (source.subsampling != Subsampling::S444).then(|| Upsampler::new(source));
            let work = FrameFormat {
                color_model: output.color_model,
                colorimetry: output.colorimetry,
                subsampling: Subsampling::S444,
                siting: ChromaSiting::Left,
                ..source
            };
            let assemble = FrameFormat {
                subsampling: Subsampling::S444,
                siting: ChromaSiting::Left,
                ..output
            };
            let decimate = Decimator::new(assemble, output.subsampling, output.siting)?;
            let pixels = |f: &FrameFormat| u64::from(f.width) * u64::from(f.height);
            Mode::Convert(Box::new(Pipeline {
                upsample,
                work,
                assemble,
                decimate,
                timing,
                placement,
                scaling: spec.scaling,
                anti_flicker: spec.anti_flicker,
                scalers: Vec::new(),
                frames: VecDeque::new(),
                base: 0,
                scale_on_push: pixels(&work) > pixels(&assemble),
                scaled: Vec::new(),
                first_parity: match source.scan {
                    Scan::Interlaced(order) => order.first(),
                    Scan::Progressive => Parity::Top,
                },
            }))
        };
        Ok(Converter {
            source,
            output,
            mode,
            pushed: 0,
            popped: 0,
            ended: false,
        })
    }

    /// The format of every output frame.
    pub fn output(&self) -> FrameFormat {
        self.output
    }

    /// Whether frames pass through with their samples unchanged.
    pub fn is_passthrough(&self) -> bool {
        matches!(self.mode, Mode::Relabel(_))
    }

    /// How many output frames `n_in` source frames make.
    pub fn output_count(&self, n_in: u64) -> u64 {
        match &self.mode {
            Mode::Relabel(_) => n_in,
            Mode::Convert(p) => p.timing.output_count(n_in),
        }
    }

    /// Adds the next source frame. Its format must match the source format, apart from labels
    /// (its pixel aspect ratio, for one, may have been overridden).
    pub fn push(&mut self, frame: Frame) -> Result<(), CoreError> {
        let f = frame.format();
        if (f.width, f.height, f.color_model, f.subsampling)
            != (
                self.source.width,
                self.source.height,
                self.source.color_model,
                self.source.subsampling,
            )
        {
            return Err(CoreError::Incompatible(format!(
                "frame {f} does not match the converter's source {}",
                self.source
            )));
        }
        let frame = frame.with_format(self.source)?;
        match &mut self.mode {
            Mode::Relabel(queue) => queue.push_back(frame.with_format(self.output)?),
            Mode::Convert(p) => {
                if p.scale_on_push && self.pushed > 0 {
                    p.retire(self.pushed - 1, self.popped);
                }
                let full = match &p.upsample {
                    Some(u) => u.run(&frame)?,
                    None => frame,
                };
                let work = matrix::convert(&full, p.work.color_model, p.work.colorimetry);
                p.frames.push_back(work);
            }
        }
        self.pushed += 1;
        Ok(())
    }

    /// Scales source pictures on push or not, whatever the sizes (for comparing the two).
    #[cfg(test)]
    fn set_scale_on_push(&mut self, on: bool) {
        assert_eq!(self.pushed, 0);
        if let Mode::Convert(p) = &mut self.mode {
            p.scale_on_push = on;
        }
    }

    /// Marks the end of the source: the last output frames can now be made.
    pub fn finish(&mut self) {
        self.ended = true;
    }

    /// The next output frame, or `None` if it needs more source frames (or the stream is over).
    pub fn pop(&mut self) -> Result<Option<Frame>, CoreError> {
        let p = match &mut self.mode {
            Mode::Relabel(queue) => {
                let frame = queue.pop_front();
                self.popped += u64::from(frame.is_some());
                return Ok(frame);
            }
            Mode::Convert(p) => p,
        };
        if self.pushed == 0 {
            return Ok(None);
        }
        let m = self.popped;
        if self.ended && m >= p.timing.output_count(self.pushed) {
            return Ok(None);
        }
        let parts = p.timing.parts(m);
        let needed = parts
            .iter()
            .flat_map(|part| part.sources.iter().map(|s| s.0.frame()))
            .max()
            .unwrap_or(0);
        if needed >= self.pushed && !self.ended {
            return Ok(None);
        }
        let last = self.pushed - 1;
        let mut out = Frame::new(p.assemble)?;
        for part in &parts {
            let dst_rows = part.parity.map_or(Rows::All, Rows::Field);
            for (i, &(pic, weight)) in part.sources.iter().enumerate() {
                let pic = pic.at(pic.frame().min(last));
                if p.scale_on_push {
                    let index = p.scaled_index(pic, dst_rows);
                    let scaled = &p.scaled[index].1;
                    for plane in 0..3 {
                        blend_rows(
                            scaled.plane(plane),
                            out.plane_mut(plane),
                            dst_rows,
                            weight as f32,
                            i > 0,
                        );
                    }
                    continue;
                }
                let index = p.scaler(p.src_rows(pic), dst_rows);
                let scaler = &p.scalers[index].1;
                let src = &p.frames[(pic.frame() - p.base) as usize];
                for plane in 0..3 {
                    scaler.run(src.plane(plane), out.plane_mut(plane), weight as f32, i > 0);
                }
            }
        }
        self.popped += 1;

        // Drop the frames no later output frame needs.
        let next_min = p
            .timing
            .parts(m + 1)
            .iter()
            .flat_map(|part| part.sources.iter().map(|s| s.0.frame()))
            .min()
            .unwrap_or(0)
            .min(last);
        while p.base < next_min {
            p.frames.pop_front();
            p.base += 1;
        }
        p.scaled.retain(|((pic, _), _)| pic.frame() >= next_min);
        p.decimate.run(&out).map(Some)
    }
}

fn other(parity: Parity) -> Parity {
    match parity {
        Parity::Top => Parity::Bottom,
        Parity::Bottom => Parity::Top,
    }
}

impl Pipeline {
    /// The rows of a source frame that `pic` covers.
    fn src_rows(&self, pic: Pic) -> Rows {
        match pic {
            Pic::Frame(_) => Rows::All,
            Pic::Field { field: 0, .. } => Rows::Field(self.first_parity),
            Pic::Field { .. } => Rows::Field(other(self.first_parity)),
        }
    }

    /// The index in `scaled` of `pic` scaled onto `dst_rows`, scaling it from its buffered
    /// source frame if it isn't there yet.
    fn scaled_index(&mut self, pic: Pic, dst_rows: Rows) -> usize {
        let key = (pic, dst_rows);
        if let Some(i) = self.scaled.iter().position(|(k, _)| *k == key) {
            return i;
        }
        let index = self.scaler(self.src_rows(pic), dst_rows);
        let scaler = &self.scalers[index].1;
        let src = pic
            .frame()
            .checked_sub(self.base)
            .and_then(|k| self.frames.get(k as usize))
            .expect("a picture not scaled ahead is in the newest source frame");
        let mut scaled = Frame::new(self.assemble).expect("the assemble format is valid");
        for plane in 0..3 {
            scaler.run(src.plane(plane), scaled.plane_mut(plane), 1.0, false);
        }
        self.scaled.push((key, scaled));
        self.scaled.len() - 1
    }

    /// Before source frame `n + 1` arrives: scales every picture of frame `n` that output
    /// frames from `popped` on will use, then drops frame `n`. (With a later frame there, no
    /// output frame can use frame `n` in place of a missing one.)
    fn retire(&mut self, n: u64, popped: u64) {
        let mut m = popped;
        loop {
            let parts = self.timing.parts(m);
            let first = parts
                .iter()
                .flat_map(|part| part.sources.iter().map(|s| s.0.frame()))
                .min();
            if first.is_none_or(|first| first > n) {
                break;
            }
            for part in &parts {
                let dst_rows = part.parity.map_or(Rows::All, Rows::Field);
                for &(pic, _) in &part.sources {
                    if pic.frame() == n {
                        self.scaled_index(pic, dst_rows);
                    }
                }
            }
            m += 1;
        }
        while self.base <= n && !self.frames.is_empty() {
            self.frames.pop_front();
            self.base += 1;
        }
    }

    /// The index in `scalers` of the scaler from `src_rows` to `dst_rows`, made on first use.
    fn scaler(&mut self, src_rows: Rows, dst_rows: Rows) -> usize {
        let key = (src_rows, dst_rows);
        if let Some(i) = self.scalers.iter().position(|(k, _)| *k == key) {
            return i;
        }
        let progressive_source = self.work.scan == Scan::Progressive;
        let scaler = Scaler::new(&ScaleSpec {
            src_size: (self.work.width, self.work.height),
            src_rows,
            dst_size: (self.assemble.width, self.assemble.height),
            dst_rows,
            placement: self.placement,
            scaling: self.scaling,
            anti_flicker: if progressive_source {
                self.anti_flicker
            } else {
                0.0
            },
        });
        self.scalers.push((key, scaler));
        self.scalers.len() - 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::digital::aspect::{ASPECT_4_3, par_for};
    use crate::generate::{DigitalRaster, render_frame};
    use crate::pattern::Pattern;
    use mrvs_core::signal::{FieldOrder, Range};

    fn source(raster: &str) -> (FrameFormat, Vec<Frame>) {
        let r = DigitalRaster::find(raster).unwrap();
        let frames: Vec<Frame> = (0..6)
            .map(|k| render_frame(&Pattern::SmpteBars, &r, false, 8, k).unwrap())
            .collect();
        (*frames[0].format(), frames)
    }

    fn run(conv: &mut Converter, frames: &[Frame]) -> Vec<Frame> {
        let mut out = Vec::new();
        for f in frames {
            conv.push(f.clone()).unwrap();
            while let Some(o) = conv.pop().unwrap() {
                out.push(o);
            }
        }
        conv.finish();
        while let Some(o) = conv.pop().unwrap() {
            out.push(o);
        }
        out
    }

    #[test]
    fn keeping_the_format_passes_frames_through() {
        let (fmt, frames) = source("576i");
        let mut c = Converter::new(fmt, &Spec::keep(&fmt)).unwrap();
        assert!(c.is_passthrough());
        assert_eq!(run(&mut c, &frames), frames);
        // A label-only change (bit depth) is still a pass-through.
        let mut c = Converter::new(
            fmt,
            &Spec {
                bit_depth: 10,
                ..Spec::keep(&fmt)
            },
        )
        .unwrap();
        assert!(c.is_passthrough());
        let out = run(&mut c, &frames);
        assert_eq!(out[0].plane(0), frames[0].plane(0));
        assert_eq!(out[0].format().bit_depth, 10);
    }

    #[test]
    fn hd_to_ntsc_dv_format() {
        let (fmt, frames) = source("1080i59.94");
        let spec = Spec {
            width: 720,
            height: 480,
            scan: Scan::Interlaced(FieldOrder::Bff),
            frame_rate: Rational::NTSC_FRAME,
            par: par_for(720, 480, ASPECT_4_3, ParConvention::Itu),
            subsampling: Subsampling::S411,
            colorimetry: Colorimetry::Bt601_525,
            ..Spec::keep(&fmt)
        };
        let mut c = Converter::new(fmt, &spec).unwrap();
        let out = run(&mut c, &frames);
        assert_eq!(out.len(), frames.len());
        let f = out[0].format();
        assert_eq!(
            f.to_string(),
            "720×480 Y'CbCr 4:1:1 8-bit limited BT.601-525 59.94i BFF PAR 10:11"
        );
        // Letterboxed: 16:9 in a 4:3 picture leaves 60 black lines at top and bottom.
        let y = out[0].plane(0);
        assert!(y.row(10).iter().all(|&v| v.abs() < 1e-6));
        assert!(y.row(240).iter().any(|&v| v > 0.5));
    }

    #[test]
    fn rgb_and_back_is_lossless_enough() {
        let (fmt, frames) = source("720p50");
        let rgb = Spec {
            color_model: ColorModel::Rgb,
            ..Spec::keep(&fmt)
        };
        let mut to_rgb = Converter::new(fmt, &rgb).unwrap();
        let out = run(&mut to_rgb, &frames[..2]);
        let mut back = Converter::new(*out[0].format(), &Spec::keep(&fmt)).unwrap();
        let again = run(&mut back, &out);
        for p in 0..3 {
            let d = again[1]
                .plane(p)
                .data()
                .iter()
                .zip(frames[1].plane(p).data())
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            assert!(d < 1e-5, "plane {p}: {d}");
        }
    }

    #[test]
    fn rate_conversion_counts() {
        let (fmt, frames) = source("1080p25");
        let spec = Spec {
            frame_rate: Rational::integer(50),
            ..Spec::keep(&fmt)
        };
        let mut c = Converter::new(fmt, &spec).unwrap();
        assert_eq!(c.output_count(6), 12);
        let out = run(&mut c, &frames);
        assert_eq!(out.len(), 12);
        // Drop/dup at an exact ratio repeats each frame unchanged.
        assert_eq!(out[2].plane(0), frames[1].plane(0));
        assert_eq!(out[3].plane(0), frames[1].plane(0));
    }

    /// Frames of `raster` at its own rate, `n` of them, relabelled to `rate` and `scan`.
    fn frames_at(raster: &str, n: u64, rate: Rational, scan: Scan) -> (FrameFormat, Vec<Frame>) {
        let r = DigitalRaster::find(raster).unwrap();
        let fmt = FrameFormat {
            frame_rate: rate,
            scan,
            ..*render_frame(&Pattern::SmpteBars, &r, false, 8, 0)
                .unwrap()
                .format()
        };
        let frames = (0..n)
            .map(|k| {
                render_frame(
                    &Pattern::ZonePlate {
                        h_mhz: 6.0,
                        v_cph: 300.0,
                        speed: 1.0,
                    },
                    &r,
                    false,
                    8,
                    k,
                )
                .unwrap()
                .with_format(fmt)
                .unwrap()
            })
            .collect();
        (fmt, frames)
    }

    #[test]
    fn scaling_on_push_is_exact() {
        let tff = Scan::Interlaced(FieldOrder::Tff);
        let sd = |fmt: &FrameFormat, scan, rate, mode| Spec {
            width: 720,
            height: 576,
            scan,
            frame_rate: rate,
            par: par_for(720, 576, ASPECT_4_3, ParConvention::Itu),
            subsampling: Subsampling::S420,
            colorimetry: Colorimetry::Bt601_625,
            rate: mode,
            ..Spec::keep(fmt)
        };
        let p50 = (Rational::integer(50), Scan::Progressive);
        let p60 = (Rational::integer(60), Scan::Progressive);
        let p24 = (Rational::integer(24), Scan::Progressive);
        let i50 = (Rational::integer(25), tff);
        let cases = [
            // (source rate and scan, output scan, output rate, mode, frames)
            (p50, tff, Rational::integer(25), RateMode::DropDup, 6),
            (p60, tff, Rational::integer(25), RateMode::DropDup, 7),
            (p60, tff, Rational::integer(25), RateMode::Blend, 7),
            (p60, tff, Rational::integer(25), RateMode::PerField, 7),
            (
                p24,
                Scan::Interlaced(FieldOrder::Bff),
                Rational::NTSC_FRAME,
                RateMode::PerField,
                5,
            ),
            (
                p60,
                Scan::Progressive,
                Rational::integer(50),
                RateMode::Blend,
                5,
            ),
            (
                i50,
                Scan::Interlaced(FieldOrder::Bff),
                Rational::integer(25),
                RateMode::DropDup,
                4,
            ),
            (i50, tff, Rational::NTSC_FRAME, RateMode::FieldBlend, 5),
            (
                i50,
                Scan::Progressive,
                Rational::integer(50),
                RateMode::PerField,
                4,
            ),
        ];
        for (k, ((in_rate, in_scan), scan, rate, mode, n)) in cases.into_iter().enumerate() {
            let (fmt, frames) = frames_at("1080p25", n, in_rate, in_scan);
            let spec = sd(&fmt, scan, rate, mode);
            let outputs = [false, true].map(|on| {
                let mut c = Converter::new(fmt, &spec).unwrap();
                c.set_scale_on_push(on);
                run(&mut c, &frames)
            });
            assert!(!outputs[0].is_empty(), "case {k}");
            assert_eq!(outputs[0], outputs[1], "case {k}");
        }
    }

    #[test]
    fn scaling_on_push_holds_one_source_frame() {
        let (fmt, frames) = frames_at("1080p25", 6, Rational::integer(60), Scan::Progressive);
        let spec = Spec {
            width: 720,
            height: 576,
            scan: Scan::Interlaced(FieldOrder::Tff),
            frame_rate: Rational::integer(25),
            par: par_for(720, 576, ASPECT_4_3, ParConvention::Itu),
            colorimetry: Colorimetry::Bt601_625,
            ..Spec::keep(&fmt)
        };
        let mut c = Converter::new(fmt, &spec).unwrap();
        for f in &frames {
            c.push(f.clone()).unwrap();
            while c.pop().unwrap().is_some() {}
            let Mode::Convert(p) = &c.mode else { panic!() };
            assert!(p.scale_on_push);
            assert_eq!(p.frames.len(), 1);
            assert!(p.scaled.len() <= 4, "{}", p.scaled.len());
        }
    }

    #[test]
    fn deterministic_checksum() {
        let (fmt, frames) = source("1080i50");
        let spec = Spec {
            width: 720,
            height: 576,
            par: par_for(720, 576, ASPECT_4_3, ParConvention::Itu),
            subsampling: Subsampling::S420,
            colorimetry: Colorimetry::Bt601_625,
            fit: Fit::Pad14x9,
            ..Spec::keep(&fmt)
        };
        let mut c = Converter::new(fmt, &spec).unwrap();
        let out = run(&mut c, &frames[..2]);
        let all: Vec<f32> = out
            .iter()
            .flat_map(|f| f.planes().iter().flat_map(|p| p.data().iter().copied()))
            .collect();
        let sum = mrvs_dsp::math::checksum(&all);
        println!("converter checksum: {sum:#018x}");
        assert_eq!(out[0].format().range, Range::Limited);
        // Locked once the conversion is final; see docs/DEVELOPMENT.md.
        assert_eq!(sum, CHECKSUM, "converter output changed: {sum:#018x}");
    }

    const CHECKSUM: u64 = 0xac93_fa9c_7dd2_8209;
}
