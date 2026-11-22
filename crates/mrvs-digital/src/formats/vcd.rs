//! Video CD 2.0 (the White Book, IEC 62107's MPEG-1 part): MPEG-1 video (ISO/IEC 11172-2) on a
//! CD's Mode 2 Form 2 sectors.
//!
//! - SIF: 352 × 288 at 25 frames/s (625) or 352 × 240 at 29.97 (525) or 23.976 (film),
//!   progressive, 4:2:0 with the chroma between the luma samples, 4:3.
//! - Video at a constant 1,150,000 bit/s through a 40 KiB VBV buffer: with 224 kbit/s MP2
//!   audio, the CD's 75 sectors a second (1,411,200 bit/s) full.
//! - GOPs as FFmpeg's `-target vcd` makes them: 15 pictures (625) or 18 (525), so at most
//!   30 or 36 fields.
//! - The `pel_aspect_ratio` of a 4:3 BT.601 picture: code 8 (0.9157) on 625, 12 (1.0950) on
//!   525. FFmpeg's reference streams leave the constrained-parameters flag clear, so it isn't
//!   required; the MPEG engine sets it.

use mrvs_core::Rational;
use mrvs_core::signal::{ChromaSiting, ColorModel, FrameFormat, Range, Scan, Subsampling};
use mrvs_video::digital::aspect::{ASPECT_4_3, ParConvention, par_for};

use crate::formats::dvd::DvdStandard;
use crate::mpeg::check::{Limits, Syntax};

/// The video bit rate, bit/s (constant).
pub const BITRATE: u64 = 1_150_000;
/// The VBV buffer, bits (20 × 16 384: 40 KiB).
pub const VBV_BITS: u64 = 327_680;
/// The usual GOP: 15 pictures (625) or 18 (525).
pub const fn usual_gop(standard: DvdStandard) -> u32 {
    match standard {
        DvdStandard::Ntsc => 18,
        DvdStandard::Pal => 15,
    }
}

/// The SIF raster's height.
pub const fn height(standard: DvdStandard) -> u32 {
    standard.height() / 2
}

/// The video stream's rules.
pub fn limits(standard: DvdStandard) -> Limits {
    Limits {
        syntax: Syntax::Mpeg1,
        rasters: match standard {
            DvdStandard::Ntsc => &[(352, 240)],
            DvdStandard::Pal => &[(352, 288)],
        },
        frame_rate_codes: match standard {
            // 29.97, or 23.976 for film.
            DvdStandard::Ntsc => &[4, 1],
            DvdStandard::Pal => &[3],
        },
        aspects: match standard {
            DvdStandard::Ntsc => &[12],
            DvdStandard::Pal => &[8],
        },
        wide_widths: &[],
        vbv_bits: VBV_BITS,
        max_bitrate: BITRATE,
        max_gop_fields: standard.max_gop_fields(),
        all_gops_closed: false,
    }
}

/// The coded format: SIF on `standard`, at 23.976 frames/s for `film` (525 only).
pub fn native(standard: DvdStandard, film: bool) -> FrameFormat {
    let width = 352;
    let height = height(standard);
    FrameFormat {
        width,
        height,
        color_model: ColorModel::YCbCr,
        subsampling: Subsampling::S420,
        // MPEG-1 sites chroma between the luma samples, both ways.
        siting: ChromaSiting::Center,
        bit_depth: 8,
        range: Range::Limited,
        colorimetry: standard.colorimetry(),
        scan: Scan::Progressive,
        frame_rate: if film && standard == DvdStandard::Ntsc {
            Rational::new(24000, 1001)
        } else {
            standard.frame_rate()
        },
        par: par_for(width, height, ASPECT_4_3, ParConvention::Itu),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_formats_are_sif() {
        for standard in [DvdStandard::Ntsc, DvdStandard::Pal] {
            for film in [false, true] {
                let f = native(standard, film);
                f.validate().unwrap();
                assert!(limits(standard).rasters.contains(&(f.width, f.height)));
            }
        }
        let pal = native(DvdStandard::Pal, true);
        assert_eq!((pal.height, pal.frame_rate), (288, Rational::integer(25)));
        assert_eq!(pal.par, Rational::new(12, 11));
        let ntsc = native(DvdStandard::Ntsc, false);
        assert_eq!((ntsc.height, ntsc.par), (240, Rational::new(10, 11)));
        let film = native(DvdStandard::Ntsc, true);
        assert_eq!(film.frame_rate, Rational::new(24000, 1001));
    }
}
