//! The DV engine: a DV deck recording `[DIGITAL]` frames and playing them back.
//!
//! 1. **Conversion** to the profile's native format ([`DvProfile::format`]): for DV25 720 × 480
//!    4:1:1 or 720 × 576 4:2:0 with DV's line-sequential chroma, for DVCPRO 4:1:1 and for
//!    DVCPRO50 4:2:2; BT.601, bottom field first, with the 16:9 flag carried by the pixel aspect
//!    ratio.
//! 2. **Encoding** with FFmpeg's `dvvideo`, one DIF frame per picture.
//! 3. **The tape** ([`tape`]): error bursts along the tracks, C2 correction and head clogs,
//!    giving the video blocks of the DIF frame ([`dif`]) that don't play back.
//! 4. **Concealment** ([`conceal`]) on the DIF frame, as the deck does it.
//! 5. **Decoding** with FFmpeg, for the `[DIGITAL]` output; the DIF frames the deck outputs are
//!    the `[RAW-DIGITAL]` output.

pub mod conceal;
pub mod dif;
pub mod shuffle;
pub mod tape;

use std::collections::VecDeque;

use mrvs_core::module::{ModuleError, Seeder};
use mrvs_core::signal::{CodecId, Frame, FrameFormat, RawPacket, RawStreamInfo};
use mrvs_io::{RawDecodeOptions, RawDecoder, RawEncoder};
use mrvs_video::digital::aspect::{ParConvention, aspect_of};
use mrvs_video::digital::{Converter, Spec};

use crate::formats::dv25::{DvKind, DvProfile, DvSystem};
use conceal::{Concealer, DeckSpec, Screens};
use tape::{Damage, Tape, TapeSpec};

/// The picture's shape, which DV flags in its VAUX data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Aspect {
    /// 16:9 if the input is wider than about 3:2, else 4:3.
    #[default]
    Auto,
    Standard,
    Wide,
}

/// How a DV deck is set up. The default is a perfect tape.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DvSpec {
    /// The bitstream: DV25, DVCPRO or DVCPRO50.
    pub kind: DvKind,
    /// `None` follows the input's frame rate ([`DvSystem::for_rate`]).
    pub system: Option<DvSystem>,
    pub aspect: Aspect,
    pub tape: TapeSpec,
    pub deck: DeckSpec,
}

/// One frame played back: the decoded picture, the DIF frame the deck output, and what the
/// tape lost.
#[derive(Debug, Clone)]
pub struct Played {
    pub frame: Frame,
    pub packet: RawPacket,
    pub damage: Damage,
}

fn io(e: mrvs_io::IoError) -> ModuleError {
    ModuleError::Other(format!("DV: {e}"))
}

/// Encodes plain screens in `format`: black, the deck's blue (75%) and mid grey.
pub fn screens(format: &FrameFormat) -> Result<Screens, ModuleError> {
    let mut encoder = RawEncoder::new(CodecId::DvVideo, format, &[]).map_err(io)?;
    let mut packets = Vec::new();
    // Y', Cb, Cr (BT.601).
    for (y, cb, cr) in [(0.0, 0.0, 0.0), (0.0855, 0.375, -0.061), (0.5, 0.0, 0.0)] {
        let mut frame = Frame::new(*format)?;
        for (p, v) in [y, cb, cr].into_iter().enumerate() {
            frame.plane_mut(p).data_mut().fill(v);
        }
        packets.extend(encoder.encode(&frame).map_err(io)?);
    }
    packets.extend(encoder.finish().map_err(io)?);
    let mut data = packets.into_iter().map(|p| p.data);
    let mut next = || {
        data.next()
            .ok_or_else(|| ModuleError::Other("DV: a screen didn't encode".into()))
    };
    Ok(Screens {
        black: next()?,
        blue: next()?,
        grey: next()?,
    })
}

/// A DV deck. Push frames in order and collect what plays back; call [`DvEngine::finish`] at
/// the end.
pub struct DvEngine {
    profile: DvProfile,
    converter: Converter,
    encoder: RawEncoder,
    decoder: RawDecoder,
    tape: Tape,
    concealer: Concealer,
    /// DIF frames recorded so far.
    recorded: u64,
    /// DIF frames sent to the decoder whose pictures haven't come out yet.
    pending: VecDeque<(RawPacket, Damage)>,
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
        let profile = DvProfile::new(spec.kind, system);
        let native = profile.format(wide);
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
        let concealer = Concealer::new(profile, spec.deck, screens(&native)?);
        Ok(DvEngine {
            profile,
            converter,
            encoder,
            decoder,
            tape: Tape::new(profile, spec.tape),
            concealer,
            recorded: 0,
            pending: VecDeque::new(),
        })
    }

    pub fn system(&self) -> DvSystem {
        self.profile.system
    }

    pub fn profile(&self) -> DvProfile {
        self.profile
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
    pub fn push(&mut self, frame: Frame, seeder: &Seeder) -> Result<Vec<Played>, ModuleError> {
        self.converter.push(frame)?;
        self.pump(seeder)
    }

    /// Flushes everything still held.
    pub fn finish(&mut self, seeder: &Seeder) -> Result<Vec<Played>, ModuleError> {
        self.converter.finish();
        let mut out = self.pump(seeder)?;
        let packets = self.encoder.finish().map_err(io)?;
        out.extend(self.play(packets, seeder)?);
        let frames = self.decoder.flush().map_err(io)?;
        out.extend(self.pair(frames)?);
        Ok(out)
    }

    fn pump(&mut self, seeder: &Seeder) -> Result<Vec<Played>, ModuleError> {
        let mut out = Vec::new();
        while let Some(frame) = self.converter.pop()? {
            // DV is always limited range; the samples' meaning doesn't change.
            let frame = frame.with_format(self.output())?;
            let packets = self.encoder.encode(&frame).map_err(io)?;
            out.extend(self.play(packets, seeder)?);
        }
        Ok(out)
    }

    /// Puts DIF frames through the tape, the deck's concealment and the decoder.
    fn play(
        &mut self,
        packets: Vec<RawPacket>,
        seeder: &Seeder,
    ) -> Result<Vec<Played>, ModuleError> {
        let mut out = Vec::new();
        for mut packet in packets {
            debug_assert_eq!(dif::check_frame(self.profile, &packet.data), Ok(()));
            let damage = self.tape.damage(self.recorded, seeder);
            let concealed = self.concealer.apply(
                std::mem::take(&mut packet.data),
                &damage,
                self.recorded,
                seeder,
            );
            self.recorded += 1;
            packet.data = concealed.stream;
            let frames = match concealed.picture {
                Some(data) => self.decoder.decode(&RawPacket {
                    data,
                    ..packet.clone()
                }),
                None => self.decoder.decode(&packet),
            }
            .map_err(io)?;
            self.pending.push_back((packet, damage));
            out.extend(self.pair(frames)?);
        }
        Ok(out)
    }

    fn pair(&mut self, frames: Vec<Frame>) -> Result<Vec<Played>, ModuleError> {
        frames
            .into_iter()
            .map(|frame| {
                let (packet, damage) = self.pending.pop_front().ok_or_else(|| {
                    ModuleError::Other("DV: the decoder returned an extra picture".into())
                })?;
                Ok(Played {
                    frame,
                    packet,
                    damage,
                })
            })
            .collect()
    }
}
