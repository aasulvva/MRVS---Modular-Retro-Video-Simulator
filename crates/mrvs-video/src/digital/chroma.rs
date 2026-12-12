//! Chroma subsampling: filtered decimation from 4:4:4 and interpolation back to 4:4:4.
//!
//! # Siting
//! Horizontally, chroma sample `j` sits on luma sample `j·h` (co-sited: [`ChromaSiting::Left`],
//! [`ChromaSiting::TopLeft`], DV) or centred between the luma samples it covers
//! ([`ChromaSiting::Center`]). Vertically, for 4:2:0 and 4:1:0:
//! - **progressive:** chroma row `i` sits between luma rows `2i` and `2i + 1` (Left, Center) or on
//!   row `2i` (TopLeft, DV);
//! - **interlaced:** each field is subsampled on its own. Between-line siting puts a field's
//!   chroma row `i` a quarter of the way from its luma row `2i` to `2i + 2` (top field) or three
//!   quarters (bottom field), as MPEG-2 does, so the woven frame keeps the progressive siting.
//!
//! DV 625-line 4:2:0 ([`ChromaSiting::DvPal420`], IEC 61834-2) is line-sequential: each field's
//! chroma row `i` carries Cb sampled on its luma row `2i` and Cr sampled on row `2i + 1`, both
//! co-sited horizontally. The two planes are therefore filtered with vertical offsets one
//! (field) line apart. Progressive frames labelled DV 625 follow the same rule on frame rows.
//!
//! # Filters
//! Decimation uses a Kaiser-windowed sinc lowpass with its −6 dB point at the subsampled
//! Nyquist frequency and a transition band of ±20% of it (60 dB), so the passband is flat to
//! 0.8 × Nyquist. Interpolation uses the same kind of filter at the chroma grid's Nyquist.

use mrvs_core::CoreError;
use mrvs_core::signal::{
    ChromaSiting, ColorModel, Frame, FrameFormat, Parity, Plane, Scan, Subsampling,
};

use super::kernel::{Kernel, Weights};
use super::{horizontal, vertical};

const ATTEN_DB: f64 = 60.0;

/// Where chroma sample 0 sits horizontally, in luma samples.
pub(crate) fn h_offset(siting: ChromaSiting, h: u32) -> f64 {
    match siting {
        ChromaSiting::Center => f64::from(h - 1) / 2.0,
        _ => 0.0,
    }
}

/// Where chroma row 0 of `plane` (1 = Cb, 2 = Cr) sits vertically, in luma rows of the frame
/// (`field: None`) or of a field.
pub(crate) fn v_offset(siting: ChromaSiting, plane: usize, v: u32, field: Option<Parity>) -> f64 {
    if v == 1 {
        return 0.0;
    }
    match siting {
        ChromaSiting::TopLeft => 0.0,
        // Line-sequential: Cb on the first line of each pair, Cr on the second.
        ChromaSiting::DvPal420 => {
            if plane == 2 {
                1.0
            } else {
                0.0
            }
        }
        ChromaSiting::Left | ChromaSiting::Center => match field {
            None => f64::from(v - 1) / 2.0,
            Some(Parity::Top) => f64::from(v - 1) / 4.0,
            Some(Parity::Bottom) => 3.0 * f64::from(v - 1) / 4.0,
        },
    }
}

/// The vertical passes of a chroma conversion: one table for progressive frames, or one per
/// field parity for interlaced frames.
#[derive(Debug, Clone)]
enum VerticalPlan {
    None,
    Frame(Weights),
    Fields([Weights; 2]),
}

impl VerticalPlan {
    fn run(&self, src: &Plane, dst: &mut Plane) {
        match self {
            VerticalPlan::None => *dst = src.clone(),
            VerticalPlan::Frame(w) => vertical(src, dst, w, |i| i, Some),
            VerticalPlan::Fields(ws) => {
                for (p, w) in ws.iter().enumerate() {
                    vertical(
                        src,
                        dst,
                        w,
                        |i| 2 * i + p,
                        |y| (y % 2 == p).then_some(y / 2),
                    );
                }
            }
        }
    }
}

fn parity(p: usize) -> Parity {
    if p == 0 { Parity::Top } else { Parity::Bottom }
}

/// Interpolates subsampled chroma to 4:4:4.
#[derive(Debug, Clone)]
pub struct Upsampler {
    from: FrameFormat,
    to: FrameFormat,
    h: Option<Weights>,
    /// The vertical passes for Cb and Cr.
    v: [VerticalPlan; 2],
}

impl Upsampler {
    pub fn new(from: FrameFormat) -> Upsampler {
        let to = FrameFormat {
            subsampling: Subsampling::S444,
            siting: ChromaSiting::Left,
            ..from
        };
        let (hf, vf) = from.subsampling.factors();
        let (cw, ch) = from.plane_dims(1);
        // An interpolation filter on the chroma grid: cutoff at its Nyquist, flat to 0.8 of it.
        let kernel = Kernel::lowpass(0.5, 0.2, ATTEN_DB);
        let h = (hf > 1 && from.color_model == ColorModel::YCbCr).then(|| {
            let off = h_offset(from.siting, hf);
            Weights::new(
                cw as usize,
                from.width as usize,
                |x| (x as f64 - off) / f64::from(hf),
                kernel,
                1.0,
            )
        });
        let v = [1, 2].map(|plane| {
            if vf == 1 {
                return VerticalPlan::None;
            }
            match from.scan {
                Scan::Progressive => {
                    let off = v_offset(from.siting, plane, vf, None);
                    VerticalPlan::Frame(Weights::new(
                        ch as usize,
                        from.height as usize,
                        |y| (y as f64 - off) / f64::from(vf),
                        kernel,
                        1.0,
                    ))
                }
                Scan::Interlaced(_) => VerticalPlan::Fields([0, 1].map(|p| {
                    let off = v_offset(from.siting, plane, vf, Some(parity(p)));
                    Weights::new(
                        ch as usize / 2,
                        from.height as usize / 2,
                        |r| (r as f64 - off) / f64::from(vf),
                        kernel,
                        1.0,
                    )
                })),
            }
        });
        Upsampler { from, to, h, v }
    }

    /// The 4:4:4 format it produces.
    pub fn output(&self) -> FrameFormat {
        self.to
    }

    pub fn run(&self, frame: &Frame) -> Result<Frame, CoreError> {
        debug_assert_eq!(frame.format(), &self.from);
        if self.from.subsampling == Subsampling::S444 {
            return Ok(frame.clone());
        }
        let mut out = Frame::new(self.to)?;
        *out.plane_mut(0) = frame.plane(0).clone();
        for p in 1..3 {
            let src = frame.plane(p);
            let wide = match &self.h {
                Some(w) => {
                    let mut wide = Plane::new(self.to.width, src.height());
                    horizontal(src, &mut wide, w);
                    wide
                }
                None => src.clone(),
            };
            self.v[p - 1].run(&wide, out.plane_mut(p));
        }
        Ok(out)
    }
}

/// Filters and decimates 4:4:4 chroma to a subsampled format.
#[derive(Debug, Clone)]
pub struct Decimator {
    from: FrameFormat,
    to: FrameFormat,
    h: Option<Weights>,
    /// The vertical passes for Cb and Cr.
    v: [VerticalPlan; 2],
}

impl Decimator {
    /// From a 4:4:4 Y'CbCr format to `subsampling` with `siting`.
    pub fn new(
        from: FrameFormat,
        subsampling: Subsampling,
        siting: ChromaSiting,
    ) -> Result<Decimator, CoreError> {
        debug_assert_eq!(from.subsampling, Subsampling::S444);
        let to = FrameFormat {
            subsampling,
            siting,
            ..from
        };
        to.validate()?;
        let (hf, vf) = subsampling.factors();
        let (cw, ch) = to.plane_dims(1);
        let lowpass = |f: u32| {
            let nyquist = 0.5 / f64::from(f);
            Kernel::lowpass(nyquist, 0.4 * nyquist, ATTEN_DB)
        };
        let h = (hf > 1).then(|| {
            let off = h_offset(siting, hf);
            Weights::new(
                from.width as usize,
                cw as usize,
                |j| j as f64 * f64::from(hf) + off,
                lowpass(hf),
                1.0,
            )
        });
        let v = [1, 2].map(|plane| {
            if vf == 1 {
                return VerticalPlan::None;
            }
            match from.scan {
                Scan::Progressive => {
                    let off = v_offset(siting, plane, vf, None);
                    VerticalPlan::Frame(Weights::new(
                        from.height as usize,
                        ch as usize,
                        |i| i as f64 * f64::from(vf) + off,
                        lowpass(vf),
                        1.0,
                    ))
                }
                Scan::Interlaced(_) => VerticalPlan::Fields([0, 1].map(|p| {
                    let off = v_offset(siting, plane, vf, Some(parity(p)));
                    Weights::new(
                        from.height as usize / 2,
                        ch as usize / 2,
                        |i| i as f64 * f64::from(vf) + off,
                        lowpass(vf),
                        1.0,
                    )
                })),
            }
        });
        Ok(Decimator { from, to, h, v })
    }

    pub fn output(&self) -> FrameFormat {
        self.to
    }

    pub fn run(&self, frame: &Frame) -> Result<Frame, CoreError> {
        debug_assert_eq!(frame.format(), &self.from);
        let mut out = Frame::new(self.to)?;
        if self.to.subsampling == Subsampling::S444 {
            // Only the siting label can differ.
            for p in 0..3 {
                *out.plane_mut(p) = frame.plane(p).clone();
            }
            return Ok(out);
        }
        *out.plane_mut(0) = frame.plane(0).clone();
        for p in 1..3 {
            let src = frame.plane(p);
            let narrow = match &self.h {
                Some(w) => {
                    let mut narrow = Plane::new(w.len() as u32, src.height());
                    horizontal(src, &mut narrow, w);
                    narrow
                }
                None => src.clone(),
            };
            self.v[p - 1].run(&narrow, out.plane_mut(p));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::Rational;
    use mrvs_core::signal::{Colorimetry, FieldOrder, Range};

    fn format(scan: Scan) -> FrameFormat {
        FrameFormat {
            width: 256,
            height: 128,
            color_model: ColorModel::YCbCr,
            subsampling: Subsampling::S444,
            siting: ChromaSiting::Left,
            bit_depth: 8,
            range: Range::Limited,
            colorimetry: Colorimetry::Bt601_625,
            scan,
            frame_rate: Rational::integer(25),
            par: Rational::ONE,
        }
    }

    /// The centre of mass of a plane's row (or column) profile.
    fn centroid(values: impl Iterator<Item = f32>) -> f64 {
        let (mut m, mut s) = (0.0, 0.0);
        for (i, v) in values.enumerate() {
            m += i as f64 * f64::from(v);
            s += f64::from(v);
        }
        m / s
    }

    #[test]
    fn decimated_chroma_keeps_an_impulse_at_its_place() {
        // A narrow Gaussian at luma x = 120 on a flat field: after decimation its centroid in
        // luma units must still be 120, whatever the siting.
        let mut f = Frame::new(format(Scan::Progressive)).unwrap();
        for y in 0..128 {
            for (x, v) in f.plane_mut(1).row_mut(y).iter_mut().enumerate() {
                *v = (-((x as f32 - 120.0) / 3.0).powi(2)).exp() * 0.3;
            }
        }
        for siting in [ChromaSiting::Left, ChromaSiting::Center] {
            for sub in [Subsampling::S422, Subsampling::S411] {
                let d = Decimator::new(*f.format(), sub, siting).unwrap();
                let out = d.run(&f).unwrap();
                let (h, _) = sub.factors();
                let c = centroid(out.plane(1).row(5).iter().copied());
                let luma = c * f64::from(h) + h_offset(siting, h);
                assert!((luma - 120.0).abs() < 0.01, "{siting:?} {sub:?}: {luma}");
            }
        }
    }

    #[test]
    fn interlaced_420_keeps_the_fields_apart() {
        // Top-field rows carry +0.2 chroma, bottom-field rows −0.2.
        let mut f = Frame::new(format(Scan::Interlaced(FieldOrder::Tff))).unwrap();
        for y in 0..128 {
            let v = if y % 2 == 0 { 0.2 } else { -0.2 };
            f.plane_mut(1).row_mut(y).fill(v);
        }
        let d = Decimator::new(*f.format(), Subsampling::S420, ChromaSiting::Left).unwrap();
        let sub = d.run(&f).unwrap();
        for y in 0..sub.plane(1).height() as usize {
            let want = if y % 2 == 0 { 0.2 } else { -0.2 };
            assert!(sub.plane(1).row(y).iter().all(|v| (v - want).abs() < 1e-6));
        }
        let up = Upsampler::new(*sub.format()).run(&sub).unwrap();
        assert_eq!(up.plane(1).height(), 128);
        for y in 0..128 {
            let want = if y % 2 == 0 { 0.2 } else { -0.2 };
            assert!(
                up.plane(1).row(y).iter().all(|v| (v - want).abs() < 1e-6),
                "{y}"
            );
        }
    }

    #[test]
    fn progressive_420_vertical_siting_round_trips_a_ramp() {
        // A vertical chroma ramp survives 4:2:0 and back (away from the edges) for each siting.
        let mut f = Frame::new(format(Scan::Progressive)).unwrap();
        for y in 0..128 {
            f.plane_mut(2).row_mut(y).fill(0.003 * y as f32 - 0.2);
        }
        for siting in [ChromaSiting::Left, ChromaSiting::TopLeft] {
            let d = Decimator::new(*f.format(), Subsampling::S420, siting).unwrap();
            let up = Upsampler::new(d.output()).run(&d.run(&f).unwrap()).unwrap();
            for y in 48..80 {
                let want = 0.003 * y as f32 - 0.2;
                let got = up.plane(2).row(y)[10];
                assert!(
                    (got - want).abs() < 2e-4,
                    "{siting:?} row {y}: {got} vs {want}"
                );
            }
        }
    }

    #[test]
    fn dv_625_chroma_is_line_sequential() {
        // A ramp over each field's rows, the same in both planes: per field, Cb row i is
        // sampled on field row 2i and Cr on row 2i + 1, and both come back where they were.
        let ramp = |r: usize| 0.004 * r as f32 - 0.12;
        let mut f = Frame::new(format(Scan::Interlaced(FieldOrder::Bff))).unwrap();
        for y in 0..128 {
            for p in 1..3 {
                f.plane_mut(p).row_mut(y).fill(ramp(y / 2));
            }
        }
        let d = Decimator::new(*f.format(), Subsampling::S420, ChromaSiting::DvPal420).unwrap();
        let sub = d.run(&f).unwrap();
        for row in 8..24 {
            for field in 0..2 {
                let y = 2 * row + field;
                let cb = sub.plane(1).row(y)[10];
                let cr = sub.plane(2).row(y)[10];
                assert!((cb - ramp(2 * row)).abs() < 2e-4, "Cb {y}: {cb}");
                assert!((cr - ramp(2 * row + 1)).abs() < 2e-4, "Cr {y}: {cr}");
            }
        }
        let up = Upsampler::new(d.output()).run(&sub).unwrap();
        for y in 32..96 {
            for p in 1..3 {
                let got = up.plane(p).row(y)[10];
                assert!((got - ramp(y / 2)).abs() < 2e-4, "plane {p} row {y}: {got}");
            }
        }
    }

    #[test]
    fn rgb_cannot_be_subsampled() {
        let rgb = FrameFormat {
            color_model: ColorModel::Rgb,
            ..format(Scan::Progressive)
        };
        assert!(Decimator::new(rgb, Subsampling::S422, ChromaSiting::Left).is_err());
    }
}
