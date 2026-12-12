//! Aspect ratio: pixel aspect ratios for 4:3 and 16:9, and where a picture lands in another
//! raster (pad, crop, 14:9 or stretch).
//!
//! # Nominal picture
//! Under the ITU convention (BT.601 / SMPTE RP 187), a 720-sample SD line carries a 704-sample
//! picture with 8 samples of margin each side, so 4:3 at 525 lines is PAR 10:11. Under the
//! MPEG/DVD convention the whole 720 samples are the picture (PAR 8:9). Every other raster's
//! nominal picture is the whole frame.
//!
//! # Placement
//! A region of the source's nominal picture is chosen (all of it for pad, the target's shape for
//! crop, 14:9 in between) and fitted, aspect preserved, into the target's nominal picture. The
//! visible part of the target is then:
//! - on a target with margins (ITU SD), everything the source covers, margins included;
//! - otherwise exactly the fitted region, so an SD source's margins are dropped (704 → 1440 on
//!   HD).
//!
//! Target edges are rounded to whole pixels, and the source rectangle follows from them, so the
//! mapping stays exact.

use mrvs_core::Rational;

/// How a picture of one shape goes into a raster of another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Fit {
    /// Show all of it: letterbox or pillarbox.
    #[default]
    Pad,
    /// Fill the target: centre-cut (with a pan offset).
    Crop,
    /// The broadcast compromise: crop to 14:9, then pad.
    Pad14x9,
    /// Scale to fill, distorting the geometry.
    Stretch,
}

/// Which samples of an SD line the nominal aspect ratio refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ParConvention {
    /// BT.601: the picture is the middle 704 of 720 samples.
    #[default]
    Itu,
    /// MPEG/DVD: the picture is all 720 samples.
    Mpeg,
}

/// 4:3.
pub const ASPECT_4_3: Rational = Rational::new(4, 3);
/// 16:9.
pub const ASPECT_16_9: Rational = Rational::new(16, 9);

/// A rectangle in pixel units (edges, so a full 720×576 frame is `0, 0, 720, 576`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn full(width: u32, height: u32) -> Rect {
        Rect {
            x: 0.0,
            y: 0.0,
            w: f64::from(width),
            h: f64::from(height),
        }
    }
}

/// The nominal picture's width of an ITU raster, as a fraction: 704 of 720 samples, and of
/// Super Video CD's 480 (⅔ of 720, sampled at 9 MHz) the same ⅔: 1408/3.
pub(crate) fn itu_picture(width: u32, height: u32) -> Option<Rational> {
    if !matches!(height, 480 | 486 | 576) {
        return None;
    }
    match width {
        720 => Some(Rational::integer(704)),
        480 => Some(Rational::new(1408, 3)),
        _ => None,
    }
}

/// The nominal picture of a raster.
pub fn nominal(width: u32, height: u32, convention: ParConvention) -> Rect {
    match itu_picture(width, height).filter(|_| convention == ParConvention::Itu) {
        Some(w) => {
            let w = w.to_f64();
            Rect {
                x: (f64::from(width) - w) / 2.0,
                w,
                ..Rect::full(width, height)
            }
        }
        None => Rect::full(width, height),
    }
}

/// The pixel aspect ratio that makes a raster's nominal picture `aspect`.
pub fn par_for(width: u32, height: u32, aspect: Rational, convention: ParConvention) -> Rational {
    let picture = itu_picture(width, height)
        .filter(|_| convention == ParConvention::Itu)
        .unwrap_or(Rational::integer(i64::from(width)));
    Rational::new(
        aspect.num() * i64::from(height) * picture.den(),
        aspect.den() * picture.num(),
    )
}

/// The display aspect ratio of a raster's nominal picture.
pub fn aspect_of(width: u32, height: u32, par: Rational, convention: ParConvention) -> f64 {
    let n = nominal(width, height, convention);
    n.w * par.to_f64() / n.h
}

/// A raster's geometry: size and pixel aspect ratio.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geometry {
    pub width: u32,
    pub height: u32,
    pub par: Rational,
}

/// Where the source goes: `src` (in source pixels) maps onto `dst` (whole target pixels). Target
/// pixels outside `dst` are black.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub src: Rect,
    pub dst: Rect,
}

impl Placement {
    /// Whether this maps a raster onto an identical one, pixel for pixel.
    pub fn is_identity(&self, src: Geometry, dst: Geometry) -> bool {
        (src.width, src.height) == (dst.width, dst.height)
            && self.dst == Rect::full(dst.width, dst.height)
            && [
                (self.src.x, 0.0),
                (self.src.y, 0.0),
                (self.src.w, f64::from(src.width)),
                (self.src.h, f64::from(src.height)),
            ]
            .iter()
            .all(|(a, b)| (a - b).abs() < 1e-9)
    }
}

/// Places `src` into `dst`. `pan` (−1 … 1) moves a crop towards the left/top (−1) or the
/// right/bottom (+1) of the source.
pub fn place(
    src: Geometry,
    dst: Geometry,
    convention: ParConvention,
    fit: Fit,
    pan: f64,
) -> Placement {
    place_in(
        src,
        nominal(src.width, src.height, convention),
        dst,
        nominal(dst.width, dst.height, convention),
        fit,
        pan,
    )
}

/// [`place`] with explicit nominal pictures: `sn` in the source and `dn` in the target, in
/// their own pixels. `dn` may reach outside the target frame (an analog line whose picture is
/// wider than a DAC's pixels, say); what falls outside is cut off.
pub fn place_in(src: Geometry, sn: Rect, dst: Geometry, dn: Rect, fit: Fit, pan: f64) -> Placement {
    let (par_s, par_d) = (src.par.to_f64(), dst.par.to_f64());
    let r_s = sn.w * par_s / sn.h;
    let r_d = dn.w * par_d / dn.h;

    // The source region shown, and where it goes.
    let (region, target) = if fit == Fit::Stretch {
        (sn, dn)
    } else {
        let r_m = match fit {
            Fit::Pad => r_s,
            Fit::Crop => r_d,
            Fit::Pad14x9 => (14.0 / 9.0f64).clamp(r_s.min(r_d), r_s.max(r_d)),
            Fit::Stretch => unreachable!(),
        };
        let pan = pan.clamp(-1.0, 1.0);
        let region = if r_m < r_s {
            let w = sn.h * r_m / par_s;
            Rect {
                x: sn.x + (sn.w - w) / 2.0 * (1.0 + pan),
                w,
                ..sn
            }
        } else {
            let h = sn.w * par_s / r_m;
            Rect {
                y: sn.y + (sn.h - h) / 2.0 * (1.0 + pan),
                h,
                ..sn
            }
        };
        let target = if r_m >= r_d {
            let h = dn.w * par_d / r_m;
            Rect {
                y: dn.y + (dn.h - h) / 2.0,
                h,
                ..dn
            }
        } else {
            let w = dn.h * r_m / par_d;
            Rect {
                x: dn.x + (dn.w - w) / 2.0,
                w,
                ..dn
            }
        };
        (region, target)
    };
    let (sx, sy) = (target.w / region.w, target.h / region.h);
    let to_dst = |x: f64, y: f64| {
        (
            target.x + (x - region.x) * sx,
            target.y + (y - region.y) * sy,
        )
    };

    // What is visible.
    let frame = Rect::full(dst.width, dst.height);
    let visible = if dn == frame {
        target
    } else {
        let (x0, y0) = to_dst(0.0, 0.0);
        let (x1, y1) = to_dst(f64::from(src.width), f64::from(src.height));
        let (x0, y0) = (x0.max(0.0), y0.max(0.0));
        let (x1, y1) = (x1.min(frame.w), y1.min(frame.h));
        Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    };
    let round = |a: f64, max: f64| libm::round(a).clamp(0.0, max);
    let (x0, x1) = (
        round(visible.x, frame.w),
        round(visible.x + visible.w, frame.w),
    );
    let (y0, y1) = (
        round(visible.y, frame.h),
        round(visible.y + visible.h, frame.h),
    );
    let dst_rect = Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    };
    let src_rect = Rect {
        x: region.x + (dst_rect.x - target.x) / sx,
        y: region.y + (dst_rect.y - target.y) / sy,
        w: dst_rect.w / sx,
        h: dst_rect.h / sy,
    };
    Placement {
        src: src_rect,
        dst: dst_rect,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HD: Geometry = Geometry {
        width: 1920,
        height: 1080,
        par: Rational::ONE,
    };

    fn sd625(aspect: Rational, convention: ParConvention) -> Geometry {
        Geometry {
            width: 720,
            height: 576,
            par: par_for(720, 576, aspect, convention),
        }
    }

    fn close(a: Rect, b: [f64; 4]) -> bool {
        [a.x, a.y, a.w, a.h]
            .iter()
            .zip(b)
            .all(|(x, y)| (x - y).abs() < 1e-6)
    }

    #[test]
    fn pixel_aspect_ratios() {
        use ParConvention::{Itu, Mpeg};
        let cases = [
            (480, ASPECT_4_3, Itu, (10, 11)),
            (480, ASPECT_16_9, Itu, (40, 33)),
            (576, ASPECT_4_3, Itu, (12, 11)),
            (576, ASPECT_16_9, Itu, (16, 11)),
            (480, ASPECT_4_3, Mpeg, (8, 9)),
            (480, ASPECT_16_9, Mpeg, (32, 27)),
            (576, ASPECT_4_3, Mpeg, (16, 15)),
            (576, ASPECT_16_9, Mpeg, (64, 45)),
        ];
        for (h, aspect, convention, (n, d)) in cases {
            assert_eq!(par_for(720, h, aspect, convention), Rational::new(n, d));
        }
        assert_eq!(par_for(1920, 1080, ASPECT_16_9, Itu), Rational::ONE);
        assert_eq!(par_for(1440, 1080, ASPECT_16_9, Itu), Rational::new(4, 3));
        // Super Video CD's 480 samples: ⅔ of 720, so 3/2 of its pixel aspect.
        assert_eq!(par_for(480, 576, ASPECT_4_3, Itu), Rational::new(18, 11));
        assert_eq!(par_for(480, 480, ASPECT_4_3, Itu), Rational::new(15, 11));
        assert_eq!(par_for(480, 576, ASPECT_16_9, Itu), Rational::new(24, 11));
        assert_eq!(par_for(480, 576, ASPECT_4_3, Mpeg), Rational::new(8, 5));
        let n = nominal(480, 576, Itu);
        assert!((n.x - 16.0 / 3.0).abs() < 1e-9 && (n.w - 1408.0 / 3.0).abs() < 1e-9);
        assert!((aspect_of(480, 576, Rational::new(18, 11), Itu) - 4.0 / 3.0).abs() < 1e-9);
    }

    #[test]
    fn hd_into_4_3_sd() {
        let sd = sd625(ASPECT_4_3, ParConvention::Itu);
        let p = |fit| place(HD, sd, ParConvention::Itu, fit, 0.0);
        // Letterbox: 432 lines inside the 704-sample picture.
        assert!(
            close(p(Fit::Pad).dst, [8.0, 72.0, 704.0, 432.0]),
            "{:?}",
            p(Fit::Pad)
        );
        assert!(close(p(Fit::Pad).src, [0.0, 0.0, 1920.0, 1080.0]));
        // Centre-cut: fills the frame, margins included.
        let crop = p(Fit::Crop);
        assert!(close(crop.dst, [0.0, 0.0, 720.0, 576.0]));
        assert!((crop.src.x + crop.src.w / 2.0 - 960.0).abs() < 1e-6);
        assert!((crop.src.w - 720.0 * 1440.0 / 704.0).abs() < 1e-6);
        // 14:9: in between, 494 lines; the side margins carry picture.
        let mid = p(Fit::Pad14x9);
        assert_eq!(mid.dst.h, 494.0);
        assert_eq!(mid.dst.w, 720.0);
        assert!(mid.src.w < 1920.0 && mid.src.w > 1440.0);
        // Stretch fills the picture.
        assert!(close(p(Fit::Stretch).dst, [8.0, 0.0, 704.0, 576.0]));
    }

    #[test]
    fn sd_into_hd_pillarboxes_at_1440() {
        let sd = sd625(ASPECT_4_3, ParConvention::Itu);
        let p = place(sd, HD, ParConvention::Itu, Fit::Pad, 0.0);
        assert!(close(p.dst, [240.0, 0.0, 1440.0, 1080.0]), "{p:?}");
        assert!(close(p.src, [8.0, 0.0, 704.0, 576.0]));
        // MPEG convention: the whole 720 is the picture.
        let mpeg = sd625(ASPECT_4_3, ParConvention::Mpeg);
        let p = place(mpeg, HD, ParConvention::Mpeg, Fit::Pad, 0.0);
        assert!(close(p.src, [0.0, 0.0, 720.0, 576.0]));
        assert!(close(p.dst, [240.0, 0.0, 1440.0, 1080.0]));
    }

    #[test]
    fn same_shape_is_identity_and_keeps_margins() {
        let sd = sd625(ASPECT_4_3, ParConvention::Itu);
        let p = place(sd, sd, ParConvention::Itu, Fit::Pad, 0.0);
        let g = Geometry { ..sd };
        assert!(p.is_identity(g, g), "{p:?}");
        // 625 → 525, same aspect: the margins stay.
        let ntsc = Geometry {
            width: 720,
            height: 480,
            par: par_for(720, 480, ASPECT_4_3, ParConvention::Itu),
        };
        let p = place(sd, ntsc, ParConvention::Itu, Fit::Pad, 0.0);
        assert!(close(p.dst, [0.0, 0.0, 720.0, 480.0]), "{p:?}");
        assert!(close(p.src, [0.0, 0.0, 720.0, 576.0]));
    }

    #[test]
    fn anamorphic_and_pan() {
        // 16:9 HD into 16:9 anamorphic SD fills the picture.
        let wide = sd625(ASPECT_16_9, ParConvention::Itu);
        let p = place(HD, wide, ParConvention::Itu, Fit::Pad, 0.0);
        assert!(close(p.dst, [8.0, 0.0, 704.0, 576.0]), "{p:?}");
        // Panning a crop to the left starts it at the source's left edge.
        let sd = sd625(ASPECT_4_3, ParConvention::Mpeg);
        let p = place(HD, sd, ParConvention::Mpeg, Fit::Crop, -1.0);
        assert!(p.src.x.abs() < 1e-6, "{p:?}");
        assert!((p.src.w - 1440.0).abs() < 1e-6);
    }
}
