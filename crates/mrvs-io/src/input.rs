//! Reading video files into `[DIGITAL-VIDEO]` frames.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use ffmpeg::media;
use ffmpeg::software::scaling;
use ffmpeg_the_third as ffmpeg;
use mrvs_core::Rational;
use mrvs_core::signal::{
    ChromaSiting, ColorModel, Colorimetry, Field, FieldOrder, Frame, FrameFormat, Parity, Range,
    Scan, Subsampling,
};

use mrvs_video::digital::shrink::Shrinker;

use crate::error::{Context, IoError, Result, is_again, unsupported};
use crate::meta;
use crate::pixfmt::{self, Planar};

/// Metadata to use instead of what the file says (or what MRVS would guess).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InputOverrides {
    pub colorimetry: Option<Colorimetry>,
    pub range: Option<Range>,
    pub scan: Option<Scan>,
    pub siting: Option<ChromaSiting>,
    pub par: Option<Rational>,
    pub frame_rate: Option<Rational>,
}

/// An audio stream of an input file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioStreamInfo {
    /// Stream index in the file.
    pub index: usize,
    /// FFmpeg codec name, e.g. `pcm_s16le` or `aac`.
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u32,
}

/// A video file being decoded into `[DIGITAL-VIDEO]` frames.
///
/// The frame rate is assumed constant. Metadata comes from the stream's codec parameters and
/// the first decoded frame (whose interlace flags win over the stream's field order); missing
/// values are guessed from the frame size and codec, and [`InputOverrides`] replace any of
/// them.
///
/// Field-coded HEVC (each field a half-height picture, as x265's `interlace=tff|bff` writes
/// it) is decoded by FFmpeg as separate fields, flagged with their parity; they are woven back
/// into interlaced frames at half the picture rate.
pub struct Input {
    path: PathBuf,
    ictx: ffmpeg::format::context::Input,
    stream: usize,
    decoder: ffmpeg::decoder::Video,
    scaler: Option<crate::ffi::Scaler>,
    planar: Planar,
    format: FrameFormat,
    /// Field-coded input: the format of one field picture.
    field_format: Option<FrameFormat>,
    /// Shrinks each picture as it is imported (see [`Input::set_shrink`]).
    shrink: Option<Shrinker>,
    pending: VecDeque<ffmpeg::frame::Video>,
    eof_sent: bool,
    done: bool,
    start_time: Option<f64>,
    expected_frames: Option<u64>,
    audio: Vec<AudioStreamInfo>,
    /// For seeking: the stream's time base, its own frame rate (what its timestamps step by,
    /// whatever an override says) and the first frame's timestamp.
    time_base: f64,
    stream_rate: Option<Rational>,
    first_ts: Option<i64>,
}

/// How many frame threads to decode pictures of `width` × `height` with: each holds its own
/// picture and references, so large pictures get fewer (`0`: FFmpeg's own choice, one per
/// core).
fn decoder_threads(width: u32, height: u32) -> usize {
    let pixels = u64::from(width) * u64::from(height);
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    if pixels <= 1920 * 1080 {
        0
    } else if pixels <= 4096 * 2160 {
        cores.min(8)
    } else {
        cores.min(4)
    }
}

impl Input {
    /// Opens `path` and decodes its first video frame to learn its format.
    pub fn open(path: impl AsRef<Path>, overrides: &InputOverrides) -> Result<Input> {
        let path = path.as_ref().to_path_buf();
        crate::init().context(|| "initialising FFmpeg".into())?;
        let ictx = match ffmpeg::format::input(&path) {
            Ok(ictx) => ictx,
            Err(ffmpeg::Error::InvalidData) => return Err(IoError::NoVideoStream(path)),
            Err(source) => {
                return Err(IoError::Ffmpeg {
                    context: format!("opening {}", path.display()),
                    source,
                });
            }
        };
        let video = ictx
            .streams()
            .best(media::Type::Video)
            .ok_or_else(|| IoError::NoVideoStream(path.clone()))?;
        let stream = video.index();
        let params = video.parameters();
        let codec_id = params.id();
        let tb = video.time_base();
        let to_secs = |ts: i64| f64::from(tb) * ts as f64;
        let start_time = (video.start_time() != ffmpeg::ffi::AV_NOPTS_VALUE)
            .then(|| to_secs(video.start_time()));
        let stream_rate = meta::rational_from_ffmpeg(params.framerate()).or_else(|| {
            meta::stream_frame_rate(
                meta::rational_from_ffmpeg(video.avg_frame_rate()),
                meta::rational_from_ffmpeg(video.rate()),
            )
        });
        let frame_rate = overrides.frame_rate.or(stream_rate).ok_or_else(|| {
            unsupported(format!(
                "{} doesn't say its frame rate; set it explicitly",
                path.display()
            ))
        })?;
        let expected_frames = if video.frames() > 0 {
            Some(video.frames() as u64)
        } else if video.duration() > 0 {
            Some((to_secs(video.duration()) * frame_rate.to_f64()).round() as u64)
        } else if ictx.duration() > 0 {
            let secs = ictx.duration() as f64 / f64::from(ffmpeg::ffi::AV_TIME_BASE);
            Some((secs * frame_rate.to_f64()).round() as u64)
        } else {
            None
        };
        let par = overrides
            .par
            .or_else(|| meta::rational_from_ffmpeg(params.sample_aspect_ratio()))
            .or_else(|| meta::rational_from_ffmpeg(video.sample_aspect_ratio()));
        let declared = (
            meta::range_from_ffmpeg(params.color_range()),
            meta::colorimetry_from_ffmpeg(params.color_primaries(), params.color_space()),
            meta::scan_from_ffmpeg(params.field_order()),
            meta::siting_from_ffmpeg(params.chroma_location()),
        );
        let threads = decoder_threads(params.width(), params.height());
        let mut ctx = ffmpeg::codec::Context::from_parameters(params)
            .context(|| "reading the video stream's parameters".into())?;
        ctx.set_threading(ffmpeg::threading::Config {
            kind: ffmpeg::threading::Type::Frame,
            count: threads,
        });
        let decoder = ctx
            .decoder()
            .video()
            .context(|| format!("opening the {codec_id:?} decoder"))?;
        let audio = ictx
            .streams()
            .filter(|s| s.parameters().medium() == media::Type::Audio)
            .map(|s| {
                let p = s.parameters();
                AudioStreamInfo {
                    index: s.index(),
                    codec: ffmpeg::decoder::find(p.id())
                        .map(|c| c.name().to_string())
                        .unwrap_or_else(|| format!("{:?}", p.id()).to_lowercase()),
                    sample_rate: p.sample_rate(),
                    channels: p.ch_layout().channels(),
                }
            })
            .collect();

        let mut input = Input {
            path,
            ictx,
            stream,
            decoder,
            scaler: None,
            planar: pixfmt::planar(ffmpeg::format::Pixel::YUV420P).expect("in the table"),
            // Replaced below once the first frame is decoded.
            format: FrameFormat {
                width: 0,
                height: 0,
                color_model: ColorModel::YCbCr,
                subsampling: Subsampling::S420,
                siting: ChromaSiting::Left,
                bit_depth: 8,
                range: Range::Limited,
                colorimetry: Colorimetry::Bt709,
                scan: Scan::Progressive,
                frame_rate,
                par: Rational::ONE,
            },
            field_format: None,
            shrink: None,
            pending: VecDeque::new(),
            eof_sent: false,
            done: false,
            start_time,
            expected_frames,
            audio,
            time_base: f64::from(tb),
            stream_rate,
            first_ts: None,
        };
        if !input.decode_more()? {
            return Err(unsupported(format!(
                "{} has no decodable video frames",
                input.path.display()
            )));
        }
        // Field-coded HEVC: pictures flagged interlaced, alternating in parity.
        let mut field_order = None;
        if codec_id == ffmpeg::codec::Id::HEVC
            && let Some(first) = crate::ffi::interlaced(&input.pending[0])
        {
            if input.pending.len() < 2 {
                input.decode_more()?;
            }
            if let Some(second) = input.pending.get(1).and_then(crate::ffi::interlaced)
                && second != first
            {
                // A picture flagged top-field-first is a top field.
                field_order = Some(first);
            }
        }
        input.first_ts = input.pending[0].timestamp();
        let first = &input.pending[0];
        let pix = first.format();
        let planar = pixfmt::import_target(pix)
            .ok_or_else(|| unsupported(format!("pixel format {pix:?} can't be imported")))?;
        let (width, picture_height) = (first.width(), first.height());
        let height = match field_order {
            Some(_) => 2 * picture_height,
            None => picture_height,
        };
        if planar.pix != pix {
            let flags =
                scaling::Flags::POINT | scaling::Flags::ACCURATE_RND | scaling::Flags::BITEXACT;
            input.scaler = Some(crate::ffi::Scaler(
                scaling::Context::get(
                    pix,
                    width,
                    picture_height,
                    planar.pix,
                    width,
                    picture_height,
                    flags,
                )
                .context(|| format!("converting {pix:?} to {:?}", planar.pix))?,
            ));
        }
        let (range, colorimetry, scan, siting) = declared;
        let range = overrides
            .range
            .or(range)
            .or_else(|| meta::range_from_ffmpeg(first.color_range()))
            .unwrap_or(if planar.full_range || planar.model == ColorModel::Rgb {
                Range::Full
            } else {
                Range::Limited
            });
        let colorimetry = overrides
            .colorimetry
            .or(colorimetry)
            .or_else(|| meta::colorimetry_from_ffmpeg(first.color_primaries(), first.color_space()))
            .unwrap_or_else(|| meta::guess_colorimetry(height));
        // A frame flagged interlaced knows its own field order (from the picture headers); the
        // stream's field order can be a parser's guess (H.264 without a container field atom
        // reads as TT). Progressive pictures can still carry woven fields the stream declares.
        let scan = overrides
            .scan
            .or(field_order.map(Scan::Interlaced))
            .or(crate::ffi::interlaced(first).map(Scan::Interlaced))
            .or(scan)
            .unwrap_or(Scan::Progressive);
        // The stream's rate is the field rate.
        let frame_rate = match (field_order, overrides.frame_rate) {
            (Some(_), None) => frame_rate.div(Rational::integer(2)),
            _ => frame_rate,
        };
        if field_order.is_some() {
            input.expected_frames = input.expected_frames.map(|n| n / 2);
        }
        let siting = match planar.subsampling {
            Subsampling::S444 => ChromaSiting::Left,
            // FFmpeg has no name for DV 625's line-sequential chroma and reports it as top-left.
            Subsampling::S420 if codec_id == ffmpeg::codec::Id::DVVIDEO => {
                overrides.siting.unwrap_or(ChromaSiting::DvPal420)
            }
            sub => overrides
                .siting
                .or(siting)
                .or_else(|| meta::siting_from_ffmpeg(first.chroma_location()))
                .unwrap_or_else(|| meta::default_siting(codec_id, sub)),
        };
        let siting = match siting {
            ChromaSiting::DvPal420 if planar.subsampling != Subsampling::S420 => ChromaSiting::Left,
            // Without vertical subsampling, top-left siting is left siting.
            ChromaSiting::TopLeft if planar.subsampling.factors().1 == 1 => ChromaSiting::Left,
            s => s,
        };
        let par = par
            .or_else(|| meta::rational_from_ffmpeg(first.aspect_ratio()))
            .unwrap_or(Rational::ONE);
        input.format = FrameFormat {
            width,
            height,
            color_model: planar.model,
            subsampling: planar.subsampling,
            siting,
            bit_depth: planar.depth,
            range,
            colorimetry,
            scan,
            frame_rate,
            par,
        };
        input.format.validate()?;
        if field_order.is_some() {
            let field = FrameFormat {
                height: picture_height,
                scan: Scan::Progressive,
                ..input.format
            };
            field.validate()?;
            input.field_format = Some(field);
        }
        input.planar = planar;
        Ok(input)
    }

    /// The format of every frame [`Input::next_frame`] returns: the stream's, or its shrunk
    /// size after [`Input::set_shrink`].
    pub fn format(&self) -> &FrameFormat {
        match &self.shrink {
            Some(shrinker) => shrinker.output(),
            None => &self.format,
        }
    }

    /// Shrinks every picture by the whole factor `k` as it is imported (1: not at all), so a
    /// picture much larger than it needs to be is never held at full size (see
    /// [`mrvs_video::digital::shrink`]). Progressive, frame-coded streams only.
    pub fn set_shrink(&mut self, k: u32) -> Result<()> {
        if k <= 1 {
            self.shrink = None;
            return Ok(());
        }
        if self.field_format.is_some() || self.format.scan != Scan::Progressive {
            return Err(unsupported(
                "only progressive pictures can be shrunk on import",
            ));
        }
        self.shrink = Some(Shrinker::new(self.format, k)?);
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The number of frames the container declares (or its duration implies), if known.
    pub fn expected_frames(&self) -> Option<u64> {
        self.expected_frames
    }

    /// The video stream's start time in seconds, if the container gives one. Audio is synced
    /// relative to it.
    pub fn start_time(&self) -> Option<f64> {
        self.start_time
    }

    /// The file's audio streams (passed through by [`crate::Writer`], not decoded here).
    pub fn audio_streams(&self) -> &[AudioStreamInfo] {
        &self.audio
    }

    /// The next frame in display order, or `None` at the end.
    pub fn next_frame(&mut self) -> Result<Option<Frame>> {
        let Some(field_format) = self.field_format else {
            if self.pending.is_empty() && !self.decode_more()? {
                return Ok(None);
            }
            let decoded = self
                .pending
                .pop_front()
                .expect("decode_more queued a frame");
            return self.import(&decoded, self.format).map(Some);
        };
        // Field pictures: two per frame (a last, unpaired field is dropped).
        while self.pending.len() < 2 {
            if !self.decode_more()? {
                return Ok(None);
            }
        }
        let mut fields = Vec::with_capacity(2);
        for _ in 0..2 {
            let decoded = self.pending.pop_front().expect("two queued");
            let parity = match crate::ffi::interlaced(&decoded) {
                Some(FieldOrder::Tff) => Parity::Top,
                Some(FieldOrder::Bff) => Parity::Bottom,
                None => return Err(unsupported("a field-coded stream has an unflagged picture")),
            };
            let picture = self.import(&decoded, field_format)?;
            fields.push(Field {
                parity,
                planes: [0, 1, 2].map(|p| picture.plane(p).clone()),
            });
        }
        let (top, bottom) = match fields[0].parity {
            Parity::Top => (&fields[0], &fields[1]),
            Parity::Bottom => (&fields[1], &fields[0]),
        };
        if top.parity == bottom.parity {
            return Err(unsupported(
                "a field-coded stream has two fields of the same parity in a row",
            ));
        }
        Ok(Some(Frame::weave(self.format, top, bottom)?))
    }

    /// Copies a decoded picture into a frame of `format` (its size), shrunk if
    /// [`Input::set_shrink`] says so.
    fn import(&mut self, decoded: &ffmpeg::frame::Video, format: FrameFormat) -> Result<Frame> {
        let mut converted = ffmpeg::frame::Video::empty();
        let picture = match &mut self.scaler {
            Some(scaler) => {
                scaler
                    .0
                    .run(decoded, &mut converted)
                    .context(|| "converting the pixel format".into())?;
                &converted
            }
            None => {
                if decoded.format() != self.planar.pix {
                    return Err(unsupported("pixel format changed mid-stream"));
                }
                decoded
            }
        };
        match &self.shrink {
            Some(shrinker) => pixfmt::import_shrunk(picture, &self.planar, shrinker),
            None => pixfmt::import(picture, &self.planar, format),
        }
    }

    /// Decodes and discards the next frame (cheaper than [`Input::next_frame`]: no pixel
    /// conversion). Returns false at the end.
    pub fn skip_frame(&mut self) -> Result<bool> {
        let pictures = if self.field_format.is_some() { 2 } else { 1 };
        while self.pending.len() < pictures {
            if !self.decode_more()? {
                return Ok(false);
            }
        }
        self.pending.drain(..pictures);
        Ok(true)
    }

    /// Moves so that the next frame is frame `n` (counted from the first, as
    /// [`Input::skip_frame`] counts), by seeking to the keyframe before it and decoding from
    /// there: the same frames as skipping, without decoding the whole file up to `n`. Frames are
    /// found by their timestamps, so this needs a constant-rate stream that has them.
    ///
    /// Returns false when it can't land on frame `n` exactly (no timestamps, field-coded
    /// pictures, a container that can't seek, or a seek that went past `n`); the input is then
    /// at an unknown position, and the caller should open the file again and skip.
    pub fn seek_to_frame(&mut self, n: u64) -> Result<bool> {
        let (Some(first_ts), Some(rate)) = (self.first_ts, self.stream_rate) else {
            return Ok(false);
        };
        if self.field_format.is_some() || self.time_base <= 0.0 {
            return Ok(false);
        }
        let (fps, time_base) = (rate.to_f64(), self.time_base);
        let index = |ts: i64| ((ts - first_ts) as f64 * time_base * fps).round() as i64;
        let target_s = first_ts as f64 * self.time_base + n as f64 / fps;
        // Half a frame early, so rounding can't put the keyframe we want past the target.
        let target = ((target_s - 0.5 / fps) * f64::from(ffmpeg::ffi::AV_TIME_BASE)) as i64;
        if self.ictx.seek(target, ..=target).is_err() {
            return Ok(false);
        }
        self.decoder.flush();
        self.pending.clear();
        self.eof_sent = false;
        self.done = false;
        loop {
            if self.pending.is_empty() && !self.decode_more()? {
                return Ok(false);
            }
            let Some(ts) = self.pending[0].timestamp() else {
                return Ok(false);
            };
            match index(ts).cmp(&(n as i64)) {
                std::cmp::Ordering::Less => {
                    self.pending.pop_front();
                }
                std::cmp::Ordering::Equal => return Ok(true),
                std::cmp::Ordering::Greater => return Ok(false),
            }
        }
    }

    /// Decodes until at least one frame is queued. Returns false at the end of the stream.
    /// Damaged packets are skipped (the decoder conceals what it can).
    fn decode_more(&mut self) -> Result<bool> {
        if self.done {
            return Ok(false);
        }
        let mut packet = ffmpeg::Packet::empty();
        loop {
            let mut frame = ffmpeg::frame::Video::empty();
            match self.decoder.receive_frame(&mut frame) {
                Ok(()) => {
                    self.pending.push_back(frame);
                    return Ok(true);
                }
                Err(ffmpeg::Error::Eof) => {
                    self.done = true;
                    return Ok(false);
                }
                Err(e) if is_again(&e) => {}
                Err(source) => {
                    return Err(IoError::Ffmpeg {
                        context: format!("decoding {}", self.path.display()),
                        source,
                    });
                }
            }
            if self.eof_sent {
                // Drained: receive_frame should have said Eof; don't spin.
                self.done = true;
                return Ok(false);
            }
            match packet.read(&mut self.ictx) {
                Ok(()) => {
                    if packet.stream() == self.stream {
                        match self.decoder.send_packet(&packet) {
                            Ok(()) | Err(ffmpeg::Error::InvalidData) => {}
                            Err(e) if is_again(&e) => {}
                            Err(source) => {
                                return Err(IoError::Ffmpeg {
                                    context: format!("decoding {}", self.path.display()),
                                    source,
                                });
                            }
                        }
                    }
                }
                Err(ffmpeg::Error::Eof) => {
                    self.decoder
                        .send_eof()
                        .context(|| "flushing the video decoder".into())?;
                    self.eof_sent = true;
                }
                Err(source) => {
                    return Err(IoError::Ffmpeg {
                        context: format!("reading {}", self.path.display()),
                        source,
                    });
                }
            }
        }
    }
}

impl std::fmt::Debug for Input {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Input")
            .field("path", &self.path)
            .field("format", &self.format)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::decoder_threads;

    #[test]
    fn fewer_decoder_threads_for_large_pictures() {
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        assert_eq!(decoder_threads(720, 576), 0);
        assert_eq!(decoder_threads(1920, 1080), 0);
        assert_eq!(decoder_threads(3840, 2160), cores.min(8));
        assert_eq!(decoder_threads(7680, 4320), cores.min(4));
    }
}
