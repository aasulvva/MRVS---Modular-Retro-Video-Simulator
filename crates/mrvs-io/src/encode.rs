//! Encoding `[DIGITAL-VIDEO]` frames with the delivery codecs (x264, x265, ProRes).

use std::path::{Path, PathBuf};

use ffmpeg::codec::flag::Flags as CodecFlags;
use ffmpeg_the_third as ffmpeg;
use mrvs_core::Rational;
use mrvs_core::signal::{ColorModel, FieldOrder, Frame, FrameFormat, Parity, Scan};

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

    /// Whether the linked FFmpeg has the encoder; the error says how to get it (for the GUI to
    /// disable a codec it can't use, with the reason).
    pub fn available(self) -> Result<()> {
        info::require_encoder(self.encoder_name()).map(|_| ())
    }
}

/// How interlaced frames are coded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum InterlaceCoding {
    /// Field coding for x264 and ProRes; woven for x265, whose field-coded files many players
    /// don't show as frames.
    #[default]
    Auto,
    /// Field (interlaced) coding: x264 MBAFF with interlaced DCT and motion estimation,
    /// ProRes interlaced pictures, x265 field pictures (each field coded as a half-height
    /// picture at the field rate, `interlace=tff|bff`; the container reports the field size,
    /// and [`crate::Input`] weaves the fields back into frames).
    Fields,
    /// Code each frame as a progressive picture; the field order is still flagged in the
    /// stream and container metadata.
    Woven,
}

/// What to encode with. `options` are FFmpeg/codec AVOptions (`crf`, `preset`, `profile`,
/// `tune`, `x264-params`, `b`, …), applied after MRVS's metadata options so they can override
/// them. [`crate::VideoSettings`] builds them from typed settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncoderSettings {
    pub codec: VideoCodec,
    pub options: Vec<(String, String)>,
    pub interlace: InterlaceCoding,
    /// Code at this bit depth (or the nearest the encoder takes) instead of the frames' own:
    /// 10 for x265 Main 10 from 8-bit material, 8 for a High-profile H.264 delivery file.
    pub bit_depth: Option<u8>,
    /// Quantise to the coded depth with an ordered dither instead of rounding (for frames
    /// holding more precision than the depth coded).
    pub dither: bool,
    /// The quantiser scale (`-qscale:v`, 1–31): ProRes's quality setting.
    pub qscale: Option<u8>,
}

impl EncoderSettings {
    pub fn new(codec: VideoCodec) -> Self {
        EncoderSettings {
            codec,
            options: Vec::new(),
            interlace: InterlaceCoding::Auto,
            bit_depth: None,
            dither: false,
            qscale: None,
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
    /// The second pass, with the first pass's statistics (empty when the encoder reads them from
    /// its own stats file, as x264 and x265 do).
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
    /// Each field coded as its own picture (x265).
    Pictures,
}

impl EncoderSettings {
    pub(crate) fn field_coding(&self, scan: Scan) -> Result<FieldCoding> {
        if scan == Scan::Progressive || self.interlace == InterlaceCoding::Woven {
            return Ok(FieldCoding::None);
        }
        match (self.codec, self.interlace) {
            (VideoCodec::X265, InterlaceCoding::Fields) => Ok(FieldCoding::Pictures),
            (VideoCodec::X265, _) => Ok(FieldCoding::None),
            (VideoCodec::X264, _) => Ok(FieldCoding::DctMe),
            (VideoCodec::ProRes, _) => Ok(FieldCoding::Dct),
        }
    }
}

/// Settings for [`VideoEncoder::open_with`] beyond what every codec takes.
#[derive(Debug, Clone, Default)]
pub(crate) struct OpenExtra<'a> {
    /// `-qscale:v` (ProRes).
    pub qscale: Option<u8>,
    /// Ordered dither when quantising.
    pub dither: bool,
    /// The two-pass stats file of x264 (`stats`) or x265 (`x265-stats`).
    pub stats_file: Option<&'a Path>,
}

/// An open video encoder fed `[DIGITAL-VIDEO]` frames. Packets come out in the encoder's time base
/// (one tick per picture: a frame, or a field when fields are coded as pictures).
pub(crate) struct VideoEncoder {
    encoder: ffmpeg::encoder::video::Encoder,
    planar: Planar,
    format: FrameFormat,
    /// With field pictures: each field's format, and the order they're sent in.
    fields: Option<(FrameFormat, [Parity; 2])>,
    time_base: ffmpeg::Rational,
    picture_rate: Rational,
    next_pts: i64,
    name: String,
    dither: bool,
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
        VideoEncoder::open_with(
            format,
            codec,
            options,
            field_coding,
            global_header,
            pass,
            &OpenExtra::default(),
        )
    }

    pub(crate) fn open_with(
        format: &FrameFormat,
        codec: ffmpeg::Codec,
        options: &[(String, String)],
        field_coding: FieldCoding,
        global_header: bool,
        pass: &Pass,
        extra: &OpenExtra<'_>,
    ) -> Result<Self> {
        format.validate()?;
        let name = codec.name().to_string();
        let planar = pixfmt::for_encoder(codec, format)?;
        // Field pictures: half-height progressive pictures at the field rate.
        let fields = match (field_coding, format.scan) {
            (FieldCoding::Pictures, Scan::Interlaced(order)) => {
                let field = FrameFormat {
                    height: format.height / 2,
                    scan: Scan::Progressive,
                    ..*format
                };
                field.validate()?;
                let first = order.first();
                let second = match first {
                    Parity::Top => Parity::Bottom,
                    Parity::Bottom => Parity::Top,
                };
                Some((field, [first, second], order))
            }
            _ => None,
        };
        let (height, picture_rate) = match &fields {
            Some((field, ..)) => (field.height, format.frame_rate.mul(Rational::integer(2))),
            None => (format.height, format.frame_rate),
        };
        let mut ctx = ffmpeg::codec::Context::new_with_codec(codec)
            .encoder()
            .video()
            .context(|| format!("creating the {name} encoder"))?;
        ctx.set_width(format.width);
        ctx.set_height(height);
        ctx.set_format(planar.pix);
        let time_base = meta::rational_to_ffmpeg(picture_rate.recip());
        ctx.set_time_base(time_base);
        ctx.set_frame_rate(Some(meta::rational_to_ffmpeg(picture_rate)));
        ctx.set_aspect_ratio(meta::rational_to_ffmpeg(format.par));
        ctx.set_color_range(meta::range_to_ffmpeg(format.range));
        let mut flags = CodecFlags::empty();
        if global_header {
            flags |= CodecFlags::GLOBAL_HEADER;
        }
        match field_coding {
            FieldCoding::None | FieldCoding::Pictures => {}
            FieldCoding::Dct => flags |= CodecFlags::INTERLACED_DCT,
            FieldCoding::DctMe => flags |= CodecFlags::INTERLACED_DCT | CodecFlags::INTERLACED_ME,
        }
        if let Some(q) = extra.qscale {
            flags |= CodecFlags::QSCALE;
            ctx.set_global_quality(i32::from(q) * ffmpeg::ffi::FF_QP2LAMBDA);
        }
        match pass {
            Pass::One => {}
            Pass::First => flags |= CodecFlags::PASS1,
            Pass::Second(stats) => {
                flags |= CodecFlags::PASS2;
                if !stats.is_empty() {
                    ffi::set_stats_in(&mut ctx, stats)
                        .context(|| "handing the encoder its first pass".into())?;
                }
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
        if let Some((.., order)) = &fields {
            // x265 writes the field SEI and VUI flags itself.
            let interlace = format!("interlace={}", crate::codec::field_order_name(*order));
            let params = match dict.get("x265-params") {
                Some(p) if !p.is_empty() => format!("{p}:{interlace}"),
                _ => interlace,
            };
            dict.set("x265-params", &params);
        }
        if let Some(path) = extra.stats_file {
            let path = path.to_string_lossy();
            let key = if name == "libx265" {
                "x265-stats"
            } else {
                "stats"
            };
            dict.set(key, &path);
        }
        let mut encoder = ctx
            .open_with(dict)
            .context(|| format!("opening the {name} encoder"))?;
        if matches!(pass, Pass::Second(s) if !s.is_empty()) {
            ffi::clear_stats_in(&mut encoder);
        }
        Ok(VideoEncoder {
            encoder,
            planar,
            format: FrameFormat {
                bit_depth: planar.depth,
                ..*format
            },
            fields: fields.map(|(field, parities, _)| {
                (
                    FrameFormat {
                        bit_depth: planar.depth,
                        ..field
                    },
                    parities,
                )
            }),
            time_base,
            picture_rate,
            next_pts: 0,
            name,
            dither: extra.dither,
        })
    }

    /// Opens a delivery codec, checking it's available.
    pub(crate) fn open_settings(
        format: &FrameFormat,
        settings: &EncoderSettings,
        global_header: bool,
        pass: &Pass,
        stats_file: Option<&Path>,
    ) -> Result<Self> {
        let codec = info::require_encoder(settings.codec.encoder_name())?;
        let coding = settings.field_coding(format.scan)?;
        let format = settings.coded_format(format);
        VideoEncoder::open_with(
            &format,
            codec,
            &settings.options,
            coding,
            global_header,
            pass,
            &OpenExtra {
                qscale: settings.qscale,
                dither: settings.dither,
                stats_file,
            },
        )
    }

    /// The format as coded (with the depth the codec stores).
    pub(crate) fn format(&self) -> &FrameFormat {
        &self.format
    }

    pub(crate) fn time_base(&self) -> ffmpeg::Rational {
        self.time_base
    }

    /// Pictures per second: the frame rate, or the field rate with field pictures.
    pub(crate) fn picture_rate(&self) -> Rational {
        self.picture_rate
    }

    pub(crate) fn context(&self) -> &ffmpeg::codec::Context {
        &self.encoder
    }

    /// Queues one frame; it gets the next frame number as its timestamp (or, with field
    /// pictures, its two fields get the next two).
    pub(crate) fn send(&mut self, frame: &Frame) -> Result<()> {
        let f = frame.format();
        let s = self.format;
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
        match self.fields {
            None => {
                let order = match s.scan {
                    Scan::Interlaced(order) => Some(order),
                    Scan::Progressive => None,
                };
                self.send_picture(frame, &s, order)
            }
            Some((field_format, parities)) => {
                let [top, bottom] = frame.split_fields();
                for parity in parities {
                    let field = if parity == Parity::Top { &top } else { &bottom };
                    let mut picture = Frame::new(field_format)?;
                    for (p, plane) in field.planes.iter().enumerate() {
                        *picture.plane_mut(p) = plane.clone();
                    }
                    // A field picture is flagged with its parity, as FFmpeg's decoder does.
                    let order = match parity {
                        Parity::Top => FieldOrder::Tff,
                        Parity::Bottom => FieldOrder::Bff,
                    };
                    self.send_picture(&picture, &field_format, Some(order))?;
                }
                Ok(())
            }
        }
    }

    fn send_picture(
        &mut self,
        picture: &Frame,
        s: &FrameFormat,
        order: Option<FieldOrder>,
    ) -> Result<()> {
        let mut video = pixfmt::export(picture, &self.planar, self.dither);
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

/// A file in the temporary directory, removed when dropped.
#[derive(Debug)]
pub(crate) struct TempFile(PathBuf);

impl TempFile {
    pub(crate) fn new(tag: &str, extension: &str) -> TempFile {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        TempFile(std::env::temp_dir().join(format!(
            "mrvs-{tag}-{}-{}.{extension}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        // x264 and x265 also write `<stats>.mbtree` and `<stats>.cutree` (and `.temp` copies).
        let _ = std::fs::remove_file(&self.0);
        for suffix in [
            ".mbtree",
            ".cutree",
            ".temp",
            ".mbtree.temp",
            ".cutree.temp",
        ] {
            let mut p = self.0.clone().into_os_string();
            p.push(suffix);
            let _ = std::fs::remove_file(p);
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
        assert_eq!(
            s(VideoCodec::X265)
                .interlace(InterlaceCoding::Fields)
                .field_coding(tff)
                .unwrap(),
            FieldCoding::Pictures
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
