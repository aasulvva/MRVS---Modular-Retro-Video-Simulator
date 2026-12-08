//! HDV (IEC 61834-11): MPEG-2 Main Profile, 4:2:0, constant bit rate, in an MPEG transport
//! stream on DV tape. Two systems:
//!
//! - **HDV 1080** (Sony, Canon): 1440 × 1080 with 4:3 pixels (16:9), at 25 frames/s (50 Hz
//!   systems) or 29.97, High-1440 Level. Interlaced top field first; 25p and 30p as progressive
//!   segmented frames (an interlaced stream, each picture flagged progressive); 23.976 frames/s
//!   film on 59.94 with soft 2:3 pulldown flags, as Sony's 24A mode records it, or (Canon's 24F)
//!   with the 2:3 recorded into the fields as plain 59.94i. Video at 25 Mbit/s; GOPs of 15 pictures,
//!   two B-pictures between references, open.
//! - **HDV 720** (JVC): 1280 × 720 with square pixels, progressive at 23.976, 25, 29.97, 50 or
//!   59.94 frames/s; High-1440 Level, but High at 59.94 (over High-1440's 47 Msample/s). Video
//!   at 18.3 Mbit/s (about 19.4 for the whole transport stream); GOPs of 6 pictures with two
//!   B-pictures, closed.
//!
//! BT.709 colour throughout. The specification isn't public, so what secondary sources don't
//! settle is flagged where it is chosen: HDV 720's video rate, the open and closed GOPs and
//! 720p's 12-picture GOP at 50 and 59.94 frames/s are as reported of the cameras; the VBV
//! buffer is High-1440's ceiling, not a recorder's.

use mrvs_core::Rational;
use mrvs_core::signal::{
    ChromaSiting, ColorModel, Colorimetry, FieldOrder, FrameFormat, Range, Scan, Subsampling,
};

use crate::mpeg::check::{Limits, Syntax};
use crate::mpeg::es::{MP_AT_H14, MP_AT_HL};

/// HDV 1080's video rate, bit/s.
pub const BITRATE_1080: u64 = 25_000_000;
/// HDV 720's video rate, bit/s (reported: the specification isn't public).
pub const BITRATE_720: u64 = 18_300_000;
/// The VBV buffer: Main Profile at High-1440's ceiling, bits.
pub const VBV_BITS: u64 = 7_340_032;
/// High-1440 Level's ceiling on luma samples a second.
pub const H14_SAMPLE_RATE: u64 = 47_001_600;

/// The two HDV systems.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HdvSystem {
    /// 1440 × 1080, interlaced (or coded progressive), 25 Mbit/s.
    Hdv1080,
    /// 1280 × 720 progressive, 18.3 Mbit/s.
    Hdv720,
}

impl HdvSystem {
    /// The system for an input `height`: 720-line input goes on HDV 720, the rest on HDV 1080.
    pub const fn for_height(height: u32) -> HdvSystem {
        if height == 720 {
            HdvSystem::Hdv720
        } else {
            HdvSystem::Hdv1080
        }
    }

    pub const fn raster(self) -> (u32, u32) {
        match self {
            HdvSystem::Hdv1080 => (1440, 1080),
            HdvSystem::Hdv720 => (1280, 720),
        }
    }

    /// Pixel aspect ratio: 16:9 across the raster.
    pub const fn par(self) -> Rational {
        match self {
            HdvSystem::Hdv1080 => Rational::new(4, 3),
            HdvSystem::Hdv720 => Rational::new(1, 1),
        }
    }

    /// The constant video rate, bit/s.
    pub const fn bitrate(self) -> u64 {
        match self {
            HdvSystem::Hdv1080 => BITRATE_1080,
            HdvSystem::Hdv720 => BITRATE_720,
        }
    }

    /// The recorded frame rate for input at `rate`. HDV 1080: 25 frames/s for 25 and 50 Hz
    /// material, else 29.97 (where 23.976 frames/s film is flagged for pulldown). HDV 720: the nearest of 23.976, 25, 29.97, 50 and 59.94 within
    /// the input's family (24 and 30 as their 1000/1001 rates).
    pub fn frame_rate(self, rate: Rational) -> Rational {
        let r = rate.to_f64();
        let fifty = (r - 25.0).abs() < 0.01 || (r - 50.0).abs() < 0.01;
        match self {
            HdvSystem::Hdv1080 if fifty => Rational::integer(25),
            HdvSystem::Hdv1080 => Rational::NTSC_FRAME,
            HdvSystem::Hdv720 if fifty => {
                if r > 37.5 {
                    Rational::integer(50)
                } else {
                    Rational::integer(25)
                }
            }
            HdvSystem::Hdv720 if r > 45.0 => Rational::new(60000, 1001),
            HdvSystem::Hdv720 if r < 26.5 => Rational::new(24000, 1001),
            HdvSystem::Hdv720 => Rational::NTSC_FRAME,
        }
    }

    /// The usual GOP length (N) at `frame_rate`: 15 on HDV 1080 (12 for film, 30 fields with
    /// pulldown), 6 on HDV 720 (12 at 50 and 59.94 frames/s, reported, not from the
    /// specification).
    pub fn usual_gop(self, frame_rate: Rational, film: bool) -> u32 {
        match self {
            HdvSystem::Hdv1080 if film => 12,
            HdvSystem::Hdv1080 => 15,
            HdvSystem::Hdv720 if frame_rate.to_f64() > 45.0 => 12,
            HdvSystem::Hdv720 => 6,
        }
    }

    /// Whether every GOP is closed: HDV 720's are (for editing), HDV 1080's open (as reported).
    pub const fn closed_gops(self) -> bool {
        matches!(self, HdvSystem::Hdv720)
    }

    /// The longest GOP in displayed fields (two a progressive picture).
    pub const fn max_gop_fields(self) -> u32 {
        match self {
            HdvSystem::Hdv1080 => 30,
            HdvSystem::Hdv720 => 24,
        }
    }

    /// `profile_and_level_indication` at `frame_rate`: Main Profile at High-1440 Level, or at
    /// High Level where the coded raster (whole macroblocks) passes High-1440's sample rate,
    /// as HDV 720 at 59.94 frames/s does.
    pub fn profile_level(self, frame_rate: Rational) -> u8 {
        let (width, height) = self.raster();
        let samples = f64::from(width) * f64::from(height.next_multiple_of(16));
        if samples * frame_rate.to_f64() > H14_SAMPLE_RATE as f64 {
            MP_AT_HL
        } else {
            MP_AT_H14
        }
    }

    /// The video stream's rules at `frame_rate` (the coded rate: 23.976 for film).
    pub fn limits(self, frame_rate: Rational) -> Limits {
        Limits {
            syntax: Syntax::Mpeg2 {
                profile_level: self.profile_level(frame_rate),
                chroma_format: 1,
            },
            rasters: match self {
                HdvSystem::Hdv1080 => &[(1440, 1080)],
                HdvSystem::Hdv720 => &[(1280, 720)],
            },
            // 25 and 29.97 (film flagged at 29.97); 720 adds 23.976, 50 and 59.94.
            frame_rate_codes: match self {
                HdvSystem::Hdv1080 => &[3, 4],
                HdvSystem::Hdv720 => &[1, 3, 4, 6, 7],
            },
            aspects: &[3],
            wide_widths: match self {
                HdvSystem::Hdv1080 => &[1440],
                HdvSystem::Hdv720 => &[1280],
            },
            vbv_bits: VBV_BITS,
            max_bitrate: self.bitrate(),
            max_gop_fields: self.max_gop_fields(),
            all_gops_closed: self.closed_gops(),
        }
    }
}

/// How HDV 1080's pictures are coded, from the input. HDV 720 is always progressive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HdvCoding {
    /// Interlaced, top field first.
    Interlaced,
    /// Progressive at the system's frame rate: 25p and 30p (sent as progressive segmented
    /// frames), and every HDV 720 rate.
    Progressive,
    /// 23.976 frames/s film with soft 2:3 pulldown (HDV 1080 at 59.94 only).
    Film,
}

/// The coded format: `system` at `frame_rate` (from [`HdvSystem::frame_rate`]), coded as
/// `coding`.
pub fn native(system: HdvSystem, frame_rate: Rational, coding: HdvCoding) -> FrameFormat {
    let (width, height) = system.raster();
    let (scan, frame_rate) = match (system, coding) {
        (HdvSystem::Hdv1080, HdvCoding::Film) => (Scan::Progressive, Rational::new(24000, 1001)),
        (HdvSystem::Hdv1080, HdvCoding::Interlaced) => {
            (Scan::Interlaced(FieldOrder::Tff), frame_rate)
        }
        _ => (Scan::Progressive, frame_rate),
    };
    FrameFormat {
        width,
        height,
        color_model: ColorModel::YCbCr,
        subsampling: Subsampling::S420,
        siting: ChromaSiting::Left,
        bit_depth: 8,
        range: Range::Limited,
        colorimetry: Colorimetry::Bt709,
        scan,
        frame_rate,
        par: system.par(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_follow_the_input_s_family() {
        let r = |s: HdvSystem, n, d| s.frame_rate(Rational::new(n, d));
        assert_eq!(r(HdvSystem::Hdv1080, 50, 1), Rational::integer(25));
        assert_eq!(r(HdvSystem::Hdv1080, 24, 1), Rational::NTSC_FRAME);
        assert_eq!(r(HdvSystem::Hdv1080, 60000, 1001), Rational::NTSC_FRAME);
        assert_eq!(r(HdvSystem::Hdv720, 50, 1), Rational::integer(50));
        assert_eq!(r(HdvSystem::Hdv720, 25, 1), Rational::integer(25));
        assert_eq!(r(HdvSystem::Hdv720, 24, 1), Rational::new(24000, 1001));
        assert_eq!(r(HdvSystem::Hdv720, 30, 1), Rational::NTSC_FRAME);
        assert_eq!(r(HdvSystem::Hdv720, 60, 1), Rational::new(60000, 1001));
    }

    #[test]
    fn only_720_at_59_94_passes_high_1440() {
        let pl = |s: HdvSystem, r| s.profile_level(r);
        assert_eq!(pl(HdvSystem::Hdv1080, Rational::NTSC_FRAME), MP_AT_H14);
        assert_eq!(pl(HdvSystem::Hdv720, Rational::integer(50)), MP_AT_H14);
        assert_eq!(pl(HdvSystem::Hdv720, Rational::new(60000, 1001)), MP_AT_HL);
    }

    #[test]
    fn native_formats_are_16_9() {
        for system in [HdvSystem::Hdv1080, HdvSystem::Hdv720] {
            let f = native(system, Rational::integer(25), HdvCoding::Interlaced);
            f.validate().unwrap();
            let aspect = f64::from(f.width) * f.par.to_f64() / f64::from(f.height);
            assert!((aspect - 16.0 / 9.0).abs() < 1e-9);
            assert!(
                system
                    .limits(f.frame_rate)
                    .rasters
                    .contains(&(f.width, f.height))
            );
        }
        let hd720 = native(
            HdvSystem::Hdv720,
            Rational::integer(50),
            HdvCoding::Interlaced,
        );
        assert_eq!(hd720.scan, Scan::Progressive, "720 is always progressive");
        let film = native(HdvSystem::Hdv1080, Rational::NTSC_FRAME, HdvCoding::Film);
        assert_eq!(film.frame_rate, Rational::new(24000, 1001));
    }
}
