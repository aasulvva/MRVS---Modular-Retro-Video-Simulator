//! The three signal types that flow between modules (SPEC §1).

pub mod analog;
pub mod digital;
pub mod raw;

use std::fmt;

pub use analog::{AnalogField, AnalogFormat, SignalForm, SyncType};
pub use digital::{
    ChromaSiting, ColorModel, Colorimetry, Field, FieldOrder, FieldView, Frame, FrameFormat,
    Parity, Plane, PlaneKind, Range, Scan, Subsampling,
};
pub use raw::{CodecId, ContainerHint, RawPacket, RawStreamInfo};

/// The kind of signal a module port carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignalKind {
    /// Uncompressed frames.
    Digital,
    /// A sampled analog waveform.
    Analog,
    /// An encoded bitstream.
    RawDigital,
}

impl fmt::Display for SignalKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SignalKind::Digital => "[DIGITAL]",
            SignalKind::Analog => "[ANALOG]",
            SignalKind::RawDigital => "[RAW-DIGITAL]",
        })
    }
}
