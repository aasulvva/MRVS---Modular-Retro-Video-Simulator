//! Audio pass-through, for outputs without the graph's audio: the [`crate::Writer`] re-reads
//! the source file's audio and copies or conforms it, keeping it in sync with the video by
//! timing everything from the source video's start.

use std::collections::VecDeque;
use std::path::PathBuf;

use ffmpeg::codec::Id;
use ffmpeg::{ChannelLayout, filter, media};
use ffmpeg_the_third as ffmpeg;

use crate::error::{Context, IoError, Result, is_again, unsupported};
use crate::mux::Container;
use crate::{ffi, info};

/// Where a written file's audio comes from.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioSource {
    /// The file the video came from (or any file with audio).
    pub path: PathBuf,
    /// The audio stream to use; `None` picks FFmpeg's best audio stream.
    pub stream: Option<usize>,
    pub mode: AudioMode,
    /// The codec written: the source's (copied) when the container takes it, or one chosen.
    pub codec: AudioCodec,
    /// Where the written video starts, in seconds after the source video's first frame (in
    /// source time), when the pipeline skipped the frames before it (`mrvs render --range`).
    /// Audio before it is dropped.
    pub start: f64,
}

impl AudioSource {
    /// Copies the audio as it is: for pipelines that keep the running time (including
    /// standards conversions that repeat or blend frames to change the rate).
    pub fn copy(path: impl Into<PathBuf>) -> Self {
        AudioSource {
            path: path.into(),
            stream: None,
            mode: AudioMode::Copy,
            codec: AudioCodec::Auto,
            start: 0.0,
        }
    }

    /// Speeds the audio up by `speed` (output rate ÷ source rate): for pipelines that keep
    /// every frame and change the frame rate, like a 24 → 25 fps PAL speed-up.
    pub fn conform(path: impl Into<PathBuf>, speed: f64, pitch: Pitch) -> Self {
        AudioSource {
            path: path.into(),
            stream: None,
            mode: AudioMode::Conform { speed, pitch },
            codec: AudioCodec::Auto,
            start: 0.0,
        }
    }

    /// Starts the audio `seconds` after the source video's first frame (see
    /// [`AudioSource::start`]).
    pub fn starting_at(mut self, seconds: f64) -> Self {
        self.start = seconds;
        self
    }

    /// Writes `codec` (see [`AudioSource::codec`]).
    pub fn codec(mut self, codec: AudioCodec) -> Self {
        self.codec = codec;
        self
    }
}

/// The audio codec a file gets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum AudioCodec {
    /// The source's, copied, when the container takes it; otherwise the container's own
    /// (PCM in MKV, MOV and MXF, AAC in MP4, …).
    #[default]
    Auto,
    /// Uncompressed: 16-bit, or 24-bit from deeper sources (MKV, MOV, MXF). PCM sources the
    /// container takes are copied.
    Pcm,
    /// AAC (MP4, MOV, MKV, TS). AAC sources are copied.
    Aac,
}

impl AudioCodec {
    /// Checks that `container` takes this codec.
    pub fn check(self, container: Container) -> Result<()> {
        let ok = match self {
            AudioCodec::Auto => true,
            AudioCodec::Pcm => {
                matches!(container, Container::Mkv | Container::Mov | Container::Mxf)
            }
            AudioCodec::Aac => matches!(
                container,
                Container::Mkv | Container::Mp4 | Container::Mov | Container::MpegTs
            ),
        };
        if ok {
            Ok(())
        } else {
            Err(unsupported(format!(
                "{} audio can't go in .{}; use {}",
                match self {
                    AudioCodec::Pcm => "PCM",
                    _ => "AAC",
                },
                container.extension(),
                match self {
                    AudioCodec::Pcm => "mkv, mov or mxf",
                    _ => "mp4, mov, mkv or m2t",
                }
            )))
        }
    }

    /// Whether a source codec is already this one (and can be copied).
    fn is(self, id: Id) -> bool {
        match self {
            AudioCodec::Auto => true,
            AudioCodec::Pcm => matches!(
                id,
                Id::PCM_S16LE | Id::PCM_S16BE | Id::PCM_S24LE | Id::PCM_S24BE
            ),
            AudioCodec::Aac => id == Id::AAC,
        }
    }
}

/// How audio follows the video.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AudioMode {
    /// Same timing as the source. Packets are copied untouched when the container takes the
    /// codec, otherwise decoded and re-encoded.
    Copy,
    /// Played `speed` times faster (always re-encoded).
    Conform { speed: f64, pitch: Pitch },
}

/// What a conform does to pitch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pitch {
    /// Resample, so pitch rises with speed, as with a real PAL speed-up (`asetrate`).
    Shift,
    /// Time-stretch, keeping pitch (`atempo`).
    Preserve,
}

/// Whether `container` can carry this audio as it is.
fn copy_ok(container: Container, id: Id, rate: u32, channels: u32) -> bool {
    use Id::*;
    match container {
        Container::Mkv => matches!(
            id,
            PCM_S16LE
                | PCM_S24LE
                | PCM_S32LE
                | PCM_F32LE
                | AAC
                | AC3
                | EAC3
                | MP2
                | MP3
                | FLAC
                | OPUS
                | VORBIS
                | DTS
                | TRUEHD
                | ALAC
        ),
        Container::Mov => matches!(
            id,
            PCM_S16LE
                | PCM_S16BE
                | PCM_S24LE
                | PCM_S24BE
                | PCM_S32LE
                | PCM_S32BE
                | PCM_F32LE
                | PCM_F32BE
                | AAC
                | AC3
                | EAC3
                | MP3
                | ALAC
        ),
        Container::Mp4 => matches!(id, AAC | AC3 | EAC3 | MP3 | ALAC | FLAC | OPUS),
        Container::Mxf => matches!(id, PCM_S16LE | PCM_S24LE) && rate == 48_000,
        Container::Dv => id == PCM_S16LE && rate == 48_000 && channels == 2,
        Container::Vob => matches!(id, AC3 | MP2),
        Container::Mpg => matches!(id, MP2 | MP3),
        // The White Book's audio (and IEC 62107's): MPEG-1 Layer II at 44.1 kHz.
        Container::Vcd | Container::Svcd => id == MP2 && rate == 44_100 && channels <= 2,
        Container::MpegTs => matches!(id, MP2 | MP3 | AAC | AC3 | EAC3),
        Container::M2v => false,
    }
}

/// Whether [`AudioMode::Copy`] writes `source`'s audio into `container` untouched (rather than
/// re-encoding it to the container's own codec), without creating anything. `Ok(None)` if the
/// source has no audio.
pub fn audio_copies(source: &AudioSource, container: Container) -> Result<Option<bool>> {
    crate::init().context(|| "initialising FFmpeg".into())?;
    let ictx = open_source(source)?;
    Ok(audio_stream(&ictx, source)?.map(|stream| {
        let params = stream.parameters();
        copy_ok(
            container,
            params.id(),
            params.sample_rate(),
            params.ch_layout().channels(),
        )
    }))
}

fn open_source(source: &AudioSource) -> Result<ffmpeg::format::context::Input> {
    ffmpeg::format::input(&source.path)
        .context(|| format!("opening {} for its audio", source.path.display()))
}

/// The source's audio stream: the one it names, or FFmpeg's best (`None` if there is none).
fn audio_stream<'a>(
    ictx: &'a ffmpeg::format::context::Input,
    source: &AudioSource,
) -> Result<Option<ffmpeg::format::stream::Stream<'a>>> {
    Ok(match source.stream {
        Some(i) => Some(
            ictx.stream(i)
                .filter(|s| s.parameters().medium() == media::Type::Audio)
                .ok_or_else(|| {
                    unsupported(format!(
                        "stream {i} of {} isn't audio",
                        source.path.display()
                    ))
                })?,
        ),
        None => ictx.streams().best(media::Type::Audio),
    })
}

/// The codec, rate and channels audio is re-encoded to for a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) codec: &'static str,
    /// `None`: keep the source rate if the codec takes it, else 48 kHz.
    pub(crate) rate: Option<u32>,
    /// Channel counts the container takes (the source's is clamped into this range).
    pub(crate) channels: (u32, u32),
    /// Bits per second per channel, for lossy codecs.
    pub(crate) bit_rate_per_channel: usize,
}

/// `source_bits` is the source's bytes per sample (2 or less: 16-bit PCM, else 24-bit).
pub(crate) fn transcode_target(
    container: Container,
    codec: AudioCodec,
    source_bits: usize,
) -> Target {
    let pcm = if source_bits <= 2 {
        "pcm_s16le"
    } else {
        "pcm_s24le"
    };
    let t = |codec, rate, channels, bit_rate_per_channel| Target {
        codec,
        rate,
        channels,
        bit_rate_per_channel,
    };
    match (codec, container) {
        (AudioCodec::Pcm, Container::Mxf) => return t("pcm_s24le", Some(48_000), (1, 8), 0),
        (AudioCodec::Pcm, _) => return t(pcm, None, (1, 8), 0),
        (AudioCodec::Aac, _) => return t("aac", None, (1, 8), 96_000),
        (AudioCodec::Auto, _) => {}
    }
    match container {
        Container::Mkv | Container::Mov => t(pcm, None, (1, 8), 0),
        Container::Mxf => t("pcm_s24le", Some(48_000), (1, 8), 0),
        Container::Mp4 => t("aac", None, (1, 8), 96_000),
        // DV carries exactly one stereo pair.
        Container::Dv => t("pcm_s16le", Some(48_000), (2, 2), 0),
        Container::Vob => t("ac3", Some(48_000), (1, 6), 96_000),
        // `Writer::create` refuses audio for .m2v before it gets here.
        Container::Mpg | Container::MpegTs | Container::M2v => t("mp2", None, (1, 2), 112_000),
        // 224 kbit/s stereo, as a Video CD has it.
        Container::Vcd | Container::Svcd => t("mp2", Some(44_100), (2, 2), 112_000),
    }
}

/// An audio stream being passed through to an output file.
pub(crate) struct AudioTrack {
    path: PathBuf,
    ictx: ffmpeg::format::context::Input,
    in_index: usize,
    in_tb: ffmpeg::Rational,
    video_start: f64,
    out_index: usize,
    out_tb: ffmpeg::Rational,
    mode: Mode,
    queue: VecDeque<ffmpeg::Packet>,
    input_done: bool,
}

enum Mode {
    /// Packets copied; `start` is the source video's start in the audio time base.
    Copy {
        start: i64,
    },
    Transcode(Box<Transcoder>),
}

impl AudioTrack {
    /// Opens the source's audio and adds its output stream to `octx` (before the header is
    /// written). `Ok(None)` if the source has no audio. With `force_copy`, [`AudioMode::Copy`]
    /// copies the packets even when MRVS doesn't list the codec for `container` (for Matroska
    /// sidecars, which take any audio codec FFmpeg can mux).
    pub(crate) fn open(
        source: &AudioSource,
        octx: &mut ffmpeg::format::context::Output,
        container: Container,
        force_copy: bool,
    ) -> Result<Option<AudioTrack>> {
        let path = source.path.clone();
        let ictx = open_source(source)?;
        let Some(stream) = audio_stream(&ictx, source)? else {
            return Ok(None);
        };
        if !(source.start.is_finite() && source.start >= 0.0) {
            return Err(unsupported(format!(
                "audio start {} isn't a time",
                source.start
            )));
        }
        // The source time of the output's first frame.
        let video_start = ictx
            .streams()
            .best(media::Type::Video)
            .filter(|v| v.start_time() != ffmpeg::ffi::AV_NOPTS_VALUE)
            .map_or(0.0, |v| f64::from(v.time_base()) * v.start_time() as f64)
            + source.start;
        let in_index = stream.index();
        let in_tb = stream.time_base();
        let params = stream.parameters();
        let (id, rate, channels) = (
            params.id(),
            params.sample_rate(),
            params.ch_layout().channels(),
        );
        let global_header = octx
            .format()
            .flags()
            .contains(ffmpeg::format::Flags::GLOBAL_HEADER);

        let (mode, out_index) = match source.mode {
            AudioMode::Copy
                if force_copy
                    || (source.codec.is(id) && copy_ok(container, id, rate, channels)) =>
            {
                let mut out = octx
                    .add_stream(ffmpeg::encoder::find(Id::None))
                    .context(|| "adding the audio stream".into())?;
                out.set_parameters(params);
                ffi::clear_codec_tag(&mut out);
                out.set_time_base(in_tb);
                let start = (video_start / f64::from(in_tb)).round() as i64;
                (Mode::Copy { start }, out.index())
            }
            mode => {
                let effect = match mode {
                    AudioMode::Copy => None,
                    AudioMode::Conform { speed, pitch } => {
                        if !(speed.is_finite() && speed > 0.0) {
                            return Err(unsupported(format!("audio speed {speed} isn't positive")));
                        }
                        Some(match pitch {
                            Pitch::Shift => Effect::SetRate(speed),
                            Pitch::Preserve if (0.5..=100.0).contains(&speed) => {
                                Effect::Tempo(speed)
                            }
                            Pitch::Preserve => {
                                return Err(unsupported(format!(
                                    "time-stretching by {speed} (atempo takes 0.5–100)"
                                )));
                            }
                        })
                    }
                };
                let decoder = ffmpeg::codec::Context::from_parameters(params)
                    .and_then(|c| c.decoder().audio())
                    .context(|| format!("opening the {id:?} audio decoder"))?;
                let transcoder =
                    Transcoder::new(decoder, container, source.codec, effect, global_header)?;
                let mut out = octx
                    .add_stream(ffmpeg::encoder::find(Id::None))
                    .context(|| "adding the audio stream".into())?;
                out.copy_parameters_from_context(&transcoder.encoder);
                out.set_time_base(ffmpeg::Rational::new(1, transcoder.out_rate as i32));
                (Mode::Transcode(Box::new(transcoder)), out.index())
            }
        };
        Ok(Some(AudioTrack {
            path,
            ictx,
            in_index,
            in_tb,
            video_start,
            out_index,
            out_tb: ffmpeg::Rational::new(1, 1),
            mode,
            queue: VecDeque::new(),
            input_done: false,
        }))
    }

    /// Reads the output stream's final time base, once the header is written.
    pub(crate) fn started(&mut self, octx: &ffmpeg::format::context::Output) {
        if let Some(stream) = octx.stream(self.out_index) {
            self.out_tb = stream.time_base();
        }
    }

    /// Writes the audio that starts before `until` seconds (output time).
    pub(crate) fn write_until(
        &mut self,
        octx: &mut ffmpeg::format::context::Output,
        until: f64,
    ) -> Result<()> {
        loop {
            if let Some(packet) = self.queue.front() {
                let ts = packet.pts().or(packet.dts()).unwrap_or(0);
                if ts as f64 * f64::from(self.out_tb) >= until {
                    return Ok(());
                }
                let packet = self.queue.pop_front().expect("front exists");
                packet
                    .write_interleaved(octx)
                    .context(|| "writing audio".into())?;
            } else if self.input_done {
                return Ok(());
            } else {
                self.produce()?;
            }
        }
    }

    /// Reads one packet of the source (or flushes at its end), queueing output packets.
    fn produce(&mut self) -> Result<()> {
        let mut packet = ffmpeg::Packet::empty();
        match packet.read(&mut self.ictx) {
            Ok(()) if packet.stream() != self.in_index => Ok(()),
            Ok(()) => match &mut self.mode {
                Mode::Copy { start } => {
                    let Some(pts) = packet.pts() else {
                        return Ok(());
                    };
                    if pts < *start {
                        return Ok(()); // Before the video starts.
                    }
                    packet.set_pts(Some(pts - *start));
                    packet.set_dts(packet.dts().map(|d| d - *start));
                    packet.rescale_ts(self.in_tb, self.out_tb);
                    packet.set_stream(self.out_index);
                    packet.set_position(-1);
                    self.queue.push_back(packet);
                    Ok(())
                }
                Mode::Transcode(t) => {
                    t.decode(Some(&packet), self.in_tb, self.video_start)?;
                    t.take_packets(&mut self.queue, self.out_index, self.out_tb);
                    Ok(())
                }
            },
            Err(ffmpeg::Error::Eof) => {
                if let Mode::Transcode(t) = &mut self.mode {
                    t.decode(None, self.in_tb, self.video_start)?;
                    t.take_packets(&mut self.queue, self.out_index, self.out_tb);
                }
                self.input_done = true;
                Ok(())
            }
            Err(source) => Err(IoError::Ffmpeg {
                context: format!("reading audio from {}", self.path.display()),
                source,
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Effect {
    SetRate(f64),
    Tempo(f64),
}

impl Effect {
    fn speed(self) -> f64 {
        match self {
            Effect::SetRate(s) | Effect::Tempo(s) => s,
        }
    }
}

/// Decode → filter (trim, speed, resample, format) → encode. Output timestamps count samples
/// from the source video's start, so the audio can't drift from the video.
struct Transcoder {
    decoder: ffmpeg::decoder::Audio,
    encoder: ffmpeg::encoder::audio::Encoder,
    graph: Option<filter::Graph>,
    effect: Option<Effect>,
    out_rate: u32,
    out_format: ffmpeg::format::Sample,
    out_layout: String,
    frame_size: Option<u32>,
    /// Samples fed to the graph (its input timestamps).
    in_samples: i64,
    /// Output timestamp of the next encoded sample, in 1/out_rate.
    next_pts: i64,
    packets: Vec<ffmpeg::Packet>,
}

impl Transcoder {
    fn new(
        decoder: ffmpeg::decoder::Audio,
        container: Container,
        codec: AudioCodec,
        effect: Option<Effect>,
        global_header: bool,
    ) -> Result<Self> {
        codec.check(container)?;
        let target = transcode_target(container, codec, decoder.format().bytes());
        let codec = info::require_encoder(target.codec)?;
        let audio_codec = codec
            .audio()
            .ok_or_else(|| unsupported(format!("{} isn't an audio encoder", target.codec)))?;
        let source_rate = decoder.rate();
        let out_rate = target.rate.unwrap_or_else(|| {
            let ok = audio_codec
                .rates()
                .is_none_or(|mut rates| rates.any(|r| r as u32 == source_rate));
            if ok && source_rate > 0 {
                source_rate
            } else {
                48_000
            }
        });
        let out_format = audio_codec
            .formats()
            .and_then(|mut f| f.next())
            .ok_or_else(|| unsupported(format!("{} lists no sample formats", target.codec)))?;
        let (min, max) = target.channels;
        let channels = decoder.ch_layout().channels().clamp(min, max);
        let layout = ChannelLayout::default_for_channels(channels);
        let mut ctx = ffmpeg::codec::Context::new_with_codec(codec)
            .encoder()
            .audio()
            .context(|| format!("creating the {} encoder", target.codec))?;
        ctx.set_rate(out_rate as i32);
        ctx.set_format(out_format);
        ctx.set_ch_layout(layout.clone());
        ctx.set_time_base(ffmpeg::Rational::new(1, out_rate as i32));
        if target.bit_rate_per_channel > 0 {
            ctx.set_bit_rate(target.bit_rate_per_channel * channels as usize);
        }
        if global_header {
            ctx.set_flags(ffmpeg::codec::flag::Flags::GLOBAL_HEADER);
        }
        let encoder = ctx
            .open_as(codec)
            .context(|| format!("opening the {} encoder", target.codec))?;
        let variable = codec
            .capabilities()
            .contains(ffmpeg::codec::capabilities::Capabilities::VARIABLE_FRAME_SIZE);
        let frame_size = (!variable && encoder.frame_size() > 0).then(|| encoder.frame_size());
        Ok(Transcoder {
            decoder,
            encoder,
            graph: None,
            effect,
            out_rate,
            out_format,
            out_layout: layout.description(),
            frame_size,
            in_samples: 0,
            next_pts: 0,
            packets: Vec::new(),
        })
    }

    /// Decodes a packet (or flushes everything with `None`) through to encoded packets.
    fn decode(
        &mut self,
        packet: Option<&ffmpeg::Packet>,
        in_tb: ffmpeg::Rational,
        video_start: f64,
    ) -> Result<()> {
        match packet {
            Some(p) => match self.decoder.send_packet(p) {
                Ok(()) | Err(ffmpeg::Error::InvalidData) => {}
                Err(e) if is_again(&e) => {}
                Err(source) => {
                    return Err(IoError::Ffmpeg {
                        context: "decoding audio".into(),
                        source,
                    });
                }
            },
            None => self
                .decoder
                .send_eof()
                .context(|| "flushing the audio decoder".into())?,
        }
        loop {
            let mut frame = ffmpeg::frame::Audio::empty();
            match self.decoder.receive_frame(&mut frame) {
                Ok(()) => self.filter(&mut frame, in_tb, video_start)?,
                Err(e) if e == ffmpeg::Error::Eof || is_again(&e) => break,
                Err(ffmpeg::Error::InvalidData) => continue,
                Err(source) => {
                    return Err(IoError::Ffmpeg {
                        context: "decoding audio".into(),
                        source,
                    });
                }
            }
        }
        if packet.is_none() {
            if let Some(graph) = &mut self.graph {
                graph
                    .get("in")
                    .expect("graph has its source")
                    .source()
                    .flush()
                    .context(|| "flushing the audio filters".into())?;
                self.drain_graph()?;
            }
            self.encoder
                .send_eof()
                .context(|| "flushing the audio encoder".into())?;
            self.drain_encoder()?;
        }
        Ok(())
    }

    fn filter(
        &mut self,
        frame: &mut ffmpeg::frame::Audio,
        in_tb: ffmpeg::Rational,
        video_start: f64,
    ) -> Result<()> {
        if self.graph.is_none() {
            let t0 = frame
                .timestamp()
                .or(frame.pts())
                .map_or(video_start, |t| f64::from(in_tb) * t as f64);
            self.build_graph(frame, t0 - video_start)?;
        }
        frame.set_pts(Some(self.in_samples));
        self.in_samples += frame.samples() as i64;
        self.graph
            .as_mut()
            .expect("built above")
            .get("in")
            .expect("graph has its source")
            .source()
            .add(frame)
            .context(|| "filtering audio".into())?;
        self.drain_graph()
    }

    /// Builds the filter graph once the first decoded frame shows the input format. `delta` is
    /// how far (in source seconds) the audio starts after the video.
    fn build_graph(&mut self, first: &ffmpeg::frame::Audio, delta: f64) -> Result<()> {
        let in_rate = first.rate();
        let speed = self.effect.map_or(1.0, Effect::speed);
        let mut chain = Vec::new();
        if delta < 0.0 {
            // Audio before the video's first frame is cut.
            let trim = (-delta * f64::from(in_rate)).round() as i64;
            chain.push(format!("atrim=start_sample={trim}"));
        } else {
            self.next_pts = (delta / speed * f64::from(self.out_rate)).round() as i64;
        }
        match self.effect {
            Some(Effect::SetRate(s)) => chain.push(format!(
                "asetrate={}",
                (f64::from(in_rate) * s).round() as u64
            )),
            Some(Effect::Tempo(s)) => chain.push(format!("atempo={s}")),
            None => {}
        }
        chain.push(format!("aresample={}", self.out_rate));
        chain.push(format!(
            "aformat=sample_fmts={}:sample_rates={}:channel_layouts={}",
            self.out_format.name(),
            self.out_rate,
            self.out_layout
        ));
        let layout = first.ch_layout();
        let layout = if layout.order() == ffmpeg::ChannelOrder::Unspecified {
            ChannelLayout::default_for_channels(layout.channels()).description()
        } else {
            layout.description()
        };
        let args = format!(
            "time_base=1/{in_rate}:sample_rate={in_rate}:sample_fmt={}:channel_layout={layout}",
            first.format().name()
        );
        let spec = chain.join(",");
        let mut graph = filter::Graph::new();
        let build = |graph: &mut filter::Graph| -> Result<(), ffmpeg::Error> {
            graph.add(
                &filter::find("abuffer").ok_or(ffmpeg::Error::FilterNotFound)?,
                "in",
                &args,
            )?;
            graph.add(
                &filter::find("abuffersink").ok_or(ffmpeg::Error::FilterNotFound)?,
                "out",
                "",
            )?;
            graph.output("in", 0)?.input("out", 0)?.parse(&spec)?;
            graph.validate()
        };
        build(&mut graph).context(|| format!("building the audio filters `{spec}`"))?;
        if let Some(n) = self.frame_size {
            graph
                .get("out")
                .expect("graph has its sink")
                .sink()
                .set_frame_size(n);
        }
        self.graph = Some(graph);
        Ok(())
    }

    fn drain_graph(&mut self) -> Result<()> {
        let mut filtered = Vec::new();
        let graph = self.graph.as_mut().expect("graph built");
        loop {
            let mut frame = ffmpeg::frame::Audio::empty();
            let mut sink = graph.get("out").expect("graph has its sink");
            match sink.sink().frame(&mut frame) {
                Ok(()) => filtered.push(frame),
                Err(e) if e == ffmpeg::Error::Eof || is_again(&e) => break,
                Err(source) => {
                    return Err(IoError::Ffmpeg {
                        context: "filtering audio".into(),
                        source,
                    });
                }
            }
        }
        for mut frame in filtered {
            frame.set_pts(Some(self.next_pts));
            self.next_pts += frame.samples() as i64;
            self.encoder
                .send_frame(&frame)
                .context(|| "encoding audio".into())?;
            self.drain_encoder()?;
        }
        Ok(())
    }

    fn drain_encoder(&mut self) -> Result<()> {
        loop {
            let mut packet = ffmpeg::Packet::empty();
            match self.encoder.receive_packet(&mut packet) {
                Ok(()) => self.packets.push(packet),
                Err(e) if e == ffmpeg::Error::Eof || is_again(&e) => return Ok(()),
                Err(source) => {
                    return Err(IoError::Ffmpeg {
                        context: "encoding audio".into(),
                        source,
                    });
                }
            }
        }
    }

    fn take_packets(
        &mut self,
        queue: &mut VecDeque<ffmpeg::Packet>,
        index: usize,
        out_tb: ffmpeg::Rational,
    ) {
        let tb = ffmpeg::Rational::new(1, self.out_rate as i32);
        for mut p in self.packets.drain(..) {
            p.rescale_ts(tb, out_tb);
            p.set_stream(index);
            queue.push_back(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_audio_rules() {
        assert!(copy_ok(Container::Mov, Id::PCM_S24LE, 48_000, 2));
        assert!(!copy_ok(Container::Mp4, Id::PCM_S16LE, 48_000, 2));
        assert!(!copy_ok(Container::Dv, Id::PCM_S16LE, 44_100, 2));
        assert!(!copy_ok(Container::Mxf, Id::PCM_S16LE, 44_100, 2));
        assert_eq!(
            transcode_target(Container::Mp4, AudioCodec::Auto, 2).codec,
            "aac"
        );
        assert_eq!(
            transcode_target(Container::Mov, AudioCodec::Auto, 2).codec,
            "pcm_s16le"
        );
        assert_eq!(
            transcode_target(Container::Mov, AudioCodec::Auto, 4).codec,
            "pcm_s24le"
        );
        assert_eq!(
            transcode_target(Container::Vob, AudioCodec::Auto, 4).codec,
            "ac3"
        );
        assert_eq!(
            transcode_target(Container::MpegTs, AudioCodec::Auto, 4).codec,
            "mp2"
        );
        assert_eq!(
            transcode_target(Container::Dv, AudioCodec::Auto, 4).rate,
            Some(48_000)
        );
        assert_eq!(
            transcode_target(Container::Dv, AudioCodec::Auto, 2).channels,
            (2, 2)
        );
    }
}
