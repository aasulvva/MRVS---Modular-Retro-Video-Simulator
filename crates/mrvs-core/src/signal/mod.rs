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

/// One unit of a signal: a frame, a field (or progressive analog frame), or a coded packet.
#[derive(Debug, Clone, PartialEq)]
pub enum Signal {
    Digital(Frame),
    Analog(AnalogField),
    RawDigital(RawPacket),
}

impl Signal {
    pub fn kind(&self) -> SignalKind {
        match self {
            Signal::Digital(_) => SignalKind::Digital,
            Signal::Analog(_) => SignalKind::Analog,
            Signal::RawDigital(_) => SignalKind::RawDigital,
        }
    }

    /// The format of this unit, where the unit carries it. Raw packets don't (their format is the
    /// stream's [`RawStreamInfo`]), so this is `None` for them.
    pub fn format(&self) -> Option<SignalFormat> {
        match self {
            Signal::Digital(frame) => Some(SignalFormat::Digital(*frame.format())),
            Signal::Analog(field) => Some(SignalFormat::Analog(*field.format())),
            Signal::RawDigital(_) => None,
        }
    }
}

/// The format of a stream on a port, negotiated when a pipeline is built.
#[derive(Debug, Clone, PartialEq)]
pub enum SignalFormat {
    Digital(FrameFormat),
    Analog(AnalogFormat),
    RawDigital(RawStreamInfo),
}

impl SignalFormat {
    pub fn kind(&self) -> SignalKind {
        match self {
            SignalFormat::Digital(_) => SignalKind::Digital,
            SignalFormat::Analog(_) => SignalKind::Analog,
            SignalFormat::RawDigital(_) => SignalKind::RawDigital,
        }
    }
}
