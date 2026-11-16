//! Pixel-exact cropping and padding: part of the input frame, placed in a bigger or smaller
//! frame with black around it.
//!
//! Samples are copied, never resampled, so every edge must fall on whole chroma samples:
//! horizontal crops and pads are multiples of the horizontal chroma factor, vertical ones of the
//! vertical factor (twice that on interlaced material, whose chroma rows belong to alternate
//! fields). On interlaced 4:4:4, 4:2:2, 4:1:1 and 3:1:1 the picture may move by an odd number of
//! rows: the fields then swap parity, so the field order label flips to keep them in time order,
//! as it does when a real frame is shifted by one line.

use mrvs_core::CoreError;
use mrvs_core::signal::{FieldOrder, Frame, FrameFormat, Scan};

/// What to cut off and what to add, each as (left, right, top, bottom) in pixels. The crop
/// applies first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CropPad {
    pub crop: [u32; 4],
    pub pad: [u32; 4],
}

/// The largest frame side a crop and pad may make.
const MAX_SIDE: i64 = 16384;

impl CropPad {
    /// Whether it changes nothing.
    pub fn is_identity(&self) -> bool {
        *self == CropPad::default()
    }

    /// How many rows the picture moves down (negative: up).
    fn shift(&self) -> i64 {
        i64::from(self.pad[2]) - i64::from(self.crop[2])
    }

    /// The output format for `input`, after checking that every edge falls on whole chroma
    /// samples and that something is left.
    pub fn output(&self, input: &FrameFormat) -> Result<FrameFormat, CoreError> {
        let [cl, cr, ct, cb] = self.crop.map(i64::from);
        let [pl, pr, pt, pb] = self.pad.map(i64::from);
        let (w, h) = (i64::from(input.width), i64::from(input.height));
        if cl + cr >= w || ct + cb >= h {
            return Err(CoreError::Incompatible(format!(
                "cropping {cl} + {cr} across and {ct} + {cb} down leaves nothing of {input}"
            )));
        }
        let (step_x, step_y) = alignment(input);
        let names = ["left", "right", "top", "bottom"];
        for (what, values) in [("crop", self.crop), ("pad", self.pad)] {
            for (i, &n) in values.iter().enumerate() {
                let step = if i < 2 { step_x } else { step_y };
                if n % step != 0 {
                    return Err(CoreError::Incompatible(format!(
                        "the {} {what} of {n} isn't a multiple of {step}: {input} is cropped \
                         and padded in steps of {step_x} pixels across and {step_y} rows down, \
                         so its chroma samples stay whole",
                        names[i]
                    )));
                }
            }
        }
        let (ow, oh) = (w - cl - cr + pl + pr, h - ct - cb + pt + pb);
        if ow > MAX_SIDE || oh > MAX_SIDE {
            return Err(CoreError::Incompatible(format!(
                "a {ow}×{oh} frame is too large"
            )));
        }
        let scan = match input.scan {
            Scan::Interlaced(order) if self.shift().rem_euclid(2) == 1 => {
                Scan::Interlaced(match order {
                    FieldOrder::Tff => FieldOrder::Bff,
                    FieldOrder::Bff => FieldOrder::Tff,
                })
            }
            scan => scan,
        };
        let out = FrameFormat {
            width: ow as u32,
            height: oh as u32,
            scan,
            ..*input
        };
        out.validate()?;
        Ok(out)
    }

    /// Crops and pads `frame` into a frame of format `output` (from [`CropPad::output`]).
    pub fn apply(&self, frame: &Frame, output: FrameFormat) -> Result<Frame, CoreError> {
        let mut out = Frame::new(output)?;
        let input = frame.format();
        let [cl, cr, ct, cb] = self.crop;
        let [pl, _, pt, _] = self.pad;
        for p in 0..FrameFormat::PLANES {
            let (pw, ph) = input.plane_dims(p);
            let (fx, fy) = (input.width / pw, input.height / ph);
            let src = frame.plane(p);
            let dst = out.plane_mut(p);
            let (x0, x1) = ((cl / fx) as usize, ((input.width - cr) / fx) as usize);
            let (y0, y1) = ((ct / fy) as usize, ((input.height - cb) / fy) as usize);
            let (dx, dy) = ((pl / fx) as usize, (pt / fy) as usize);
            for y in y0..y1 {
                dst.row_mut(dy + y - y0)[dx..dx + x1 - x0].copy_from_slice(&src.row(y)[x0..x1]);
            }
        }
        Ok(out)
    }
}

/// The steps crops and pads move in on `format`: (across, down).
pub fn alignment(format: &FrameFormat) -> (u32, u32) {
    let (h, v) = format.subsampling.factors();
    let down = match format.scan {
        Scan::Progressive => v,
        // Odd shifts swap the fields, which is fine while each field's chroma rows are its own.
        Scan::Interlaced(_) if v == 1 => 1,
        Scan::Interlaced(_) => 2 * v,
    };
    (h, down)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::Rational;
    use mrvs_core::signal::{ChromaSiting, ColorModel, Colorimetry, Range, Subsampling};

    fn format(width: u32, height: u32, subsampling: Subsampling, scan: Scan) -> FrameFormat {
        FrameFormat {
            width,
            height,
            color_model: ColorModel::YCbCr,
            subsampling,
            siting: ChromaSiting::Left,
            bit_depth: 8,
            range: Range::Limited,
            colorimetry: Colorimetry::Bt601_625,
            scan,
            frame_rate: Rational::integer(25),
            par: Rational::new(12, 11),
        }
    }

    /// Every sample is `plane·10000 + row·100 + column`.
    fn numbered(f: FrameFormat) -> Frame {
        let mut frame = Frame::new(f).unwrap();
        for p in 0..3 {
            let plane = frame.plane_mut(p);
            for y in 0..plane.height() as usize {
                for (x, v) in plane.row_mut(y).iter_mut().enumerate() {
                    *v = (p * 10000 + y * 100 + x) as f32;
                }
            }
        }
        frame
    }

    #[test]
    fn crop_then_pad_copies_exactly() {
        let f = format(16, 8, Subsampling::S422, Scan::Progressive);
        let c = CropPad {
            crop: [4, 2, 1, 3],
            pad: [2, 0, 0, 2],
        };
        let out_fmt = c.output(&f).unwrap();
        assert_eq!((out_fmt.width, out_fmt.height), (12, 6));
        let out = c.apply(&numbered(f), out_fmt).unwrap();
        let y = out.plane(0);
        // Two black columns on the left, then input column 4 onwards, from row 1.
        assert_eq!(&y.row(0)[..4], &[0.0, 0.0, 104.0, 105.0]);
        assert_eq!(y.row(3)[11], 413.0);
        // Two rows of padding at the bottom.
        assert!(y.row(4).iter().all(|&v| v == 0.0));
        assert!(y.row(5).iter().all(|&v| v == 0.0));
        // Chroma moves by half as many columns.
        assert_eq!(&out.plane(1).row(0)[..3], &[0.0, 10102.0, 10103.0]);
    }

    #[test]
    fn misaligned_crops_are_refused() {
        let f = format(16, 16, Subsampling::S420, Scan::Interlaced(FieldOrder::Tff));
        assert_eq!(alignment(&f), (2, 4));
        let odd = CropPad {
            crop: [1, 1, 0, 0],
            ..CropPad::default()
        };
        let err = odd.output(&f).unwrap_err().to_string();
        assert!(err.contains("multiple of 2"), "{err}");
        let two_rows = CropPad {
            crop: [0, 0, 2, 2],
            ..CropPad::default()
        };
        assert!(two_rows.output(&f).is_err());
        let four_rows = CropPad {
            crop: [0, 0, 4, 4],
            ..CropPad::default()
        };
        assert!(four_rows.output(&f).is_ok());
    }

    #[test]
    fn an_odd_shift_swaps_the_field_order() {
        let f = format(8, 8, Subsampling::S422, Scan::Interlaced(FieldOrder::Tff));
        let c = CropPad {
            crop: [0, 0, 1, 1],
            ..CropPad::default()
        };
        assert_eq!(
            c.output(&f).unwrap().scan,
            Scan::Interlaced(FieldOrder::Bff)
        );
        // An even shift keeps it; so does cropping and padding one row each at the top.
        for c in [
            CropPad {
                crop: [0, 0, 2, 0],
                pad: [0, 0, 0, 2],
            },
            CropPad {
                crop: [0, 0, 1, 0],
                pad: [0, 0, 1, 0],
            },
        ] {
            assert_eq!(c.output(&f).unwrap().scan, f.scan, "{c:?}");
        }
        // An odd height is refused for interlaced material.
        let c = CropPad {
            crop: [0, 0, 1, 0],
            ..CropPad::default()
        };
        assert!(c.output(&f).is_err());
    }

    #[test]
    fn nothing_left_is_refused() {
        let f = format(8, 8, Subsampling::S444, Scan::Progressive);
        let c = CropPad {
            crop: [4, 4, 0, 0],
            ..CropPad::default()
        };
        assert!(c.output(&f).is_err());
        assert!(CropPad::default().is_identity());
    }
}
