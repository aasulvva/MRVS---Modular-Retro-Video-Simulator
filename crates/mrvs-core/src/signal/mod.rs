//! The signal types that flow between modules (SPEC §1): video as `[DIGITAL-VIDEO]` frames,
//! `[ANALOG-VIDEO]` fields or `[RAW-VIDEO]` packets, and audio as `[ANALOG-AUDIO]` or
//! `[DIGITAL-AUDIO]` blocks.

pub mod analog;
pub mod audio;
pub mod digital;
pub mod raw;

use std::fmt;

use crate::Rational;

pub use analog::{AnalogField, AnalogFormat, Dropout, SignalForm, SyncType};
pub use audio::{
    Alignment, AnalogAudioFormat, AudioBlock, AudioClock, AudioFormat, ChannelLayout,
    DigitalAudioFormat, Recut,
};
pub use digital::{
    ChromaSiting, CodeMap, ColorModel, Colorimetry, Field, FieldOrder, FieldView, Frame,
    FrameFormat, Parity, Plane, PlaneKind, Range, Scan, Subsampling,
};
pub use raw::{CodecId, ContainerHint, RawPacket, RawStreamInfo};

/// The kind of signal a module port carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignalKind {
    /// Uncompressed frames.
    DigitalVideo,
    /// A sampled analog waveform.
    AnalogVideo,
    /// An encoded bitstream.
    RawVideo,
    /// PCM audio.
    DigitalAudio,
    /// An audio waveform, in volts.
    AnalogAudio,
}

impl SignalKind {
    /// Every kind, video first.
    pub const ALL: [SignalKind; 5] = [
        SignalKind::DigitalVideo,
        SignalKind::AnalogVideo,
        SignalKind::RawVideo,
        SignalKind::DigitalAudio,
        SignalKind::AnalogAudio,
    ];

    pub fn is_audio(self) -> bool {
        matches!(self, SignalKind::DigitalAudio | SignalKind::AnalogAudio)
    }
}

impl fmt::Display for SignalKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SignalKind::DigitalVideo => "[DIGITAL-VIDEO]",
            SignalKind::AnalogVideo => "[ANALOG-VIDEO]",
            SignalKind::RawVideo => "[RAW-VIDEO]",
            SignalKind::DigitalAudio => "[DIGITAL-AUDIO]",
            SignalKind::AnalogAudio => "[ANALOG-AUDIO]",
        })
    }
}

/// One unit of a signal: a frame, a field (or progressive analog frame), a coded packet, or the
/// block of audio that goes with one video unit.
#[derive(Debug, Clone, PartialEq)]
pub enum Signal {
    DigitalVideo(Frame),
    AnalogVideo(AnalogField),
    RawVideo(RawPacket),
    DigitalAudio(AudioBlock<DigitalAudioFormat>),
    AnalogAudio(AudioBlock<AnalogAudioFormat>),
}

impl Signal {
    pub fn kind(&self) -> SignalKind {
        match self {
            Signal::DigitalVideo(_) => SignalKind::DigitalVideo,
            Signal::AnalogVideo(_) => SignalKind::AnalogVideo,
            Signal::RawVideo(_) => SignalKind::RawVideo,
            Signal::DigitalAudio(_) => SignalKind::DigitalAudio,
            Signal::AnalogAudio(_) => SignalKind::AnalogAudio,
        }
    }

    /// The format of this unit, where the unit carries it. Raw packets don't (their format is the
    /// stream's [`RawStreamInfo`]), so this is `None` for them.
    pub fn format(&self) -> Option<SignalFormat> {
        match self {
            Signal::DigitalVideo(frame) => Some(SignalFormat::DigitalVideo(*frame.format())),
            Signal::AnalogVideo(field) => Some(SignalFormat::AnalogVideo(*field.format())),
            Signal::RawVideo(_) => None,
            Signal::DigitalAudio(block) => Some(SignalFormat::DigitalAudio(*block.format())),
            Signal::AnalogAudio(block) => Some(SignalFormat::AnalogAudio(*block.format())),
        }
    }
}

/// The format of a stream on a port, negotiated when a pipeline is built.
#[derive(Debug, Clone, PartialEq)]
pub enum SignalFormat {
    DigitalVideo(FrameFormat),
    AnalogVideo(AnalogFormat),
    RawVideo(RawStreamInfo),
    DigitalAudio(DigitalAudioFormat),
    AnalogAudio(AnalogAudioFormat),
}

/// A short description: the frame format for `[DIGITAL-VIDEO]`, the standard, system, form and
/// sample rate for `[ANALOG-VIDEO]`, the codec and coded format for `[RAW-VIDEO]`, the sample rate,
/// channels (and bits) and block rate for audio.
impl fmt::Display for SignalFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SignalFormat::DigitalVideo(format) => write!(f, "{} {format}", self.kind()),
            SignalFormat::AnalogVideo(format) => {
                write!(f, "{} {:?}", self.kind(), format.line_standard)?;
                if let Some(system) = format.color_system {
                    write!(f, " {system:?}")?;
                }
                let mhz = format.sample_rate.hz().to_f64() / 1e6;
                write!(f, " {:?} at {mhz:.3} MHz", format.form)
            }
            SignalFormat::RawVideo(info) => {
                write!(
                    f,
                    "{} {:?} ({})",
                    self.kind(),
                    info.codec,
                    info.coded_format
                )
            }
            SignalFormat::DigitalAudio(format) => write!(f, "{} {format}", self.kind()),
            SignalFormat::AnalogAudio(format) => write!(f, "{} {format}", self.kind()),
        }
    }
}

impl SignalFormat {
    /// Units per second on a port of this format: frames for `[DIGITAL-VIDEO]`, fields for interlaced
    /// `[ANALOG-VIDEO]` (frames on progressive standards), coded frames for `[RAW-VIDEO]` (DVD film
    /// is an approximation: its pulldown flags make some frames three fields), and blocks for
    /// audio (the rate of the video units they go with).
    pub fn unit_rate(&self) -> Rational {
        match self {
            SignalFormat::DigitalVideo(format) => format.frame_rate,
            SignalFormat::AnalogVideo(format) => format.line_standard.field_rate(),
            SignalFormat::RawVideo(info) => info.coded_format.frame_rate,
            SignalFormat::DigitalAudio(format) => format.clock.block_rate,
            SignalFormat::AnalogAudio(format) => format.clock.block_rate,
        }
    }

    /// A few words for a node or a connection in the GUI: `625 PAL composite`,
    /// `720×576 50i 4:2:2 10-bit`, `DV 720×576 50i` (interlaced rates are fields per second). [`fmt::Display`] has the detail.
    pub fn short(&self) -> String {
        match self {
            SignalFormat::DigitalVideo(format) => short_frame(format),
            SignalFormat::AnalogVideo(format) => {
                let mut text = short_lines(format.line_standard);
                if let Some(system) = format.color_system {
                    text.push(' ');
                    text.push_str(system_name(system));
                }
                text.push(' ');
                text.push_str(format.form.name());
                text
            }
            SignalFormat::RawVideo(info) => {
                let codec = match info.codec {
                    CodecId::DvVideo => "DV",
                    CodecId::Mpeg1Video => "MPEG-1",
                    CodecId::Mpeg2Video => "MPEG-2",
                    CodecId::MrvsIntraDct => "intra-DCT",
                };
                format!("{codec} {}", short_frame(&info.coded_format))
            }
            SignalFormat::DigitalAudio(format) => format.short(),
            SignalFormat::AnalogAudio(format) => format.short(),
        }
    }

    pub fn kind(&self) -> SignalKind {
        match self {
            SignalFormat::DigitalVideo(_) => SignalKind::DigitalVideo,
            SignalFormat::AnalogVideo(_) => SignalKind::AnalogVideo,
            SignalFormat::RawVideo(_) => SignalKind::RawVideo,
            SignalFormat::DigitalAudio(_) => SignalKind::DigitalAudio,
            SignalFormat::AnalogAudio(_) => SignalKind::AnalogAudio,
        }
    }
}

/// `720×576 50i 4:2:2 10-bit`.
fn short_frame(format: &FrameFormat) -> String {
    let rate = format.rate_text();
    let scan = match format.scan {
        digital::Scan::Progressive => "p",
        digital::Scan::Interlaced(_) => "i",
    };
    let colour = match (format.color_model, format.subsampling) {
        (digital::ColorModel::Rgb, _) => "RGB",
        (_, digital::Subsampling::S444) => "4:4:4",
        (_, digital::Subsampling::S422) => "4:2:2",
        (_, digital::Subsampling::S420) => "4:2:0",
        (_, digital::Subsampling::S411) => "4:1:1",
        (_, digital::Subsampling::S410) => "4:1:0",
        (_, digital::Subsampling::S311) => "3:1:1",
    };
    format!(
        "{}×{} {rate}{scan} {colour} {}-bit",
        format.width, format.height, format.bit_depth
    )
}

/// `525`, `625`, `240p`, `720p50`, `1080i25`.
fn short_lines(standard: crate::standards::LineStandard) -> String {
    use crate::standards::{HdScan, LineStandard};
    let rate = |r: f64| {
        let rate = format!("{r:.2}");
        rate.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    match standard {
        LineStandard::Sd525 => "525".into(),
        LineStandard::Sd625 => "625".into(),
        LineStandard::P240 { .. } => "240p".into(),
        LineStandard::P288 { .. } => "288p".into(),
        LineStandard::Hd720 { .. } => format!("720p{}", rate(standard.frame_rate().to_f64())),
        LineStandard::Hd1080 { scan, .. } => {
            let s = if scan == HdScan::Interlaced { "i" } else { "p" };
            // Interlaced HD is named by its field rate (1080i50), progressive by its frames.
            let rate = if scan == HdScan::Interlaced {
                rate(2.0 * standard.frame_rate().to_f64())
            } else {
                rate(standard.frame_rate().to_f64())
            };
            format!("1080{s}{rate}")
        }
    }
}

fn system_name(system: crate::standards::ColorSystem) -> &'static str {
    use crate::standards::ColorSystem::*;
    match system {
        NtscM => "NTSC-M",
        NtscJ => "NTSC-J",
        Pal => "PAL",
        PalM => "PAL-M",
        PalN => "PAL-N",
        Secam => "SECAM",
        Pal60 => "PAL-60",
        Ntsc443 => "NTSC-4.43",
        Ntsc50 => "NTSC-50",
        Mono525 | Mono625 => "mono",
    }
}
