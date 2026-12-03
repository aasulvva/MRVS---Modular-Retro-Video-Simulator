//! Super Video CD (IEC 62107): MPEG-2 Main Profile at Main Level on a CD's Mode 2 Form 2
//! sectors.
//!
//! - 480 × 576 at 25 frames/s (625) or 480 × 480 at 29.97 (525): ⅔ of BT.601's 720 samples
//!   (9 MHz), interlaced or progressive, 4:2:0, 4:3 or 16:9. Under the ITU convention the
//!   nominal picture is ⅔ of 704 too, so the pixels are 18:11 (625) or 15:11 (525) for 4:3.
//! - Film on 525 at 23.976 frames/s with soft 2:3 pulldown, as on DVD.
//! - Video at up to 2.6 Mbit/s (FFmpeg's `-target svcd`: 2.04 average, 2.516 peak) through
//!   DVD's 1.8 Mbit (224 KiB) VBV buffer.
//! - GOPs as FFmpeg's target makes them: 15 pictures (625) or 18 (525), at most 30 or 36
//!   fields.

use mrvs_core::signal::{ChromaSiting, ColorModel, FrameFormat, Range, Scan, Subsampling};
use mrvs_video::digital::aspect::{ASPECT_4_3, ASPECT_16_9, ParConvention, par_for};

use crate::formats::dvd::{Coding, DvdStandard, VBV_BITS};
use crate::mpeg::check::{Limits, Syntax};
use crate::mpeg::es::MP_AT_ML;

/// The coded width.
pub const WIDTH: u32 = 480;
/// The video bit rate's ceiling, bit/s.
pub const MAX_VIDEO_BITRATE: u64 = 2_600_000;
/// FFmpeg's `-target svcd` rates, bit/s.
pub const TARGET_BITRATE: u64 = 2_040_000;
pub const TARGET_MAX_BITRATE: u64 = 2_516_000;

/// The usual GOP: 15 pictures (625) or 18 (525).
pub const fn usual_gop(standard: DvdStandard) -> u32 {
    match standard {
        DvdStandard::Ntsc => 18,
        DvdStandard::Pal => 15,
    }
}

/// The video stream's rules.
pub fn limits(standard: DvdStandard) -> Limits {
    Limits {
        syntax: Syntax::Mpeg2 {
            profile_level: MP_AT_ML,
            chroma_format: 1,
        },
        rasters: match standard {
            DvdStandard::Ntsc => &[(WIDTH, 480)],
            DvdStandard::Pal => &[(WIDTH, 576)],
        },
        frame_rate_codes: match standard {
            DvdStandard::Ntsc => &[4],
            DvdStandard::Pal => &[3],
        },
        aspects: &[2, 3],
        wide_widths: &[WIDTH],
        vbv_bits: VBV_BITS,
        max_bitrate: MAX_VIDEO_BITRATE,
        max_gop_fields: standard.max_gop_fields(),
        all_gops_closed: false,
    }
}

/// The coded format: 480 samples a line on `standard`, 4:3 or (`wide`) 16:9.
pub fn native(standard: DvdStandard, wide: bool, coding: Coding) -> FrameFormat {
    let height = standard.height();
    let aspect = if wide { ASPECT_16_9 } else { ASPECT_4_3 };
    let (scan, frame_rate) = match coding {
        Coding::Film => (Scan::Progressive, mrvs_core::Rational::new(24000, 1001)),
        Coding::Progressive => (Scan::Progressive, standard.frame_rate()),
        Coding::Interlaced(order) => (Scan::Interlaced(order), standard.frame_rate()),
    };
    FrameFormat {
        width: WIDTH,
        height,
        color_model: ColorModel::YCbCr,
        subsampling: Subsampling::S420,
        siting: ChromaSiting::Left,
        bit_depth: 8,
        range: Range::Limited,
        colorimetry: standard.colorimetry(),
        scan,
        frame_rate,
        par: par_for(WIDTH, height, aspect, ParConvention::Itu),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::Rational;
    use mrvs_core::signal::FieldOrder;

    #[test]
    fn native_formats_are_480_wide() {
        for standard in [DvdStandard::Ntsc, DvdStandard::Pal] {
            for coding in [
                Coding::Interlaced(FieldOrder::Tff),
                Coding::Interlaced(FieldOrder::Bff),
                Coding::Progressive,
            ] {
                let f = native(standard, false, coding);
                f.validate().unwrap();
                assert!(limits(standard).rasters.contains(&(f.width, f.height)));
            }
        }
        let p = |s, wide| native(s, wide, Coding::Progressive).par;
        assert_eq!(p(DvdStandard::Pal, false), Rational::new(18, 11));
        assert_eq!(p(DvdStandard::Ntsc, false), Rational::new(15, 11));
        assert_eq!(p(DvdStandard::Pal, true), Rational::new(24, 11));
        assert_eq!(p(DvdStandard::Ntsc, true), Rational::new(20, 11));
    }
}
