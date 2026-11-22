//! `[RAW-DIGITAL]`: encoded bitstreams as stored on a medium.
//!
//! Damage is applied to these packets, in the medium's real unit (DIF block, TS packet, DVD
//! sector), before decoding. `mrvs-core` does not depend on FFmpeg, so codecs have their own ids.

use super::digital::FrameFormat;
use crate::Rational;

/// The codec of a raw bitstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CodecId {
    /// DV25 / DV50 / DVCPRO HD.
    DvVideo,
    Mpeg1Video,
    Mpeg2Video,
    /// MRVS's own generic intra-DCT codec (Digital Betacam, HDCAM, HDCAM SR).
    MrvsIntraDct,
}

/// The container the bitstream is normally carried in, used when writing it out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContainerHint {
    /// Raw DV DIF stream (`.dv`).
    Dv,
    /// MPEG program stream (`.vob`, `.mpg`).
    MpegPs,
    /// A Video CD's MPEG-1 system stream in 2324-byte sectors (`.mpg`).
    Vcd,
    /// A Super Video CD's MPEG-2 program stream in 2324-byte sectors (`.mpg`).
    Svcd,
    /// MPEG transport stream (`.m2t`).
    MpegTs,
    Mxf,
    /// Elementary stream (`.m2v`, …).
    Es,
}

/// Describes a raw stream.
#[derive(Debug, Clone, PartialEq)]
pub struct RawStreamInfo {
    pub codec: CodecId,
    pub container: ContainerHint,
    /// The format as coded (raster, subsampling, bit depth, scan, rate).
    pub coded_format: FrameFormat,
    /// Nominal bitrate in bits per second, if the format has one.
    pub bitrate: Option<u64>,
    /// Codec-specific setup data (for example MPEG sequence headers), if any.
    pub extradata: Vec<u8>,
    /// Unit of `pts`, `dts` and `duration`.
    pub time_base: Rational,
}

/// One coded packet (usually one frame or field pair).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawPacket {
    pub data: Vec<u8>,
    pub pts: Option<i64>,
    pub dts: Option<i64>,
    pub duration: i64,
    /// Decodable on its own (an I-frame, or every DV frame).
    pub keyframe: bool,
}
