//! Pre-shrinking large sources on import by a whole factor.
//!
//! A source much larger than the target (8K into 576i) would otherwise be held as a full-size
//! float frame, and scaled from there. [`Shrinker`] resamples each picture by a whole factor
//! `k` as it is read, row by row, so the full-size float frame never exists; the converter then
//! scales the smaller picture the rest of the way, with the chosen kernel. The pre-shrink is a
//! Kaiser-windowed sinc lowpass, not a block average: flat up to half the shrunk picture's
//! Nyquist frequency (which is at least the target's), and stopping everything that would fold
//! below it, so it adds no alias the converter would keep. A whole `k` keeps the pixel aspect
//! ratio and so the picture's placement.

use mrvs_core::CoreError;
use mrvs_core::signal::{ColorModel, Frame, FrameFormat, Plane, Scan};
use rayon::prelude::*;

use super::aspect::itu_picture;
use super::chroma::{h_offset, v_offset};
use super::kernel::{Kernel, Scaling, Weights};

/// Stopband attenuation of the pre-shrink filter.
const ATTEN_DB: f64 = 60.0;
use super::vertical;

/// How much to shrink a `src` picture headed for a `dst` (width, height) raster before
/// converting it: `floor(min(W / 2w, H / 2h))`, so the shrunk picture keeps at least twice
/// the target's samples both ways, lowered until it divides the picture into a valid format.
/// 1 (no shrink) for interlaced sources, for nearest-neighbour scaling (whose hard look the
/// extra filter would change), and where the source or the result is an ITU SD raster (whose
/// nominal picture is narrower than its samples).
pub fn shrink_factor(src: &FrameFormat, dst: (u32, u32), scaling: Scaling) -> u32 {
    let (w, h) = dst;
    if src.scan != Scan::Progressive
        || scaling == Scaling::Nearest
        || w == 0
        || h == 0
        || itu_picture(src.width, src.height).is_some()
    {
        return 1;
    }
    let most = (src.width / (2 * w)).min(src.height / (2 * h));
    (2..=most)
        .rev()
        .find(|&k| {
            src.width.is_multiple_of(k)
                && src.height.is_multiple_of(k)
                && itu_picture(src.width / k, src.height / k).is_none()
                && shrunk(src, k).validate().is_ok()
        })
        .unwrap_or(1)
}

/// `src` with its size divided by `k`.
fn shrunk(src: &FrameFormat, k: u32) -> FrameFormat {
    FrameFormat {
        width: src.width / k,
        height: src.height / k,
        ..*src
    }
}

/// Shrinks pictures of one format by a whole factor as they are read.
#[derive(Debug, Clone)]
pub struct Shrinker {
    source: FrameFormat,
    output: FrameFormat,
    /// Horizontal and vertical weights per plane.
    weights: [(Weights, Weights); 3],
}

impl Shrinker {
    /// Shrinks pictures of `source` by `k` (see [`shrink_factor`]). Chroma keeps its siting
    /// relative to the shrunk luma grid.
    pub fn new(source: FrameFormat, k: u32) -> Result<Shrinker, CoreError> {
        let output = shrunk(&source, k.max(1));
        output.validate()?;
        if output.width * k != source.width || output.height * k != source.height {
            return Err(CoreError::InvalidFormat(format!(
                "{}×{} does not divide by {k}",
                source.width, source.height
            )));
        }
        let kf = f64::from(k);
        // In samples of each plane (the output's spacing is k of them in every plane): the
        // −6 dB point at the shrunk Nyquist frequency ½/k, passing up to ¼/k and stopping from
        // ¾/k, whose folds land at ¼/k and above, past the target's Nyquist frequency when the
        // shrunk plane has twice the target's samples (always for luma).
        let kernel = Kernel::lowpass(0.5 / kf, 0.5 / kf, ATTEN_DB);
        let weights = [0, 1, 2].map(|i| {
            let (sw, sh) = source.plane_dims(i);
            let (ow, oh) = output.plane_dims(i);
            let chroma = i > 0 && source.color_model == ColorModel::YCbCr;
            let (fh, fv) = if chroma {
                source.subsampling.factors()
            } else {
                (1, 1)
            };
            let (ho, vo) = if chroma {
                (
                    h_offset(source.siting, fh),
                    v_offset(source.siting, i, fv, None),
                )
            } else {
                (0.0, 0.0)
            };
            // Output sample j sits at luma position f·j + offset of the output; the output's
            // luma sample m covers the source's luma samples from m·k on, centred at
            // (m + ½)·k − ½. Back in source samples of this plane: (that − offset) / f.
            let pos = |f: u32, offset: f64| {
                let f = f64::from(f);
                move |j: usize| ((f * j as f64 + offset + 0.5) * kf - 0.5 - offset) / f
            };
            (
                Weights::new(sw as usize, ow as usize, pos(fh, ho), kernel, kf),
                Weights::new(sh as usize, oh as usize, pos(fv, vo), kernel, kf),
            )
        });
        Ok(Shrinker {
            source,
            output,
            weights,
        })
    }

    /// The format of the pictures [`Shrinker::run`] reads.
    pub fn source(&self) -> &FrameFormat {
        &self.source
    }

    /// The format of the shrunk frames.
    pub fn output(&self) -> &FrameFormat {
        &self.output
    }

    /// Shrinks one picture. `fill_row(plane, y, row)` writes the values of row `y` of source
    /// plane `plane` into `row` (as wide as that plane); rows are read in parallel, each once.
    pub fn run(&self, fill_row: impl Fn(usize, usize, &mut [f32]) + Sync) -> Frame {
        let mut frame = Frame::new(self.output).expect("validated in new");
        for (i, (hw, vw)) in self.weights.iter().enumerate() {
            let (sw, sh) = self.source.plane_dims(i);
            let ow = self.output.plane_dims(i).0;
            let mut across = Plane::new(ow, sh);
            across
                .data_mut()
                .par_chunks_mut(ow as usize)
                .enumerate()
                .for_each_init(
                    || vec![0.0f32; sw as usize],
                    |row, (y, out)| {
                        fill_row(i, y, row);
                        hw.apply(row, out);
                    },
                );
            vertical(&across, frame.plane_mut(i), vw, |r| r, Some);
        }
        frame
    }

    /// Shrinks a frame of the source format (for tests and callers that already hold one).
    pub fn shrink(&self, frame: &Frame) -> Frame {
        self.run(|i, y, row| row.copy_from_slice(frame.plane(i).row(y)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::digital::{Converter, Spec};
    use mrvs_core::Rational;
    use mrvs_core::signal::{ChromaSiting, Colorimetry, FieldOrder, Range, Subsampling};

    fn format(width: u32, height: u32, subsampling: Subsampling) -> FrameFormat {
        FrameFormat {
            width,
            height,
            color_model: ColorModel::YCbCr,
            subsampling,
            siting: ChromaSiting::Left,
            bit_depth: 10,
            range: Range::Limited,
            colorimetry: Colorimetry::Bt709,
            scan: Scan::Progressive,
            frame_rate: Rational::integer(60),
            par: Rational::integer(1),
        }
    }

    #[test]
    fn factors() {
        let s420 = Subsampling::S420;
        let bic = Scaling::Bicubic;
        let k = |w, h, dst| shrink_factor(&format(w, h, s420), dst, bic);
        assert_eq!(k(7680, 4320, (720, 576)), 3); // 2560×1440
        assert_eq!(k(7680, 4320, (1920, 1080)), 2); // 3840×2160
        assert_eq!(k(3840, 2160, (720, 576)), 1);
        assert_eq!(k(1920, 1080, (720, 576)), 1);
        assert_eq!(k(1280, 720, (320, 180)), 2);
        // 1440×1152 / 2 would be the ITU 720×576 raster; an ITU source isn't shrunk either.
        assert_eq!(k(1440, 1152, (360, 288)), 1);
        assert_eq!(k(720, 576, (180, 144)), 1);
        // 4:2:0 needs even sizes: 1500×900 / 3 = 500×300, but 1500×902 doesn't divide by 2 or 3
        // into even rows.
        assert_eq!(k(1500, 900, (240, 140)), 3);
        assert_eq!(k(1500, 902, (240, 140)), 1);
        // Interlaced sources and nearest-neighbour scaling keep their size.
        let mut interlaced = format(7680, 4320, s420);
        interlaced.scan = Scan::Interlaced(FieldOrder::Tff);
        assert_eq!(shrink_factor(&interlaced, (720, 576), bic), 1);
        let src = format(7680, 4320, s420);
        assert_eq!(shrink_factor(&src, (720, 576), Scaling::Nearest), 1);
    }

    fn fill(frame: &mut Frame, f: impl Fn(usize, f64, f64) -> f32) {
        let fmt = *frame.format();
        for i in 0..3 {
            let (fh, fv) = if i == 0 {
                (1, 1)
            } else {
                fmt.subsampling.factors()
            };
            let ho = if i == 0 {
                0.0
            } else {
                h_offset(fmt.siting, fh)
            };
            let vo = if i == 0 {
                0.0
            } else {
                v_offset(fmt.siting, i, fv, None)
            };
            let plane = frame.plane_mut(i);
            let w = plane.width() as usize;
            for (n, v) in plane.data_mut().iter_mut().enumerate() {
                // Where the sample sits in luma coordinates.
                let x = f64::from(fh) * (n % w) as f64 + ho;
                let y = f64::from(fv) * (n / w) as f64 + vo;
                *v = f(i, x, y);
            }
        }
    }

    #[test]
    fn flat_stays_flat() {
        let src = format(96, 48, Subsampling::S420);
        let mut frame = Frame::new(src).unwrap();
        fill(&mut frame, |i, _, _| [0.6, -0.2, 0.3][i]);
        let out = Shrinker::new(src, 3).unwrap().shrink(&frame);
        assert_eq!((out.format().width, out.format().height), (32, 16));
        for i in 0..3 {
            for &v in out.plane(i).data() {
                assert!((v - [0.6, -0.2, 0.3][i]).abs() < 1e-5, "plane {i}");
            }
        }
    }

    /// A ramp in luma coordinates stays the same ramp on the shrunk grid in every plane: chroma
    /// stays sited where it was relative to luma.
    #[test]
    fn chroma_keeps_its_siting() {
        for siting in [ChromaSiting::Left, ChromaSiting::Center] {
            for k in [2, 3] {
                let mut src = format(192, 96, Subsampling::S420);
                src.siting = siting;
                let ramp = |x: f64, y: f64| ((x + 0.5 * y) / 192.0) as f32;
                let mut frame = Frame::new(src).unwrap();
                fill(&mut frame, |_, x, y| ramp(x, y));
                let shrinker = Shrinker::new(src, k).unwrap();
                let out = shrinker.shrink(&frame);
                // Expected: the ramp at each output sample's position in source luma.
                let mut expected = Frame::new(*out.format()).unwrap();
                let kf = f64::from(k);
                fill(&mut expected, |_, x, y| {
                    ramp((x + 0.5) * kf - 0.5, (y + 0.5) * kf - 0.5)
                });
                for i in 0..3 {
                    let (w, h) = (
                        out.plane(i).width() as usize,
                        out.plane(i).height() as usize,
                    );
                    // Away from the edges, where the clamped taps bend the ramp.
                    for y in 5..h - 5 {
                        for x in 5..w - 5 {
                            let (a, b) = (out.plane(i).row(y)[x], expected.plane(i).row(y)[x]);
                            assert!(
                                (a - b).abs() < 1e-4,
                                "{siting:?} k={k} plane {i} ({x}, {y}): {a} vs {b}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// A zone plate converted to a quarter of its size, with and without a pre-shrink by 2:
    /// nearly the same picture, and no more aliasing where the plate is finer than the target
    /// can hold.
    #[test]
    fn zone_plate_matches_direct_conversion() {
        let (sw, sh) = (1280u32, 720u32);
        let src = format(sw, sh, Subsampling::S420);
        let mut frame = Frame::new(src).unwrap();
        // Frequency |r| / W cycles per sample: up to ½ at the edges.
        let plate = |x: f64, y: f64| {
            let (cx, cy) = (x - f64::from(sw) / 2.0, y - f64::from(sh) / 2.0);
            let phase = std::f64::consts::PI * (cx * cx + cy * cy) / f64::from(sw);
            (0.5 + 0.4 * phase.cos()) as f32
        };
        fill(&mut frame, |i, x, y| if i == 0 { plate(x, y) } else { 0.0 });
        let target = (320, 180);
        assert_eq!(shrink_factor(&src, target, Scaling::Bicubic), 2);
        let convert = |frame: Frame| {
            let mut spec = Spec::keep(frame.format());
            (spec.width, spec.height) = target;
            let mut conv = Converter::new(*frame.format(), &spec).unwrap();
            conv.push(frame).unwrap();
            conv.finish();
            conv.pop().unwrap().expect("one frame")
        };
        let direct = convert(frame.clone());
        let shrinker = Shrinker::new(src, 2).unwrap();
        let shrunk = convert(shrinker.shrink(&frame));
        let (a, b) = (direct.plane(0), shrunk.plane(0));
        let n = a.data().len() as f64;
        let rms = (a.data().iter().zip(b.data()))
            .map(|(&p, &q)| f64::from(p - q).powi(2))
            .sum::<f64>()
            / n;
        assert!(rms.sqrt() < 0.02, "RMS difference {}", rms.sqrt());
        // Where the plate is over 2.4× the target's Nyquist frequency (over 0.3 cycles per
        // source sample), the output should be mid-grey: whatever isn't is alias.
        let alias = |p: &Plane| {
            let (w, h) = (p.width() as usize, p.height() as usize);
            let mut sum = 0.0;
            for y in 0..h {
                for x in 0..w {
                    let (cx, cy) = (
                        (x as f64 + 0.5) * 4.0 - 640.0,
                        (y as f64 + 0.5) * 4.0 - 360.0,
                    );
                    if (cx * cx + cy * cy).sqrt() / f64::from(sw) > 0.3 {
                        sum += f64::from(p.row(y)[x] - 0.5).powi(2);
                    }
                }
            }
            sum
        };
        let (alias_direct, alias_shrunk) = (alias(a), alias(b));
        assert!(
            alias_shrunk <= alias_direct * 1.05,
            "alias energy {alias_shrunk} vs {alias_direct} without the pre-shrink"
        );
    }
}
