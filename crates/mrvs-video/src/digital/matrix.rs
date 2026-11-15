//! Colour model and colorimetry conversion on 4:4:4 frames.
//!
//! BT.601 ↔ BT.709 conversion changes the **matrix only** (Y'CbCr → R'G'B' with one set of luma
//! coefficients, back with the other). The primaries are not converted: the R'G'B' values are
//! kept as they are, as broadcast up- and down-converters did. Between BT.601-525 and BT.601-625
//! nothing changes but the label.

use mrvs_core::signal::{ColorModel, Colorimetry, Frame, FrameFormat, Subsampling};
use rayon::prelude::*;

use crate::colour::Matrix;

/// Whether converting between these needs any arithmetic.
pub fn needs_conversion(from: (ColorModel, Colorimetry), to: (ColorModel, Colorimetry)) -> bool {
    match (from.0, to.0) {
        (ColorModel::Rgb, ColorModel::Rgb) => false,
        (ColorModel::YCbCr, ColorModel::YCbCr) => {
            from.1.luma_coefficients() != to.1.luma_coefficients()
        }
        _ => true,
    }
}

/// Converts a 4:4:4 frame to `model` and `colorimetry`, keeping everything else.
pub fn convert(frame: &Frame, model: ColorModel, colorimetry: Colorimetry) -> Frame {
    let from = *frame.format();
    debug_assert_eq!(from.subsampling, Subsampling::S444);
    let to = FrameFormat {
        color_model: model,
        colorimetry,
        ..from
    };
    let mut out = frame
        .clone()
        .with_format(to)
        .expect("4:4:4 planes fit any 4:4:4 format");
    if !needs_conversion((from.color_model, from.colorimetry), (model, colorimetry)) {
        return out;
    }
    let (m_in, m_out) = (Matrix::of(from.colorimetry), Matrix::of(colorimetry));
    let pixel = |v: [f64; 3]| -> [f64; 3] {
        let rgb = match from.color_model {
            ColorModel::Rgb => v,
            ColorModel::YCbCr => m_in.to_rgb(v),
        };
        match model {
            ColorModel::Rgb => rgb,
            ColorModel::YCbCr => m_out.to_ypbpr(rgb),
        }
    };
    let width = from.width as usize;
    let [a, b, c] = out.planes_mut();
    a.data_mut()
        .par_chunks_mut(width)
        .zip(b.data_mut().par_chunks_mut(width))
        .zip(c.data_mut().par_chunks_mut(width))
        .for_each(|((a, b), c)| {
            for x in 0..width {
                let v = pixel([f64::from(a[x]), f64::from(b[x]), f64::from(c[x])]);
                a[x] = v[0] as f32;
                b[x] = v[1] as f32;
                c[x] = v[2] as f32;
            }
        });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::Rational;
    use mrvs_core::signal::{ChromaSiting, Range, Scan};

    fn frame(model: ColorModel, colorimetry: Colorimetry, v: [f32; 3]) -> Frame {
        let mut f = Frame::new(FrameFormat {
            width: 4,
            height: 2,
            color_model: model,
            subsampling: Subsampling::S444,
            siting: ChromaSiting::Left,
            bit_depth: 8,
            range: Range::Limited,
            colorimetry,
            scan: Scan::Progressive,
            frame_rate: Rational::integer(25),
            par: Rational::ONE,
        })
        .unwrap();
        for (p, &v) in v.iter().enumerate() {
            f.plane_mut(p).data_mut().fill(v);
        }
        f
    }

    fn value(f: &Frame) -> [f32; 3] {
        [0, 1, 2].map(|p| f.plane(p).data()[0])
    }

    #[test]
    fn bt601_to_709_round_trips() {
        let f = frame(ColorModel::YCbCr, Colorimetry::Bt601_625, [0.6, -0.2, 0.3]);
        let hd = convert(&f, ColorModel::YCbCr, Colorimetry::Bt709);
        assert_ne!(value(&hd), value(&f));
        let back = convert(&hd, ColorModel::YCbCr, Colorimetry::Bt601_625);
        for (a, b) in value(&back).iter().zip(value(&f)) {
            assert!((a - b).abs() < 1e-6);
        }
    }

    #[test]
    fn yellow_lands_on_its_709_values() {
        // 75% yellow: R' = G' = 0.75, B' = 0.
        let rgb = frame(ColorModel::Rgb, Colorimetry::Bt601_625, [0.75, 0.75, 0.0]);
        let sd = convert(&rgb, ColorModel::YCbCr, Colorimetry::Bt601_625);
        let hd = convert(&sd, ColorModel::YCbCr, Colorimetry::Bt709);
        let want = Matrix::BT709.to_ypbpr([0.75, 0.75, 0.0]);
        for (a, b) in value(&hd).iter().zip(want) {
            assert!((f64::from(*a) - b).abs() < 1e-6);
        }
    }

    #[test]
    fn same_matrix_is_a_relabel() {
        assert!(!needs_conversion(
            (ColorModel::YCbCr, Colorimetry::Bt601_525),
            (ColorModel::YCbCr, Colorimetry::Bt601_625)
        ));
        let f = frame(ColorModel::YCbCr, Colorimetry::Bt601_525, [0.3, 0.1, -0.1]);
        let g = convert(&f, ColorModel::YCbCr, Colorimetry::Bt601_625);
        assert_eq!(value(&g), value(&f));
        assert_eq!(g.format().colorimetry, Colorimetry::Bt601_625);
    }
}
