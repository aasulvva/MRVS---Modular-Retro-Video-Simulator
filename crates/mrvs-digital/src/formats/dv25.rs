//! DV25: the 25 Mbit/s consumer DV bitstream of miniDV, Digital8 and DVCAM (IEC 61834).
//!
//! A frame is 10 (525/59.94) or 12 (625/50) DIF sequences, one per helical track, each recorded
//! by one of two heads in turn. 525 is 720×480 4:1:1, 625 is 720×576 4:2:0 with DV's
//! line-sequential chroma, both BT.601, interlaced bottom field first.

use mrvs_core::Rational;
use mrvs_core::signal::{
    ChromaSiting, ColorModel, Colorimetry, FieldOrder, FrameFormat, Range, Scan, Subsampling,
};
use mrvs_video::digital::aspect::{ASPECT_4_3, ASPECT_16_9, ParConvention, par_for};

/// A DV line system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DvSystem {
    /// 525 lines, 29.97 frames/s, 4:1:1.
    Sys525,
    /// 625 lines, 25 frames/s, 4:2:0.
    Sys625,
}

impl DvSystem {
    /// The system for a frame rate: 25 and 50 Hz material is 625-line, everything else 525.
    pub fn for_rate(rate: Rational) -> DvSystem {
        let r = rate.to_f64();
        if (r - 25.0).abs() < 0.01 || (r - 50.0).abs() < 0.01 {
            DvSystem::Sys625
        } else {
            DvSystem::Sys525
        }
    }

    pub const fn lines(self) -> u32 {
        match self {
            DvSystem::Sys525 => 525,
            DvSystem::Sys625 => 625,
        }
    }

    /// Picture rows.
    pub const fn height(self) -> u32 {
        match self {
            DvSystem::Sys525 => 480,
            DvSystem::Sys625 => 576,
        }
    }

    /// DIF sequences (tracks) per frame.
    pub const fn sequences(self) -> usize {
        match self {
            DvSystem::Sys525 => 10,
            DvSystem::Sys625 => 12,
        }
    }

    /// Bytes in one DIF frame.
    pub const fn frame_bytes(self) -> usize {
        self.sequences() * crate::dv::dif::SEQUENCE_BYTES
    }

    pub const fn frame_rate(self) -> Rational {
        match self {
            DvSystem::Sys525 => Rational::NTSC_FRAME,
            DvSystem::Sys625 => Rational::integer(25),
        }
    }

    /// The native frame format, 4:3 or (`wide`) 16:9.
    pub fn format(self, wide: bool) -> FrameFormat {
        let aspect = if wide { ASPECT_16_9 } else { ASPECT_4_3 };
        let (subsampling, siting, colorimetry) = match self {
            DvSystem::Sys525 => (
                Subsampling::S411,
                ChromaSiting::Left,
                Colorimetry::Bt601_525,
            ),
            DvSystem::Sys625 => (
                Subsampling::S420,
                ChromaSiting::DvPal420,
                Colorimetry::Bt601_625,
            ),
        };
        FrameFormat {
            width: 720,
            height: self.height(),
            color_model: ColorModel::YCbCr,
            subsampling,
            siting,
            bit_depth: 8,
            range: Range::Limited,
            colorimetry,
            scan: Scan::Interlaced(FieldOrder::Bff),
            frame_rate: self.frame_rate(),
            par: par_for(720, self.height(), aspect, ParConvention::Itu),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_formats_are_valid() {
        for system in [DvSystem::Sys525, DvSystem::Sys625] {
            for wide in [false, true] {
                system.format(wide).validate().unwrap();
            }
        }
        assert_eq!(DvSystem::Sys525.format(false).par, Rational::new(10, 11));
        assert_eq!(DvSystem::Sys625.format(true).par, Rational::new(16, 11));
        assert_eq!(DvSystem::Sys525.frame_bytes(), 120_000);
        assert_eq!(DvSystem::Sys625.frame_bytes(), 144_000);
        assert_eq!(DvSystem::for_rate(Rational::integer(50)), DvSystem::Sys625);
        assert_eq!(
            DvSystem::for_rate(Rational::new(24000, 1001)),
            DvSystem::Sys525
        );
    }
}
