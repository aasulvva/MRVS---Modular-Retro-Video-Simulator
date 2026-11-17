//! Packet-level access to the codecs of the digital formats (DV, MPEG-1, MPEG-2), so format
//! modules can damage real bitstreams before decoding them.

use ffmpeg::codec::Id;
use ffmpeg_the_third as ffmpeg;
use mrvs_core::Rational;
use mrvs_core::signal::{
    CodecId, ContainerHint, Frame, FrameFormat, RawPacket, RawStreamInfo, Scan,
};

use crate::encode::{FieldCoding, Pass, VideoEncoder};
use crate::error::{Context, IoError, Result, is_again, unsupported};
use crate::{ffi, info, meta, pixfmt};

/// FFmpeg's codec for a raw codec id.
pub(crate) fn ffmpeg_codec(codec: CodecId) -> Result<(Id, &'static str)> {
    match codec {
        CodecId::DvVideo => Ok((Id::DVVIDEO, "dvvideo")),
        CodecId::Mpeg1Video => Ok((Id::MPEG1VIDEO, "mpeg1video")),
        CodecId::Mpeg2Video => Ok((Id::MPEG2VIDEO, "mpeg2video")),
        CodecId::MrvsIntraDct => Err(unsupported(
            "MRVS's intra-DCT codec isn't an FFmpeg codec; it's implemented by MRVS itself",
        )),
    }
}

/// Encodes frames with a format codec, handing back its packets.
///
/// No global header is used, so MPEG sequence headers stay in the bitstream (as on the real
/// media) and [`RawStreamInfo::extradata`] is normally empty. Options are AVOptions: `b`,
/// `maxrate`, `bufsize`, `g`, `bf`, `flags`, … (MPEG-2's default 200 kbit/s is rarely
/// wanted). Interlaced frames use interlaced DCT and motion estimation (MPEG-2, DV); MPEG-1
/// has neither and codes them woven.
///
/// Two-pass encoding ([`RawEncoder::with_pass`]): encode everything with [`Pass::First`],
/// take its [`RawEncoder::stats`], and encode it all again with [`Pass::Second`].
pub struct RawEncoder {
    encoder: VideoEncoder,
    info: RawStreamInfo,
    /// The first pass's statistics so far.
    stats: String,
    first_pass: bool,
}

impl RawEncoder {
    pub fn new(codec: CodecId, format: &FrameFormat, options: &[(String, String)]) -> Result<Self> {
        RawEncoder::with_pass(codec, format, options, &Pass::One)
    }

    /// An encoder for one pass of a two-pass encode (or [`Pass::One`], as [`RawEncoder::new`]).
    pub fn with_pass(
        codec: CodecId,
        format: &FrameFormat,
        options: &[(String, String)],
        pass: &Pass,
    ) -> Result<Self> {
        let (_, name) = ffmpeg_codec(codec)?;
        let ffcodec = info::require_encoder(name)?;
        let coding = match (codec, format.scan) {
            (_, Scan::Progressive) | (CodecId::Mpeg1Video, _) => FieldCoding::None,
            _ => FieldCoding::DctMe,
        };
        let encoder = VideoEncoder::open(format, ffcodec, options, coding, false, pass)?;
        let bitrate = u64::try_from(ffi::bit_rate(encoder.context()))
            .ok()
            .filter(|&b| b > 0);
        let tb = encoder.time_base();
        let info = RawStreamInfo {
            codec,
            container: match codec {
                CodecId::DvVideo => ContainerHint::Dv,
                _ => ContainerHint::MpegPs,
            },
            coded_format: *encoder.format(),
            bitrate,
            extradata: ffi::extradata(encoder.context()),
            time_base: Rational::new(tb.numerator().into(), tb.denominator().into()),
        };
        Ok(RawEncoder {
            encoder,
            info,
            stats: String::new(),
            first_pass: *pass == Pass::First,
        })
    }

    /// A first pass's statistics for everything encoded so far (complete after
    /// [`RawEncoder::finish`]), for [`Pass::Second`]. Empty for other passes.
    pub fn stats(&self) -> &str {
        &self.stats
    }

    /// The stream's description, for [`RawDecoder::new`] and [`crate::VideoTrack::Raw`].
    pub fn info(&self) -> &RawStreamInfo {
        &self.info
    }

    /// Encodes one frame. Encoders with B-frames hold some back, so this may return none.
    pub fn encode(&mut self, frame: &Frame) -> Result<Vec<RawPacket>> {
        self.encoder.send(frame)?;
        self.drain()
    }

    /// Flushes the encoder and returns the remaining packets.
    pub fn finish(&mut self) -> Result<Vec<RawPacket>> {
        self.encoder.send_eof()?;
        self.drain()
    }

    fn drain(&mut self) -> Result<Vec<RawPacket>> {
        let mut out = Vec::new();
        while let Some(packet) = self.encoder.receive()? {
            if self.first_pass {
                if let Some(stats) = ffi::stats_out(self.encoder.context()) {
                    self.stats.push_str(&stats);
                }
            }
            out.push(RawPacket {
                data: packet.data().unwrap_or_default().to_vec(),
                pts: packet.pts(),
                dts: packet.dts(),
                duration: packet.duration(),
                keyframe: packet.is_key(),
            });
        }
        Ok(out)
    }
}

/// How strictly [`RawDecoder`] treats damaged data.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RawDecodeOptions {
    /// Fail on any bitstream error instead of concealing it. Off by default: damaged
    /// packets decode with FFmpeg's error concealment (motion-vector guessing and deblocking),
    /// like a real player.
    pub strict: bool,
}

/// Decodes a format codec's packets back into `[DIGITAL]` frames of the stream's coded format.
pub struct RawDecoder {
    decoder: ffmpeg::decoder::Video,
    info: RawStreamInfo,
    options: RawDecodeOptions,
}

impl RawDecoder {
    pub fn new(info: &RawStreamInfo, options: &RawDecodeOptions) -> Result<Self> {
        let (id, name) = ffmpeg_codec(info.codec)?;
        crate::init().context(|| "initialising FFmpeg".into())?;
        let codec = ffmpeg::decoder::find(id).ok_or_else(|| IoError::MissingEncoder {
            name: format!("{name} (decoder)"),
            hint: info::ENCODER_HINT.into(),
        })?;
        let mut ctx = ffmpeg::codec::Context::new_with_codec(codec);
        ffi::set_extradata(&mut ctx, &info.extradata)
            .context(|| "setting the decoder's extradata".into())?;
        let mut dict = ffmpeg::Dictionary::new();
        if options.strict {
            dict.set("err_detect", "crccheck+bitstream+buffer+explode");
            dict.set("ec", "0");
        } else {
            dict.set("ec", "guess_mvs+deblock+favor_inter");
            // Damage is expected here: the decoder's complaint about each damaged slice is
            // lowered from an error to information, below what MRVS shows.
            dict.set("log_level_offset", "16");
        }
        let decoder = ctx
            .decoder()
            .open_as_with(codec, dict)
            .and_then(|d| d.video())
            .context(|| format!("opening the {name} decoder"))?;
        Ok(RawDecoder {
            decoder,
            info: info.clone(),
            options: *options,
        })
    }

    /// Decodes one packet into the frames it completes (none, while the decoder reorders).
    pub fn decode(&mut self, packet: &RawPacket) -> Result<Vec<Frame>> {
        Ok(untimed(self.decode_timed(packet)?))
    }

    /// Returns the frames still held by the decoder and resets it for a new stream.
    pub fn flush(&mut self) -> Result<Vec<Frame>> {
        Ok(untimed(self.flush_timed()?))
    }

    /// As [`RawDecoder::decode`], with each frame's timestamp (the decoder's best guess at its
    /// presentation time, in the packets' time base), so pictures can be matched to packets
    /// when damage drops some.
    pub fn decode_timed(&mut self, packet: &RawPacket) -> Result<Vec<(Option<i64>, Frame)>> {
        let mut p = ffmpeg::Packet::copy(&packet.data);
        p.set_pts(packet.pts);
        p.set_dts(packet.dts);
        p.set_duration(packet.duration);
        if packet.keyframe {
            p.set_flags(ffmpeg::packet::Flags::KEY);
        }
        match self.decoder.send_packet(&p) {
            Ok(()) => {}
            Err(source) if self.options.strict => {
                return Err(IoError::Ffmpeg {
                    context: "decoding a damaged packet (strict)".into(),
                    source,
                });
            }
            Err(_) => {} // Concealed (or dropped) by the decoder.
        }
        self.receive()
    }

    /// As [`RawDecoder::flush`], with timestamps.
    pub fn flush_timed(&mut self) -> Result<Vec<(Option<i64>, Frame)>> {
        self.decoder
            .send_eof()
            .context(|| "flushing the decoder".into())?;
        let frames = self.receive();
        self.decoder.flush();
        frames
    }

    fn receive(&mut self) -> Result<Vec<(Option<i64>, Frame)>> {
        let mut frames = Vec::new();
        loop {
            let mut decoded = ffmpeg::frame::Video::empty();
            match self.decoder.receive_frame(&mut decoded) {
                Ok(()) => frames.push((decoded.timestamp(), self.import(&decoded)?)),
                Err(ffmpeg::Error::Eof) => break,
                Err(e) if is_again(&e) => break,
                Err(source) if self.options.strict => {
                    return Err(IoError::Ffmpeg {
                        context: "decoding (strict)".into(),
                        source,
                    });
                }
                Err(_) => break,
            }
        }
        Ok(frames)
    }

    fn import(&self, decoded: &ffmpeg::frame::Video) -> Result<Frame> {
        let pix = decoded.format();
        let planar = pixfmt::planar(pix)
            .ok_or_else(|| unsupported(format!("decoder produced pixel format {pix:?}")))?;
        let coded = &self.info.coded_format;
        if (planar.model, planar.subsampling) != (coded.color_model, coded.subsampling) {
            return Err(unsupported(format!(
                "decoder produced {pix:?}, but the stream is {:?} {:?}",
                coded.color_model, coded.subsampling
            )));
        }
        let format = FrameFormat {
            bit_depth: planar.depth,
            ..*coded
        };
        pixfmt::import(decoded, &planar, format)
    }
}

fn untimed(frames: Vec<(Option<i64>, Frame)>) -> Vec<Frame> {
    frames.into_iter().map(|(_, f)| f).collect()
}

/// FFmpeg stream parameters for a raw stream.
pub(crate) fn stream_params(info: &RawStreamInfo) -> Result<ffi::StreamParams<'_>> {
    let (id, _) = ffmpeg_codec(info.codec)?;
    let f = &info.coded_format;
    let planar = pixfmt::layouts_pixel(f)
        .ok_or_else(|| unsupported(format!("no pixel format for {:?}", f.subsampling)))?;
    let (primaries, transfer, space) = meta::colorimetry_to_ffmpeg(f.colorimetry);
    Ok(ffi::StreamParams {
        codec: id,
        width: f.width,
        height: f.height,
        pixel: planar,
        sar: meta::rational_to_ffmpeg(f.par),
        field_order: meta::scan_to_ffmpeg(f.scan),
        range: meta::range_to_ffmpeg(f.range),
        primaries,
        transfer,
        space,
        location: meta::siting_to_ffmpeg(f.siting),
        bit_rate: info.bitrate.map_or(0, |b| b as i64),
        extradata: &info.extradata,
    })
}
