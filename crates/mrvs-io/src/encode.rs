//! Encoding `[DIGITAL]` frames with the delivery codecs (x264, x265, ProRes).

use ffmpeg::codec::flag::Flags as CodecFlags;
use ffmpeg_the_third as ffmpeg;
use mrvs_core::signal::{ColorModel, FieldOrder, Frame, FrameFormat, Scan};

use crate::error::{Context, IoError, Result, is_again, unsupported};
use crate::pixfmt::{self, Planar};
use crate::{ffi, info, meta};

/// A delivery codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoCodec {
    /// H.264 (libx264).
    X264,
    /// HEVC (libx265).
    X265,
    /// Apple ProRes (FFmpeg's `prores_ks`).
    ProRes,
}

impl VideoCodec {
    /// The FFmpeg encoder behind it.
    pub const fn encoder_name(self) -> &'static str {
        match self {
            VideoCodec::X264 => "libx264",
            VideoCodec::X265 => "libx265",
            VideoCodec::ProRes => "prores_ks",
        }
    }
}

/// How interlaced frames are coded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum InterlaceCoding {
    /// Field coding where the codec supports it (x264, ProRes), else woven.
    #[default]
    Auto,
    /// Field (interlaced) coding: x264 MBAFF with interlaced DCT and motion estimation,
    /// ProRes interlaced pictures. Not available for x265 (see [`VideoCodec::X265`]).
    Fields,
    /// Code each frame as a progressive picture; the field order is still flagged in the
    /// stream and container metadata.
    Woven,
}

/// What to encode with. `options` are FFmpeg/codec AVOptions (`crf`, `preset`, `profile`,
/// `tune`, `x264-params`, `b`, …), applied after MRVS's metadata options so they can override
/// them.
///
/// x265 always codes interlaced material woven: FFmpeg's HEVC decoder returns field-coded HEVC
/// as separate half-height pictures, so a field-coded file wouldn't read back as frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncoderSettings {
    pub codec: VideoCodec,
    pub options: Vec<(String, String)>,
    pub interlace: InterlaceCoding,
    /// Code at this bit depth (or the nearest the encoder takes) instead of the frames' own:
    /// 10 for x265 Main 10 from 8-bit material, 8 for a High-profile H.264 delivery file.
    pub bit_depth: Option<u8>,
}

impl EncoderSettings {
    pub fn new(codec: VideoCodec) -> Self {
        EncoderSettings {
            codec,
            options: Vec::new(),
            interlace: InterlaceCoding::Auto,
            bit_depth: None,
        }
    }

    /// Adds an AVOption.
    pub fn option(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.options.push((key.into(), value.into()));
        self
    }

    pub fn interlace(mut self, interlace: InterlaceCoding) -> Self {
        self.interlace = interlace;
        self
    }

    /// Codes at `bit_depth` (see [`EncoderSettings::bit_depth`]).
    pub fn bit_depth(mut self, bit_depth: u8) -> Self {
        self.bit_depth = Some(bit_depth);
        self
    }

    /// `format` with the bit depth to code at.
    pub(crate) fn coded_format(&self, format: &FrameFormat) -> FrameFormat {
        FrameFormat {
            bit_depth: self.bit_depth.unwrap_or(format.bit_depth),
            ..*format
        }
    }

    /// Mathematically lossless H.264 (x264 at QP 0, which selects High 4:4:4 Predictive): a
    /// bit-exact intermediate.
    pub fn x264_lossless() -> Self {
        EncoderSettings::new(VideoCodec::X264).option("qp", "0")
    }
}

/// Which pass of a two-pass encode a codec is opened for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Pass {
    /// An ordinary, one-pass encode.
    #[default]
    One,
    /// The first pass: the encoder collects statistics on every picture.
    First,
    /// The second pass, with the first pass's statistics.
    Second(String),
}

/// Which interlace tools to switch on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FieldCoding {
    None,
    /// Interlaced DCT.
    Dct,
    /// Interlaced DCT and motion estimation.
    DctMe,
}

impl EncoderSettings {
    pub(crate) fn field_coding(&self, scan: Scan) -> Result<FieldCoding> {
        if scan == Scan::Progressive || self.interlace == InterlaceCoding::Woven {
            return Ok(FieldCoding::None);
        }
        match (self.codec, self.interlace) {
            (VideoCodec::X265, InterlaceCoding::Fields) => Err(unsupported(
                "x265 field coding: FFmpeg decodes field-coded HEVC as separate fields, so MRVS \
                 codes interlaced HEVC woven (InterlaceCoding::Woven or Auto)",
            )),
            (VideoCodec::X265, _) => Ok(FieldCoding::None),
            (VideoCodec::X264, _) => Ok(FieldCoding::DctMe),
            (VideoCodec::ProRes, _) => Ok(FieldCoding::Dct),
        }
    }
}

/// An open video encoder fed `[DIGITAL]` frames. Packets come out in the encoder's time base
/// (one tick per frame).
pub(crate) struct VideoEncoder {
    encoder: ffmpeg::encoder::video::Encoder,
    planar: Planar,
    format: FrameFormat,
    time_base: ffmpeg::Rational,
    next_pts: i64,
    name: String,
}

impl VideoEncoder {
    /// Opens `codec` for frames of `format`. `global_header` puts codec setup in the stream
    /// parameters (MP4, MOV, MKV) instead of in-band.
    pub(crate) fn open(
        format: &FrameFormat,
        codec: ffmpeg::Codec,
        options: &[(String, String)],
        field_coding: FieldCoding,
        global_header: bool,
        pass: &Pass,
    ) -> Result<Self> {
        format.validate()?;
        let name = codec.name().to_string();
        let planar = pixfmt::for_encoder(codec, format)?;
        let mut ctx = ffmpeg::codec::Context::new_with_codec(codec)
            .encoder()
            .video()
            .context(|| format!("creating the {name} encoder"))?;
        ctx.set_width(format.width);
        ctx.set_height(format.height);
        ctx.set_format(planar.pix);
        let time_base = meta::rational_to_ffmpeg(format.frame_rate.recip());
        ctx.set_time_base(time_base);
        ctx.set_frame_rate(Some(meta::rational_to_ffmpeg(format.frame_rate)));
        ctx.set_aspect_ratio(meta::rational_to_ffmpeg(format.par));
        ctx.set_color_range(meta::range_to_ffmpeg(format.range));
        let mut flags = CodecFlags::empty();
        if global_header {
            flags |= CodecFlags::GLOBAL_HEADER;
        }
        match field_coding {
            FieldCoding::None => {}
            FieldCoding::Dct => flags |= CodecFlags::INTERLACED_DCT,
            FieldCoding::DctMe => flags |= CodecFlags::INTERLACED_DCT | CodecFlags::INTERLACED_ME,
        }
        match pass {
            Pass::One => {}
            Pass::First => flags |= CodecFlags::PASS1,
            Pass::Second(stats) => {
                flags |= CodecFlags::PASS2;
                ffi::set_stats_in(&mut ctx, stats)
                    .context(|| "handing the encoder its first pass".into())?;
            }
        }
        ctx.set_flags(flags);
        ctx.set_threading(ffmpeg::threading::Config {
            kind: ffmpeg::threading::Type::Frame,
            count: 0,
        });
        let mut dict = ffmpeg::Dictionary::new();
        for (k, v) in meta::encoder_options(format) {
            dict.set(k, v);
        }
        for (k, v) in options {
            dict.set(k, v);
        }
        let mut encoder = ctx
            .open_with(dict)
            .context(|| format!("opening the {name} encoder"))?;
        if matches!(pass, Pass::Second(_)) {
            ffi::clear_stats_in(&mut encoder);
        }
        Ok(VideoEncoder {
            encoder,
            planar,
            format: FrameFormat {
                bit_depth: planar.depth,
                ..*format
            },
            time_base,
            next_pts: 0,
            name,
        })
    }

    /// Opens a delivery codec, checking it's available.
    pub(crate) fn open_settings(
        format: &FrameFormat,
        settings: &EncoderSettings,
        global_header: bool,
    ) -> Result<Self> {
        let codec = info::require_encoder(settings.codec.encoder_name())?;
        let coding = settings.field_coding(format.scan)?;
        let format = settings.coded_format(format);
        VideoEncoder::open(
            &format,
            codec,
            &settings.options,
            coding,
            global_header,
            &Pass::One,
        )
    }

    /// The format as coded (with the depth the codec stores).
    pub(crate) fn format(&self) -> &FrameFormat {
        &self.format
    }

    pub(crate) fn time_base(&self) -> ffmpeg::Rational {
        self.time_base
    }

    pub(crate) fn context(&self) -> &ffmpeg::codec::Context {
        &self.encoder
    }

    /// Queues one frame; it gets the next frame number as its timestamp.
    pub(crate) fn send(&mut self, frame: &Frame) -> Result<()> {
        let f = frame.format();
        let s = &self.format;
        if (f.width, f.height, f.color_model, f.subsampling)
            != (s.width, s.height, s.color_model, s.subsampling)
        {
            return Err(unsupported(format!(
                "frame is {}×{} {:?} {:?} but the {} stream is {}×{} {:?} {:?}",
                f.width,
                f.height,
                f.color_model,
                f.subsampling,
                self.name,
                s.width,
                s.height,
                s.color_model,
                s.subsampling
            )));
        }
        let mut video = pixfmt::export(frame, &self.planar);
        video.set_pts(Some(self.next_pts));
        self.next_pts += 1;
        let (primaries, transfer, space) = meta::colorimetry_to_ffmpeg(s.colorimetry);
        video.set_color_range(meta::range_to_ffmpeg(s.range));
        video.set_color_primaries(primaries);
        video.set_color_transfer_characteristic(transfer);
        video.set_color_space(match s.color_model {
            ColorModel::Rgb => ffmpeg::color::Space::RGB,
            ColorModel::YCbCr => space,
        });
        ffi::set_frame_geometry(
            &mut video,
            meta::siting_to_ffmpeg(s.siting),
            meta::rational_to_ffmpeg(s.par),
        );
        let order: Option<FieldOrder> = match s.scan {
            Scan::Interlaced(order) => Some(order),
            Scan::Progressive => None,
        };
        ffi::set_interlaced(&mut video, order);
        self.encoder
            .send_frame(&video)
            .context(|| format!("encoding with {}", self.name))
    }

    /// Signals the end of the stream; [`VideoEncoder::receive`] then drains it.
    pub(crate) fn send_eof(&mut self) -> Result<()> {
        self.encoder
            .send_eof()
            .context(|| format!("flushing {}", self.name))
    }

    /// The next finished packet, if any.
    pub(crate) fn receive(&mut self) -> Result<Option<ffmpeg::Packet>> {
        let mut packet = ffmpeg::Packet::empty();
        match self.encoder.receive_packet(&mut packet) {
            Ok(()) => Ok(Some(packet)),
            Err(ffmpeg::Error::Eof) => Ok(None),
            Err(e) if is_again(&e) => Ok(None),
            Err(source) => Err(IoError::Ffmpeg {
                context: format!("encoding with {}", self.name),
                source,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_coding_per_codec() {
        let tff = Scan::Interlaced(FieldOrder::Tff);
        let s = |c| EncoderSettings::new(c);
        assert_eq!(
            s(VideoCodec::X264).field_coding(tff).unwrap(),
            FieldCoding::DctMe
        );
        assert_eq!(
            s(VideoCodec::ProRes).field_coding(tff).unwrap(),
            FieldCoding::Dct
        );
        assert_eq!(
            s(VideoCodec::X265).field_coding(tff).unwrap(),
            FieldCoding::None
        );
        assert!(
            s(VideoCodec::X265)
                .interlace(InterlaceCoding::Fields)
                .field_coding(tff)
                .is_err()
        );
        assert_eq!(
            s(VideoCodec::X264)
                .interlace(InterlaceCoding::Woven)
                .field_coding(tff)
                .unwrap(),
            FieldCoding::None
        );
        assert_eq!(
            s(VideoCodec::X264).field_coding(Scan::Progressive).unwrap(),
            FieldCoding::None
        );
    }
}
