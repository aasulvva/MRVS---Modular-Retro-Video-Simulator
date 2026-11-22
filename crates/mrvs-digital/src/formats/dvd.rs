//! DVD-Video: MPEG-2 Main Profile at Main Level, 4:2:0, BT.601 (the DVD-Video Book, ISO/IEC
//! 13818-2).
//!
//! - Rasters: 720, 704 or 352 samples by 480 or 576 lines, interlaced (or progressive frames),
//!   and 352 × 240 / 288 progressive (one field's worth: SIF).
//! - Video at up to 9.8 Mbit/s within a 10.08 Mbit/s program stream, through a 1.8 Mbit VBV
//!   buffer (224 KiB).
//! - GOPs of at most 36 fields (525) or 30 (625): 18 or 15 frame pictures, fewer with 2:3
//!   pulldown's repeated fields. Usually 15 or 12 pictures with two B-pictures between
//!   references, closed at cell boundaries.
//! - 4:3, or 16:9 (anamorphic) at 720 and 704 only.

use mrvs_core::Rational;
use mrvs_core::signal::{
    ChromaSiting, ColorModel, Colorimetry, FieldOrder, FrameFormat, Range, Scan, Subsampling,
};
use mrvs_video::digital::aspect::{ASPECT_4_3, ASPECT_16_9, ParConvention, par_for};

use crate::mpeg::check::{Limits, Syntax};
use crate::mpeg::es::MP_AT_ML;

/// The video bit rate's ceiling, bit/s.
pub const MAX_VIDEO_BITRATE: u64 = 9_800_000;
/// The program stream's mux rate, bit/s.
pub const MUX_RATE: u64 = 10_080_000;
/// The VBV buffer, bits (112 × 16 384).
pub const VBV_BITS: u64 = 1_835_008;
/// A sector, bytes.
pub const SECTOR_BYTES: usize = 2048;

/// A DVD's video standard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DvdStandard {
    /// 525/59.94: 480 lines, 29.97 frames/s.
    Ntsc,
    /// 625/50: 576 lines, 25 frames/s.
    Pal,
}

impl DvdStandard {
    /// The standard for a frame rate: 25 and 50 Hz material is PAL, everything else NTSC.
    pub fn for_rate(rate: Rational) -> DvdStandard {
        let r = rate.to_f64();
        if (r - 25.0).abs() < 0.01 || (r - 50.0).abs() < 0.01 {
            DvdStandard::Pal
        } else {
            DvdStandard::Ntsc
        }
    }

    /// Full-height picture rows.
    pub const fn height(self) -> u32 {
        match self {
            DvdStandard::Ntsc => 480,
            DvdStandard::Pal => 576,
        }
    }

    pub const fn frame_rate(self) -> Rational {
        match self {
            DvdStandard::Ntsc => Rational::NTSC_FRAME,
            DvdStandard::Pal => Rational::integer(25),
        }
    }

    pub const fn frame_rate_code(self) -> u8 {
        match self {
            DvdStandard::Ntsc => 4,
            DvdStandard::Pal => 3,
        }
    }

    pub const fn colorimetry(self) -> Colorimetry {
        match self {
            DvdStandard::Ntsc => Colorimetry::Bt601_525,
            DvdStandard::Pal => Colorimetry::Bt601_625,
        }
    }

    /// The longest GOP, in fields.
    pub const fn max_gop_fields(self) -> u32 {
        match self {
            DvdStandard::Ntsc => 36,
            DvdStandard::Pal => 30,
        }
    }

    /// The usual GOP: 15 pictures (525) or 12 (625).
    pub const fn usual_gop(self) -> u32 {
        match self {
            DvdStandard::Ntsc => 15,
            DvdStandard::Pal => 12,
        }
    }

    /// `video_format` of the sequence display extension (1 PAL, 2 NTSC).
    pub const fn video_format(self) -> u8 {
        match self {
            DvdStandard::Ntsc => 2,
            DvdStandard::Pal => 1,
        }
    }

    /// The video stream's rules.
    pub fn limits(self) -> Limits {
        Limits {
            rasters: match self {
                DvdStandard::Ntsc => &[(720, 480), (704, 480), (352, 480), (352, 240)],
                DvdStandard::Pal => &[(720, 576), (704, 576), (352, 576), (352, 288)],
            },
            frame_rate_codes: match self {
                DvdStandard::Ntsc => &[4],
                DvdStandard::Pal => &[3],
            },
            aspects: &[2, 3],
            wide_widths: &[720, 704],
            syntax: Syntax::Mpeg2 {
                profile_level: MP_AT_ML,
                chroma_format: 1,
            },
            vbv_bits: VBV_BITS,
            max_bitrate: MAX_VIDEO_BITRATE,
            max_gop_fields: self.max_gop_fields(),
            all_gops_closed: false,
        }
    }
}

/// A DVD raster's width and height.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Resolution {
    /// 720 × 480 / 576: full D1.
    #[default]
    Full,
    /// 704 × 480 / 576: the nominal picture alone.
    Cropped,
    /// 352 × 480 / 576: half D1 (recorders' LP and EP).
    Half,
    /// 352 × 240 / 288, progressive: SIF (recorders' SLP).
    Sif,
}

impl Resolution {
    pub const fn width(self) -> u32 {
        match self {
            Resolution::Full => 720,
            Resolution::Cropped => 704,
            Resolution::Half | Resolution::Sif => 352,
        }
    }

    pub const fn height(self, standard: DvdStandard) -> u32 {
        match self {
            Resolution::Sif => standard.height() / 2,
            _ => standard.height(),
        }
    }

    /// Whether DVD-Video allows 16:9 here (720 and 704 only).
    pub const fn allows_wide(self) -> bool {
        matches!(self, Resolution::Full | Resolution::Cropped)
    }
}

/// How the pictures are coded, from the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Coding {
    /// Interlaced frames in this field order.
    Interlaced(FieldOrder),
    /// Progressive frames at the standard's rate.
    Progressive,
    /// 23.976 frames/s film with soft 2:3 pulldown (525 only).
    Film,
}

/// The coded format: `standard` at `resolution`, 4:3 or (`wide`) 16:9.
pub fn native(
    standard: DvdStandard,
    resolution: Resolution,
    wide: bool,
    coding: Coding,
) -> FrameFormat {
    let width = resolution.width();
    let height = resolution.height(standard);
    let aspect = if wide { ASPECT_16_9 } else { ASPECT_4_3 };
    let (scan, frame_rate) = match (resolution, coding) {
        (_, Coding::Film) => (Scan::Progressive, Rational::new(24000, 1001)),
        (Resolution::Sif, _) | (_, Coding::Progressive) => {
            (Scan::Progressive, standard.frame_rate())
        }
        (_, Coding::Interlaced(order)) => (Scan::Interlaced(order), standard.frame_rate()),
    };
    FrameFormat {
        width,
        height,
        color_model: ColorModel::YCbCr,
        subsampling: Subsampling::S420,
        siting: ChromaSiting::Left,
        bit_depth: 8,
        range: Range::Limited,
        colorimetry: standard.colorimetry(),
        scan,
        frame_rate,
        par: par_for(width, height, aspect, ParConvention::Itu),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_formats_are_valid() {
        for standard in [DvdStandard::Ntsc, DvdStandard::Pal] {
            for resolution in [
                Resolution::Full,
                Resolution::Cropped,
                Resolution::Half,
                Resolution::Sif,
            ] {
                for coding in [
                    Coding::Interlaced(FieldOrder::Tff),
                    Coding::Interlaced(FieldOrder::Bff),
                    Coding::Progressive,
                ] {
                    let f = native(standard, resolution, false, coding);
                    f.validate().unwrap();
                    assert!(standard.limits().rasters.contains(&(f.width, f.height)));
                }
            }
        }
        let n = |r, w| native(DvdStandard::Ntsc, r, w, Coding::Progressive).par;
        assert_eq!(n(Resolution::Full, false), Rational::new(10, 11));
        assert_eq!(n(Resolution::Cropped, false), Rational::new(10, 11));
        assert_eq!(n(Resolution::Full, true), Rational::new(40, 33));
        assert_eq!(n(Resolution::Half, false), Rational::new(20, 11));
        assert_eq!(n(Resolution::Sif, false), Rational::new(10, 11));
        let film = native(DvdStandard::Ntsc, Resolution::Full, false, Coding::Film);
        assert_eq!(
            (film.scan, film.frame_rate),
            (Scan::Progressive, Rational::new(24000, 1001))
        );
        let sif = native(
            DvdStandard::Pal,
            Resolution::Sif,
            false,
            Coding::Interlaced(FieldOrder::Tff),
        );
        assert_eq!((sif.height, sif.scan), (288, Scan::Progressive));
        assert_eq!(
            DvdStandard::for_rate(Rational::integer(25)),
            DvdStandard::Pal
        );
        assert_eq!(
            DvdStandard::for_rate(Rational::new(24000, 1001)),
            DvdStandard::Ntsc
        );
    }
}
