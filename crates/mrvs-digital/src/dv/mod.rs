//! The DV engine: a DV deck recording `[DIGITAL]` frames and playing them back.
//!
//! 1. **Conversion** to the system's native format ([`DvSystem::format`]): 720 × 480 4:1:1 or
//!    720 × 576 4:2:0 with DV's line-sequential chroma, BT.601, bottom field first, with the
//!    16:9 flag carried by the pixel aspect ratio.
//! 2. **Encoding** with FFmpeg's `dvvideo`, one DIF frame per picture.
//! 3. **The tape**, which works on the DIF frame ([`dif`]).
//! 4. **Decoding** with FFmpeg, for the `[DIGITAL]` output; the DIF frames are the
//!    `[RAW-DIGITAL]` output.

pub mod dif;
pub mod shuffle;

use std::collections::VecDeque;

use mrvs_core::module::ModuleError;
use mrvs_core::signal::{CodecId, Frame, FrameFormat, RawPacket, RawStreamInfo};
use mrvs_io::{RawDecodeOptions, RawDecoder, RawEncoder};
use mrvs_video::digital::aspect::{ParConvention, aspect_of};
use mrvs_video::digital::{Converter, Spec};

use crate::formats::dv25::DvSystem;

/// The picture's shape, which DV flags in its VAUX data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Aspect {
    /// 16:9 if the input is wider than about 3:2, else 4:3.
    #[default]
    Auto,
    Standard,
    Wide,
}

/// How a DV deck is set up.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DvSpec {
    /// `None` follows the input's frame rate ([`DvSystem::for_rate`]).
    pub system: Option<DvSystem>,
    pub aspect: Aspect,
}

/// One frame played back: the decoded picture and the DIF frame it came from.
#[derive(Debug, Clone)]
pub struct Played {
    pub frame: Frame,
    pub packet: RawPacket,
}

fn io(e: mrvs_io::IoError) -> ModuleError {
    ModuleError::Other(format!("DV: {e}"))
}

/// A DV deck. Push frames in order and collect what plays back; call [`DvEngine::finish`] at
/// the end.
pub struct DvEngine {
    system: DvSystem,
    converter: Converter,
    encoder: RawEncoder,
    decoder: RawDecoder,
    /// DIF frames sent to the decoder whose pictures haven't come out yet.
    pending: VecDeque<RawPacket>,
}

impl DvEngine {
    pub fn new(input: FrameFormat, spec: &DvSpec) -> Result<DvEngine, ModuleError> {
        let system = spec
            .system
            .unwrap_or_else(|| DvSystem::for_rate(input.frame_rate));
        let wide = match spec.aspect {
            Aspect::Auto => {
                aspect_of(input.width, input.height, input.par, ParConvention::Itu) > 1.55
            }
            Aspect::Standard => false,
            Aspect::Wide => true,
        };
        let native = system.format(wide);
        let target = Spec {
            width: native.width,
            height: native.height,
            scan: native.scan,
            frame_rate: native.frame_rate,
            par: native.par,
            color_model: native.color_model,
            subsampling: native.subsampling,
            siting: native.siting,
            colorimetry: native.colorimetry,
            bit_depth: native.bit_depth,
            ..Spec::keep(&input)
        };
        let converter = Converter::new(input, &target)?;
        let encoder = RawEncoder::new(CodecId::DvVideo, &native, &[]).map_err(io)?;
        let decoder = RawDecoder::new(encoder.info(), &RawDecodeOptions::default()).map_err(io)?;
        Ok(DvEngine {
            system,
            converter,
            encoder,
            decoder,
            pending: VecDeque::new(),
        })
    }

    pub fn system(&self) -> DvSystem {
        self.system
    }

    /// The decoded pictures' format.
    pub fn output(&self) -> FrameFormat {
        self.encoder.info().coded_format
    }

    /// The DIF stream's description.
    pub fn stream(&self) -> &RawStreamInfo {
        self.encoder.info()
    }

    /// Records one input frame; returns the frames that have played back.
    pub fn push(&mut self, frame: Frame) -> Result<Vec<Played>, ModuleError> {
        self.converter.push(frame)?;
        self.pump()
    }

    /// Flushes everything still held.
    pub fn finish(&mut self) -> Result<Vec<Played>, ModuleError> {
        self.converter.finish();
        let mut out = self.pump()?;
        let packets = self.encoder.finish().map_err(io)?;
        out.extend(self.play(packets)?);
        let frames = self.decoder.flush().map_err(io)?;
        out.extend(self.pair(frames)?);
        Ok(out)
    }

    fn pump(&mut self) -> Result<Vec<Played>, ModuleError> {
        let mut out = Vec::new();
        while let Some(frame) = self.converter.pop()? {
            // DV is always limited range; the samples' meaning doesn't change.
            let frame = frame.with_format(self.output())?;
            let packets = self.encoder.encode(&frame).map_err(io)?;
            out.extend(self.play(packets)?);
        }
        Ok(out)
    }

    /// Puts DIF frames through the tape and the decoder.
    fn play(&mut self, packets: Vec<RawPacket>) -> Result<Vec<Played>, ModuleError> {
        let mut out = Vec::new();
        for packet in packets {
            debug_assert_eq!(dif::check_frame(self.system, &packet.data), Ok(()));
            let frames = self.decoder.decode(&packet).map_err(io)?;
            self.pending.push_back(packet);
            out.extend(self.pair(frames)?);
        }
        Ok(out)
    }

    fn pair(&mut self, frames: Vec<Frame>) -> Result<Vec<Played>, ModuleError> {
        frames
            .into_iter()
            .map(|frame| {
                let packet = self.pending.pop_front().ok_or_else(|| {
                    ModuleError::Other("DV: the decoder returned an extra picture".into())
                })?;
                Ok(Played { frame, packet })
            })
            .collect()
    }
}
