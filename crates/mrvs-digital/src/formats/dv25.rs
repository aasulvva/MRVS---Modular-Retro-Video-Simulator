//! The DV family's bitstreams: DV25 (IEC 61834: miniDV, Digital8, DVCAM), DVCPRO (SMPTE 314M,
//! 25 Mbit/s 4:1:1) and DVCPRO50 (SMPTE 314M, 50 Mbit/s 4:2:2).
//!
//! A frame is one or more *channels* of 10 (525/59.94) or 12 (625/50) DIF sequences each, one
//! sequence per helical track: DV25 and DVCPRO have one channel, DVCPRO50 two, one after the
//! other in the DIF frame. DV25 is 720×480 4:1:1 or 720×576 4:2:0 with DV's line-sequential
//! chroma; DVCPRO is 4:1:1 on both systems; DVCPRO50 is 4:2:2. All are BT.601, interlaced bottom
//! field first.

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

    pub const fn frame_rate(self) -> Rational {
        match self {
            DvSystem::Sys525 => Rational::NTSC_FRAME,
            DvSystem::Sys625 => Rational::integer(25),
        }
    }
}

/// A DV bitstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DvKind {
    /// DV25 (IEC 61834): miniDV, Digital8, DVCAM. 4:1:1 on 525, 4:2:0 on 625.
    #[default]
    Dv25,
    /// DVCPRO (SMPTE 314M, D-7): 25 Mbit/s, 4:1:1 on both systems.
    Dvcpro25,
    /// DVCPRO50 (SMPTE 314M): 50 Mbit/s, 4:2:2, two channels.
    Dvcpro50,
}

/// A DV bitstream on a line system: what a frame looks like and how it's laid out on tape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DvProfile {
    pub kind: DvKind,
    pub system: DvSystem,
}

impl From<DvSystem> for DvProfile {
    /// DV25 on `system`.
    fn from(system: DvSystem) -> DvProfile {
        DvProfile {
            kind: DvKind::Dv25,
            system,
        }
    }
}

impl DvProfile {
    pub const fn new(kind: DvKind, system: DvSystem) -> DvProfile {
        DvProfile { kind, system }
    }

    /// Channels per frame: runs of [`DvSystem::sequences`] DIF sequences, one after the other.
    pub const fn channels(self) -> usize {
        match self.kind {
            DvKind::Dv25 | DvKind::Dvcpro25 => 1,
            DvKind::Dvcpro50 => 2,
        }
    }

    /// DIF sequences (tracks) per frame, over all channels.
    pub const fn tracks(self) -> usize {
        self.channels() * self.system.sequences()
    }

    /// Bytes in one DIF frame.
    pub const fn frame_bytes(self) -> usize {
        self.tracks() * crate::dv::dif::SEQUENCE_BYTES
    }

    /// The heads that record the tracks, in turn. The 25 Mbit/s formats have two, of opposite
    /// azimuth; DVCPRO50's tape runs twice as fast past heads in pairs, each pair writing two
    /// tracks at once, so we give it four.
    pub const fn heads(self) -> usize {
        match self.kind {
            DvKind::Dv25 | DvKind::Dvcpro25 => 2,
            DvKind::Dvcpro50 => 4,
        }
    }

    pub const fn frame_rate(self) -> Rational {
        self.system.frame_rate()
    }

    /// The native frame format, 4:3 or (`wide`) 16:9.
    pub fn format(self, wide: bool) -> FrameFormat {
        let aspect = if wide { ASPECT_16_9 } else { ASPECT_4_3 };
        let system = self.system;
        let colorimetry = match system {
            DvSystem::Sys525 => Colorimetry::Bt601_525,
            DvSystem::Sys625 => Colorimetry::Bt601_625,
        };
        let (subsampling, siting) = match (self.kind, system) {
            (DvKind::Dv25, DvSystem::Sys625) => (Subsampling::S420, ChromaSiting::DvPal420),
            (DvKind::Dv25 | DvKind::Dvcpro25, _) => (Subsampling::S411, ChromaSiting::Left),
            (DvKind::Dvcpro50, _) => (Subsampling::S422, ChromaSiting::Left),
        };
        FrameFormat {
            width: 720,
            height: system.height(),
            color_model: ColorModel::YCbCr,
            subsampling,
            siting,
            bit_depth: 8,
            range: Range::Limited,
            colorimetry,
            scan: Scan::Interlaced(FieldOrder::Bff),
            frame_rate: system.frame_rate(),
            par: par_for(720, system.height(), aspect, ParConvention::Itu),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KINDS: [DvKind; 3] = [DvKind::Dv25, DvKind::Dvcpro25, DvKind::Dvcpro50];

    #[test]
    fn native_formats_are_valid() {
        for kind in KINDS {
            for system in [DvSystem::Sys525, DvSystem::Sys625] {
                for wide in [false, true] {
                    DvProfile::new(kind, system)
                        .format(wide)
                        .validate()
                        .unwrap();
                }
            }
        }
        let dv = |system| DvProfile::from(system);
        assert_eq!(
            dv(DvSystem::Sys525).format(false).par,
            Rational::new(10, 11)
        );
        assert_eq!(dv(DvSystem::Sys625).format(true).par, Rational::new(16, 11));
        let bytes = |kind| {
            [DvSystem::Sys525, DvSystem::Sys625].map(|s| DvProfile::new(kind, s).frame_bytes())
        };
        assert_eq!(bytes(DvKind::Dv25), [120_000, 144_000]);
        assert_eq!(bytes(DvKind::Dvcpro25), [120_000, 144_000]);
        assert_eq!(bytes(DvKind::Dvcpro50), [240_000, 288_000]);
        let sub = |kind, system| DvProfile::new(kind, system).format(false).subsampling;
        assert_eq!(sub(DvKind::Dv25, DvSystem::Sys625), Subsampling::S420);
        assert_eq!(sub(DvKind::Dvcpro25, DvSystem::Sys625), Subsampling::S411);
        assert_eq!(sub(DvKind::Dvcpro50, DvSystem::Sys525), Subsampling::S422);
        assert_eq!(DvSystem::for_rate(Rational::integer(50)), DvSystem::Sys625);
        assert_eq!(
            DvSystem::for_rate(Rational::new(24000, 1001)),
            DvSystem::Sys525
        );
    }
}
