//! Standards conversion between the 50 Hz and 59.94 Hz families, field by field, as period
//! converters did it.
//!
//! - **Drop/repeat** (the oldest): each output field is the source field nearest its time
//!   (`RateMode::PerField`), moved to the output's lines. Motion judders: five fields in six (or
//!   six in five) move on and one repeats or is skipped.
//! - **Field blend** (1980s electronic converters): each output field mixes the two source fields
//!   either side of its time in proportion (`RateMode::FieldBlend`). Motion is smooth but every
//!   moving edge shows twice, the familiar double image.
//! - **Motion-compensated** (late 1990s): the two fields are interpolated along their motion
//!   ([`super::motion`]), so a moving object is in one place.
//!
//! The vertical interpolation (line repeat, 2-line, 4-line or 6-line: the nearest, bilinear,
//! bicubic and Lanczos kernels) moves each field onto the other standard's lines; the width stays,
//! so nothing is resampled across.

use std::collections::VecDeque;

use mrvs_core::signal::{
    ChromaSiting, Colorimetry, FieldOrder, Frame, FrameFormat, Parity, Scan, Subsampling,
};
use mrvs_core::{CoreError, Rational};

use super::aspect::{Placement, Rect};
use super::chroma::{Decimator, Upsampler};
use super::convert::{Converter, Spec};
use super::kernel::Scaling;
use super::motion::{Vectors, estimate, interpolate};
use super::scale::{Rows, ScaleSpec, Scaler};
use super::temporal::{Pic, RateMode, Timing};
use super::{Fit, ParConvention};

/// The family to convert to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Target {
    /// The other one.
    #[default]
    Auto,
    /// 50 Hz: 625 lines (576 active) at 25i, 50p or 25p.
    Hz50,
    /// 59.94 Hz: 525 lines (480 active) at 29.97i, 59.94p or 29.97p.
    Hz59_94,
}

/// How output fields are made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Method {
    DropRepeat,
    #[default]
    FieldBlend,
    MotionCompensated,
}

/// What a [`StandardsConverter`] does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StandardsSpec {
    pub target: Target,
    pub method: Method,
    /// The vertical interpolation kernel.
    pub vertical: Scaling,
    /// The motion search range across, in pixels (half that down).
    pub search_range: u32,
}

impl Default for StandardsSpec {
    fn default() -> Self {
        StandardsSpec {
            target: Target::Auto,
            method: Method::FieldBlend,
            vertical: Scaling::Bicubic,
            search_range: 32,
        }
    }
}

/// Which family a frame rate belongs to: 50 Hz (25 or 50) or 59.94 Hz (29.97, 30, 59.94, 60).
fn family(rate: Rational) -> Option<Target> {
    let r = rate.to_f64();
    let near = |x: f64| (r - x).abs() < 0.01;
    if near(25.0) || near(50.0) {
        Some(Target::Hz50)
    } else if [30.0, 60.0, 30.0 / 1.001, 60.0 / 1.001]
        .into_iter()
        .any(near)
    {
        Some(Target::Hz59_94)
    } else {
        None
    }
}

/// The output format of converting `input` to `target`.
pub fn output_format(input: &FrameFormat, target: Target) -> Result<FrameFormat, CoreError> {
    let target = match target {
        Target::Auto => match family(input.frame_rate) {
            Some(Target::Hz50) => Target::Hz59_94,
            Some(_) => Target::Hz50,
            None => {
                return Err(CoreError::Incompatible(format!(
                    "{input} is neither a 50 Hz nor a 59.94 Hz rate: set the target"
                )));
            }
        },
        t => t,
    };
    // Frame rates up to 30 stay frame rates (25i, 25p, 29.97i, 29.97p); higher are 50p/59.94p.
    let low = input.frame_rate.to_f64() <= 31.0;
    let frame_rate = match (target, low) {
        (Target::Hz50, true) => Rational::integer(25),
        (Target::Hz50, false) => Rational::integer(50),
        (_, true) => Rational::NTSC_FRAME,
        (_, false) => Rational::NTSC_FIELD,
    };
    let sd = matches!(input.height, 480 | 486 | 576) && input.width <= 1024;
    let height = match (sd, target) {
        (true, Target::Hz50) => 576,
        (true, _) => 480,
        (false, _) => input.height,
    };
    let colorimetry = match (input.colorimetry, target) {
        (Colorimetry::Bt709, _) => Colorimetry::Bt709,
        (_, Target::Hz50) => Colorimetry::Bt601_625,
        _ => Colorimetry::Bt601_525,
    };
    let scan = match input.scan {
        Scan::Interlaced(order) => Scan::Interlaced(match height {
            480 => FieldOrder::Bff,
            576 => FieldOrder::Tff,
            _ => order,
        }),
        Scan::Progressive => Scan::Progressive,
    };
    let out = FrameFormat {
        height,
        frame_rate,
        colorimetry,
        scan,
        // The picture keeps its shape on the other number of lines.
        par: input
            .par
            .mul(Rational::new(i64::from(height), i64::from(input.height))),
        ..*input
    };
    out.validate()?;
    Ok(out)
}

/// Converts a stream of frames. Push source frames in order, call
/// [`StandardsConverter::finish`] after the last, and pop output frames as they become ready.
#[derive(Debug)]
pub struct StandardsConverter {
    output: FrameFormat,
    engine: Engine,
}

#[derive(Debug)]
enum Engine {
    Converter(Box<Converter>),
    Motion(Box<Motion>),
}

impl StandardsConverter {
    pub fn new(input: FrameFormat, spec: &StandardsSpec) -> Result<StandardsConverter, CoreError> {
        input.validate()?;
        let output = output_format(&input, spec.target)?;
        let engine = match spec.method {
            Method::DropRepeat | Method::FieldBlend => {
                let rate = if spec.method == Method::DropRepeat {
                    RateMode::PerField
                } else {
                    RateMode::FieldBlend
                };
                Engine::Converter(Box::new(Converter::new(
                    input,
                    &Spec {
                        width: output.width,
                        height: output.height,
                        scan: output.scan,
                        frame_rate: output.frame_rate,
                        par: output.par,
                        colorimetry: output.colorimetry,
                        // The whole frame onto the whole frame: only the lines change.
                        fit: Fit::Stretch,
                        convention: ParConvention::Mpeg,
                        scaling: spec.vertical,
                        rate,
                        ..Spec::keep(&input)
                    },
                )?))
            }
            Method::MotionCompensated => {
                Engine::Motion(Box::new(Motion::new(input, output, spec)?))
            }
        };
        Ok(StandardsConverter { output, engine })
    }

    pub fn output(&self) -> FrameFormat {
        self.output
    }

    /// How many output frames `n_in` source frames make (the running time is kept).
    pub fn output_count(&self, n_in: u64) -> u64 {
        match &self.engine {
            Engine::Converter(c) => c.output_count(n_in),
            Engine::Motion(m) => m.timing.output_count(n_in),
        }
    }

    pub fn push(&mut self, frame: Frame) -> Result<(), CoreError> {
        match &mut self.engine {
            Engine::Converter(c) => c.push(frame),
            Engine::Motion(m) => m.push(frame),
        }
    }

    pub fn finish(&mut self) {
        match &mut self.engine {
            Engine::Converter(c) => c.finish(),
            Engine::Motion(m) => m.ended = true,
        }
    }

    pub fn pop(&mut self) -> Result<Option<Frame>, CoreError> {
        match &mut self.engine {
            Engine::Converter(c) => c.pop(),
            Engine::Motion(m) => m.pop(),
        }
    }
}

/// The motion-compensated engine: source frames at 4:4:4, each field bobbed to a whole picture
/// on the source's lines, interpolated along its motion to the output field's time, and moved
/// onto the output's lines.
#[derive(Debug)]
struct Motion {
    input: FrameFormat,
    timing: Timing,
    upsample: Option<Upsampler>,
    /// A whole 4:4:4 progressive picture on the source's lines.
    picture: FrameFormat,
    /// The 4:4:4 output frame assembled before the chroma is decimated.
    assemble: FrameFormat,
    decimate: Decimator,
    /// Source field rows → a whole picture, per parity.
    bob: [Scaler; 2],
    /// A whole picture → output rows: all of them, or a field per parity.
    place: Vec<(Rows, Scaler)>,
    search_range: u32,
    /// Buffered 4:4:4 source frames; the first is frame `base`.
    frames: VecDeque<Frame>,
    base: u64,
    pushed: u64,
    popped: u64,
    ended: bool,
    /// The last bobbed pictures and the last vector field, reused by the next output field.
    pictures: Vec<(Pic, Frame)>,
    vectors: Option<((Pic, Pic), Vectors)>,
}

impl Motion {
    fn new(
        input: FrameFormat,
        output: FrameFormat,
        spec: &StandardsSpec,
    ) -> Result<Motion, CoreError> {
        let upsample = (input.subsampling != Subsampling::S444).then(|| Upsampler::new(input));
        let work = FrameFormat {
            subsampling: Subsampling::S444,
            siting: ChromaSiting::Left,
            ..input
        };
        let picture = FrameFormat {
            scan: Scan::Progressive,
            ..work
        };
        let assemble = FrameFormat {
            subsampling: Subsampling::S444,
            siting: ChromaSiting::Left,
            ..output
        };
        let decimate = Decimator::new(assemble, output.subsampling, output.siting)?;
        let (w, h) = (input.width, input.height);
        let full = |sw: u32, sh: u32, dw: u32, dh: u32| Placement {
            src: Rect::full(sw, sh),
            dst: Rect::full(dw, dh),
        };
        let scaler = |src_rows, dst_size: (u32, u32), dst_rows| {
            Scaler::new(&ScaleSpec {
                src_size: (w, h),
                src_rows,
                dst_size,
                dst_rows,
                placement: full(w, h, dst_size.0, dst_size.1),
                scaling: spec.vertical,
                anti_flicker: 0.0,
            })
        };
        let bob = [Parity::Top, Parity::Bottom].map(|p| scaler(Rows::Field(p), (w, h), Rows::All));
        let out_rows: Vec<Rows> = match output.scan {
            Scan::Progressive => vec![Rows::All],
            Scan::Interlaced(_) => vec![Rows::Field(Parity::Top), Rows::Field(Parity::Bottom)],
        };
        let place = out_rows
            .into_iter()
            .map(|r| (r, scaler(Rows::All, (output.width, output.height), r)))
            .collect();
        Ok(Motion {
            input,
            timing: Timing {
                in_rate: input.frame_rate,
                in_scan: input.scan,
                out_rate: output.frame_rate,
                out_scan: output.scan,
                mode: RateMode::FieldBlend,
            },
            upsample,
            picture,
            assemble,
            decimate,
            bob,
            place,
            search_range: spec.search_range,
            frames: VecDeque::new(),
            base: 0,
            pushed: 0,
            popped: 0,
            ended: false,
            pictures: Vec::new(),
            vectors: None,
        })
    }

    fn push(&mut self, frame: Frame) -> Result<(), CoreError> {
        let f = frame.format();
        if (f.width, f.height, f.color_model, f.subsampling)
            != (
                self.input.width,
                self.input.height,
                self.input.color_model,
                self.input.subsampling,
            )
        {
            return Err(CoreError::Incompatible(format!(
                "frame {f} does not match the converter's source {}",
                self.input
            )));
        }
        let frame = frame.with_format(self.input)?;
        let full = match &self.upsample {
            Some(u) => u.run(&frame)?,
            None => frame,
        };
        self.frames.push_back(full);
        self.pushed += 1;
        Ok(())
    }

    /// Source picture `pic` as a whole progressive picture on the source's lines.
    fn picture(&mut self, pic: Pic) -> Result<Frame, CoreError> {
        if let Some((_, f)) = self.pictures.iter().find(|(p, _)| *p == pic) {
            return Ok(f.clone());
        }
        let src = &self.frames[(pic.frame() - self.base) as usize];
        let out = match pic {
            Pic::Frame(_) => src.clone().with_format(self.picture)?,
            Pic::Field { field, .. } => {
                let first = match self.input.scan {
                    Scan::Interlaced(order) => order.first(),
                    Scan::Progressive => Parity::Top,
                };
                let parity = if (field == 0) == (first == Parity::Top) {
                    0
                } else {
                    1
                };
                let mut out = Frame::new(self.picture)?;
                for p in 0..FrameFormat::PLANES {
                    self.bob[parity].run(src.plane(p), out.plane_mut(p), 1.0, false);
                }
                out
            }
        };
        self.pictures.push((pic, out.clone()));
        if self.pictures.len() > 4 {
            self.pictures.remove(0);
        }
        Ok(out)
    }

    fn pop(&mut self) -> Result<Option<Frame>, CoreError> {
        if self.pushed == 0 {
            return Ok(None);
        }
        let m = self.popped;
        if self.ended && m >= self.timing.output_count(self.pushed) {
            return Ok(None);
        }
        let parts = self.timing.parts(m);
        let needed = parts
            .iter()
            .flat_map(|part| part.sources.iter().map(|s| s.0.frame()))
            .max()
            .unwrap_or(0);
        if needed >= self.pushed && !self.ended {
            return Ok(None);
        }
        let last = self.pushed - 1;
        let mut out = Frame::new(self.assemble)?;
        for part in &parts {
            let pics: Vec<(Pic, f64)> = part
                .sources
                .iter()
                .map(|&(p, w)| (p.at(p.frame().min(last)), w))
                .collect();
            let picture = match pics[..] {
                [(a, _)] => self.picture(a)?,
                // Clamped at the end of the source.
                [(a, _), (b, _)] if a == b => self.picture(a)?,
                [(a, _), (b, alpha)] => {
                    let (pa, pb) = (self.picture(a)?, self.picture(b)?);
                    let fwd = match &self.vectors {
                        Some((key, v)) if *key == (a, b) => v.clone(),
                        _ => {
                            let v = estimate(pa.plane(0), pb.plane(0), self.search_range);
                            self.vectors = Some(((a, b), v.clone()));
                            v
                        }
                    };
                    interpolate(&pa, &pb, &fwd, alpha as f32)
                }
                _ => unreachable!("a part has one or two source pictures"),
            };
            let rows = part.parity.map_or(Rows::All, Rows::Field);
            let scaler = &self
                .place
                .iter()
                .find(|(r, _)| *r == rows)
                .expect("a scaler for every output part")
                .1;
            for p in 0..FrameFormat::PLANES {
                scaler.run(picture.plane(p), out.plane_mut(p), 1.0, false);
            }
        }
        self.popped += 1;

        // Drop the frames no later output frame needs.
        let next_min = self
            .timing
            .parts(m + 1)
            .iter()
            .flat_map(|part| part.sources.iter().map(|s| s.0.frame()))
            .min()
            .unwrap_or(0)
            .min(last);
        while self.base < next_min {
            self.frames.pop_front();
            self.base += 1;
            let base = self.base;
            self.pictures.retain(|(p, _)| p.frame() >= base);
        }
        self.decimate.run(&out).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::signal::{ColorModel, Range};

    fn sd(height: u32, rate: Rational, par: Rational) -> FrameFormat {
        FrameFormat {
            width: 720,
            height,
            color_model: ColorModel::YCbCr,
            subsampling: Subsampling::S422,
            siting: ChromaSiting::Left,
            bit_depth: 8,
            range: Range::Limited,
            colorimetry: if height == 576 {
                Colorimetry::Bt601_625
            } else {
                Colorimetry::Bt601_525
            },
            scan: Scan::Interlaced(if height == 576 {
                FieldOrder::Tff
            } else {
                FieldOrder::Bff
            }),
            frame_rate: rate,
            par,
        }
    }

    #[test]
    fn output_formats() {
        let pal = sd(576, Rational::integer(25), Rational::new(12, 11));
        let ntsc = output_format(&pal, Target::Auto).unwrap();
        assert_eq!(
            ntsc.to_string(),
            "720×480 Y'CbCr 4:2:2 8-bit limited BT.601-525 29.97i BFF PAR 10:11"
        );
        let back = output_format(&ntsc, Target::Auto).unwrap();
        assert_eq!(back, pal);
        // Anamorphic 16:9 stays 16:9.
        let wide = sd(576, Rational::integer(25), Rational::new(16, 11));
        assert_eq!(
            output_format(&wide, Target::Auto).unwrap().par,
            Rational::new(40, 33)
        );
        // 486 lines go to 576; HD keeps its size; 50p goes to 59.94p.
        let tall = sd(486, Rational::NTSC_FRAME, Rational::new(10, 11));
        assert_eq!(output_format(&tall, Target::Auto).unwrap().height, 576);
        let hd = FrameFormat {
            width: 1920,
            height: 1080,
            colorimetry: Colorimetry::Bt709,
            scan: Scan::Progressive,
            frame_rate: Rational::integer(50),
            par: Rational::ONE,
            ..pal
        };
        let out = output_format(&hd, Target::Auto).unwrap();
        assert_eq!(
            (
                out.width,
                out.height,
                out.frame_rate,
                out.colorimetry,
                out.par
            ),
            (
                1920,
                1080,
                Rational::NTSC_FIELD,
                Colorimetry::Bt709,
                Rational::ONE
            )
        );
        // 24p has no family: the target must be set.
        let film = FrameFormat {
            frame_rate: Rational::integer(24),
            ..hd
        };
        assert!(output_format(&film, Target::Auto).is_err());
        assert_eq!(
            output_format(&film, Target::Hz50).unwrap().frame_rate,
            Rational::integer(25)
        );
    }
}
