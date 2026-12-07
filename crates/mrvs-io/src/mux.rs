//! Containers and the file writer.

use std::path::{Path, PathBuf};

use ffmpeg_the_third as ffmpeg;
use mrvs_core::signal::{
    CodecId, ContainerHint, DigitalAudioFormat, Frame, FrameFormat, RawPacket, RawStreamInfo,
};

use crate::audio::{AudioCodec, AudioSource, AudioTrack};
use crate::audio_out::GraphAudioTrack;
use crate::encode::{EncoderSettings, Pass, VideoCodec, VideoEncoder};
use crate::error::{Context, Result, unsupported};
use crate::{ffi, meta, raw};

/// An output container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Container {
    /// Matroska (`.mkv`).
    Mkv,
    /// MPEG-4 (`.mp4`).
    Mp4,
    /// QuickTime (`.mov`).
    Mov,
    /// MXF OP1a (`.mxf`).
    Mxf,
    /// Raw DV DIF stream (`.dv`).
    Dv,
    /// DVD MPEG-2 program stream (`.vob`): FFmpeg's `dvd` muxer, with 2048-byte packs, a
    /// navigation pack at each I-frame and the 10.08 Mbit/s mux rate.
    Vob,
    /// MPEG-2 video elementary stream (`.m2v`): the bitstream alone, video only.
    M2v,
    /// MPEG transport stream (`.m2t`).
    MpegTs,
    /// MPEG-1 system / program stream (`.mpg`).
    Mpg,
    /// Video CD MPEG-1 system stream (`.mpg`): FFmpeg's `vcd` muxer, one 2324-byte pack a
    /// Mode 2 Form 2 sector at the CD's 75 sectors a second (1,411,200 bit/s), empty sectors
    /// where there is nothing to send.
    Vcd,
    /// Super Video CD MPEG-2 program stream (`.mpg`): FFmpeg's `svcd` muxer, one 2324-byte pack
    /// a Mode 2 Form 2 sector.
    Svcd,
}

/// The video codecs a container can be asked to carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VideoKind {
    H264,
    Hevc,
    ProRes,
    Dv,
    Mpeg1,
    Mpeg2,
}

impl VideoKind {
    fn of_codec(codec: VideoCodec) -> Self {
        match codec {
            VideoCodec::X264 => VideoKind::H264,
            VideoCodec::X265 => VideoKind::Hevc,
            VideoCodec::ProRes => VideoKind::ProRes,
        }
    }

    fn of_raw(codec: CodecId) -> Option<Self> {
        match codec {
            CodecId::DvVideo => Some(VideoKind::Dv),
            CodecId::Mpeg1Video => Some(VideoKind::Mpeg1),
            CodecId::Mpeg2Video => Some(VideoKind::Mpeg2),
            CodecId::MrvsIntraDct => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            VideoKind::H264 => "H.264",
            VideoKind::Hevc => "HEVC",
            VideoKind::ProRes => "ProRes",
            VideoKind::Dv => "DV",
            VideoKind::Mpeg1 => "MPEG-1 video",
            VideoKind::Mpeg2 => "MPEG-2 video",
        }
    }

    /// Where MRVS writes this codec.
    fn containers(self) -> &'static [Container] {
        use Container::*;
        match self {
            VideoKind::H264 | VideoKind::Hevc => &[Mkv, Mp4, Mov, MpegTs],
            VideoKind::ProRes => &[Mov, Mkv, Mxf],
            VideoKind::Dv => &[Dv, Mov, Mkv, Mxf],
            VideoKind::Mpeg1 => &[Mpg, Vcd, Mkv],
            VideoKind::Mpeg2 => &[Vob, Mpg, Svcd, MpegTs, Mxf, Mkv, M2v],
        }
    }
}

impl Container {
    /// Every container. A path's extension names the first with it (`.mpg`: [`Container::Mpg`]).
    pub const ALL: [Container; 11] = [
        Container::Mkv,
        Container::Mp4,
        Container::Mov,
        Container::Mxf,
        Container::Dv,
        Container::Vob,
        Container::MpegTs,
        Container::Mpg,
        Container::M2v,
        Container::Vcd,
        Container::Svcd,
    ];

    /// FFmpeg's muxer.
    pub const fn muxer(self) -> &'static str {
        match self {
            Container::Mkv => "matroska",
            Container::Mp4 => "mp4",
            Container::Mov => "mov",
            Container::Mxf => "mxf",
            Container::Dv => "dv",
            Container::Vob => "dvd",
            Container::MpegTs => "mpegts",
            Container::Mpg => "mpeg",
            Container::M2v => "mpeg2video",
            Container::Vcd => "vcd",
            Container::Svcd => "svcd",
        }
    }

    /// Options the muxer needs to write the medium's format: the DVD's 10.08 Mbit/s mux rate
    /// (FFmpeg's `dvd` muxer otherwise derives one from the streams), the Video CD's 2324-byte
    /// packs at 75 sectors a second, and the Super Video CD's 2324-byte packs.
    pub const fn muxer_options(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Container::Vob => &[("muxrate", "10080000")],
            Container::Vcd => &[("packetsize", "2324"), ("muxrate", "1411200")],
            Container::Svcd => &[("packetsize", "2324")],
            _ => &[],
        }
    }

    /// The usual file extension.
    pub const fn extension(self) -> &'static str {
        match self {
            Container::Mkv => "mkv",
            Container::Mp4 => "mp4",
            Container::Mov => "mov",
            Container::Mxf => "mxf",
            Container::Dv => "dv",
            Container::Vob => "vob",
            Container::MpegTs => "m2t",
            Container::Mpg | Container::Vcd | Container::Svcd => "mpg",
            Container::M2v => "m2v",
        }
    }

    /// The container for a file extension (`ts`, `m2ts` and `mpeg` included).
    pub fn from_path(path: impl AsRef<Path>) -> Option<Container> {
        let ext = path.as_ref().extension()?.to_str()?.to_ascii_lowercase();
        Container::ALL
            .into_iter()
            .find(|c| c.extension() == ext)
            .or(match ext.as_str() {
                "ts" | "m2ts" | "mts" => Some(Container::MpegTs),
                "mpeg" | "m1v" => Some(Container::Mpg),
                "qt" => Some(Container::Mov),
                _ => None,
            })
    }

    /// The container a raw stream's medium uses, if it has one (elementary streams don't).
    pub fn for_raw(info: &RawStreamInfo) -> Option<Container> {
        match (info.container, info.codec) {
            (ContainerHint::Dv, _) => Some(Container::Dv),
            (ContainerHint::MpegPs, CodecId::Mpeg1Video) => Some(Container::Mpg),
            (ContainerHint::Vcd, _) => Some(Container::Vcd),
            (ContainerHint::Svcd, _) => Some(Container::Svcd),
            (ContainerHint::MpegPs, _) => Some(Container::Vob),
            (ContainerHint::MpegTs, _) => Some(Container::MpegTs),
            (ContainerHint::Mxf, _) => Some(Container::Mxf),
            (ContainerHint::Es, _) => None,
        }
    }

    /// Whether this container can carry `codec`.
    pub fn accepts_codec(self, codec: VideoCodec) -> bool {
        VideoKind::of_codec(codec).containers().contains(&self)
    }

    /// Whether this container can carry raw `codec` packets.
    pub fn accepts_raw(self, codec: CodecId) -> bool {
        VideoKind::of_raw(codec).is_some_and(|k| k.containers().contains(&self))
    }

    fn check(self, kind: VideoKind) -> Result<()> {
        if kind.containers().contains(&self) {
            return Ok(());
        }
        let mut names: Vec<&str> = Vec::new();
        for c in kind.containers() {
            if !names.contains(&c.extension()) {
                names.push(c.extension());
            }
        }
        Err(unsupported(format!(
            "{} can't be written to .{}; use {}",
            kind.name(),
            self.extension(),
            names.join(", ")
        )))
    }
}

/// Checks, without creating anything, that frames of `format` can be encoded with `settings`
/// into `container`: the container takes the codec, the encoder is available, it can code the
/// scan and it stores the subsampling and bit depth. Encoder options are only checked when a
/// [`Writer`] opens the encoder.
pub fn check_encode(
    container: Container,
    format: &FrameFormat,
    settings: &EncoderSettings,
) -> Result<()> {
    container.check(VideoKind::of_codec(settings.codec))?;
    format.validate()?;
    let coded = settings.coded_format(format);
    coded.validate()?;
    crate::init().context(|| "initialising FFmpeg".into())?;
    let codec = crate::info::require_encoder(settings.codec.encoder_name())?;
    settings.field_coding(format.scan)?;
    crate::pixfmt::for_encoder(codec, &coded)?;
    Ok(())
}

/// Checks, without creating anything, that raw `codec` packets can be written to `container`;
/// the error lists the containers that take the codec.
pub fn check_raw(container: Container, codec: CodecId) -> Result<()> {
    container.check(
        VideoKind::of_raw(codec)
            .ok_or_else(|| unsupported("MRVS's intra-DCT streams have no container yet"))?,
    )
}

/// The video a [`Writer`] writes.
#[derive(Debug, Clone, PartialEq)]
pub enum VideoTrack {
    /// Frames of `format`, encoded with a delivery codec.
    Encode {
        format: FrameFormat,
        settings: EncoderSettings,
    },
    /// Packets of a raw stream (from [`crate::RawEncoder`], possibly damaged).
    Raw(RawStreamInfo),
}

enum VideoOut {
    Encode(Box<VideoEncoder>),
    Raw {
        tb: ffmpeg::Rational,
        frame_duration: f64,
    },
}

/// The audio a [`Writer`] writes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TrackAudio {
    None,
    /// Passed through from a source file.
    File(AudioSource),
    /// The graph's blocks of this format, given to [`Writer::write_audio`], encoded with the
    /// codec.
    Graph(DigitalAudioFormat, AudioCodec),
}

impl From<Option<AudioSource>> for TrackAudio {
    fn from(source: Option<AudioSource>) -> Self {
        source.map_or(TrackAudio::None, TrackAudio::File)
    }
}

/// Writes a video file: one video stream and, optionally, audio passed through from a source.
///
/// Video timestamps start at zero. Audio is timed from the source video's start, so it stays
/// in sync whatever the pipeline did to the frames (see [`crate::AudioMode`]); audio packets
/// starting after the end of the video are dropped. Call [`Writer::finish`] to complete the
/// file. (The graph's own audio goes in through [`crate::VideoFileWriter`].)
pub struct Writer {
    path: PathBuf,
    octx: ffmpeg::format::context::Output,
    video: VideoOut,
    video_index: usize,
    video_tb: ffmpeg::Rational,
    video_end: f64,
    frames: u64,
    frame_rate: f64,
    audio: Option<AudioTrack>,
    graph_audio: Option<GraphAudioTrack>,
}

impl Writer {
    pub fn create(
        path: impl AsRef<Path>,
        container: Container,
        video: VideoTrack,
        audio: Option<AudioSource>,
    ) -> Result<Writer> {
        Writer::create_pass(path, container, video, audio.into(), &Pass::One, None)
    }

    /// [`Writer::create`] with the encoder opened for `pass`, reading x264/x265 statistics from
    /// `stats_file` (the second pass of a two-pass encode).
    pub(crate) fn create_pass(
        path: impl AsRef<Path>,
        container: Container,
        video: VideoTrack,
        audio: TrackAudio,
        pass: &Pass,
        stats_file: Option<&Path>,
    ) -> Result<Writer> {
        let path = path.as_ref().to_path_buf();
        crate::init().context(|| "initialising FFmpeg".into())?;
        match &video {
            VideoTrack::Encode { settings, .. } => {
                container.check(VideoKind::of_codec(settings.codec))?
            }
            VideoTrack::Raw(info) => check_raw(container, info.codec)?,
        }
        match &audio {
            TrackAudio::None => {}
            TrackAudio::File(source) => source.codec.check(container)?,
            TrackAudio::Graph(_, codec) => codec.check(container)?,
        }
        if container == Container::M2v && audio != TrackAudio::None {
            return Err(unsupported(
                "an .m2v elementary stream holds video only; write audio-less or use .vob",
            ));
        }
        let mut octx = ffmpeg::format::output_as(&path, container.muxer())
            .context(|| format!("creating {}", path.display()))?;
        let global_header = octx
            .format()
            .flags()
            .contains(ffmpeg::format::Flags::GLOBAL_HEADER);

        let (out, video_index, frame_rate) = match &video {
            VideoTrack::Encode { format, settings } => {
                let encoder =
                    VideoEncoder::open_settings(format, settings, global_header, pass, stats_file)?;
                let mut stream = octx
                    .add_stream(ffmpeg::encoder::find(ffmpeg::codec::Id::None))
                    .context(|| "adding the video stream".into())?;
                stream.copy_parameters_from_context(encoder.context());
                stream.set_time_base(encoder.time_base());
                // Field pictures: the stream's pictures are fields, at the field rate.
                set_rates(
                    &mut stream,
                    &FrameFormat {
                        frame_rate: encoder.picture_rate(),
                        ..*format
                    },
                );
                let index = stream.index();
                (
                    VideoOut::Encode(Box::new(encoder)),
                    index,
                    format.frame_rate,
                )
            }
            VideoTrack::Raw(info) => {
                let mut stream = octx
                    .add_stream(ffmpeg::encoder::find(ffmpeg::codec::Id::None))
                    .context(|| "adding the video stream".into())?;
                ffi::set_stream_params(&mut stream, &raw::stream_params(info)?)
                    .context(|| "setting the video stream's parameters".into())?;
                let tb = meta::rational_to_ffmpeg(info.time_base);
                stream.set_time_base(tb);
                set_rates(&mut stream, &info.coded_format);
                let index = stream.index();
                let frame_duration = info.coded_format.frame_rate.recip().to_f64();
                (
                    VideoOut::Raw { tb, frame_duration },
                    index,
                    info.coded_format.frame_rate,
                )
            }
        };
        let (mut audio, mut graph_audio) = match audio {
            TrackAudio::None => (None, None),
            TrackAudio::File(source) => (
                AudioTrack::open(&source, &mut octx, container, false)?,
                None,
            ),
            TrackAudio::Graph(format, codec) => (
                None,
                Some(GraphAudioTrack::open(&format, codec, container, &mut octx)?),
            ),
        };
        let mut options = ffmpeg::Dictionary::new();
        for (k, v) in container.muxer_options() {
            options.set(k, v);
        }
        octx.write_header_with(options)
            .context(|| format!("writing the {} header", container.muxer()))?;
        let video_tb = octx
            .stream(video_index)
            .map(|s| s.time_base())
            .expect("video stream exists");
        if let Some(audio) = &mut audio {
            audio.started(&octx);
        }
        if let Some(audio) = &mut graph_audio {
            audio.started(&octx);
        }
        Ok(Writer {
            path,
            octx,
            video: out,
            video_index,
            video_tb,
            video_end: 0.0,
            frames: 0,
            frame_rate: frame_rate.to_f64(),
            audio,
            graph_audio,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The end of the video written so far, in seconds from its start: what the audio is
    /// written up to.
    pub fn video_end(&self) -> f64 {
        self.video_end
    }

    /// Encodes and writes the next frame (only for [`VideoTrack::Encode`]).
    pub fn write_frame(&mut self, frame: &Frame) -> Result<()> {
        let VideoOut::Encode(encoder) = &mut self.video else {
            return Err(unsupported("this writer takes raw packets, not frames"));
        };
        encoder.send(frame)?;
        self.frames += 1;
        self.video_end = self.frames as f64 / self.frame_rate;
        self.drain_video()?;
        self.write_audio()
    }

    /// Writes the next raw packet (only for [`VideoTrack::Raw`]), with timestamps in the
    /// stream's time base.
    pub fn write_packet(&mut self, packet: &RawPacket) -> Result<()> {
        let VideoOut::Raw { tb, frame_duration } = self.video else {
            return Err(unsupported("this writer encodes frames, not raw packets"));
        };
        let mut p = ffmpeg::Packet::copy(&packet.data);
        p.set_pts(packet.pts);
        p.set_dts(packet.dts);
        p.set_duration(packet.duration);
        if packet.keyframe {
            p.set_flags(ffmpeg::packet::Flags::KEY);
        }
        if let Some(pts) = packet.pts.or(packet.dts) {
            let duration = if packet.duration > 0 {
                packet.duration as f64 * f64::from(tb)
            } else {
                frame_duration
            };
            self.video_end = self.video_end.max(pts as f64 * f64::from(tb) + duration);
        }
        p.rescale_ts(tb, self.video_tb);
        p.set_stream(self.video_index);
        p.write_interleaved(&mut self.octx)
            .context(|| "writing video".into())?;
        self.write_audio()
    }

    /// Encodes and writes the graph's next audio block (one slice per channel), for a writer
    /// created with [`TrackAudio::Graph`].
    pub(crate) fn write_audio_block(&mut self, channels: &[&[f32]]) -> Result<()> {
        match &mut self.graph_audio {
            Some(track) => track.write(&mut self.octx, channels),
            None => Err(unsupported("this writer takes no audio blocks")),
        }
    }

    /// Flushes the encoder, writes the audio up to the end of the video and finishes the file.
    pub fn finish(mut self) -> Result<()> {
        if let VideoOut::Encode(encoder) = &mut self.video {
            encoder.send_eof()?;
            self.drain_video()?;
        }
        self.write_audio()?;
        if let Some(track) = &mut self.graph_audio {
            track.finish(&mut self.octx)?;
        }
        self.octx
            .write_trailer()
            .context(|| format!("finishing {}", self.path.display()))
    }

    fn drain_video(&mut self) -> Result<()> {
        let VideoOut::Encode(encoder) = &mut self.video else {
            return Ok(());
        };
        while let Some(mut packet) = encoder.receive()? {
            packet.rescale_ts(encoder.time_base(), self.video_tb);
            packet.set_stream(self.video_index);
            packet
                .write_interleaved(&mut self.octx)
                .context(|| "writing video".into())?;
        }
        Ok(())
    }

    fn write_audio(&mut self) -> Result<()> {
        match &mut self.audio {
            Some(audio) => audio.write_until(&mut self.octx, self.video_end),
            None => Ok(()),
        }
    }
}

/// Writes a source's audio alone, copied untouched (the same codec and packets) into a
/// Matroska file: the sidecar of a video file that can't, or shouldn't, carry it.
///
/// It is timed as a [`Writer`]'s audio is: from the source video's start (after
/// [`AudioSource::start`]), cut where the video ends. Call [`AudioWriter::write_until`] as the
/// video is written and [`AudioWriter::finish`] with the video's end.
pub struct AudioWriter {
    path: PathBuf,
    octx: ffmpeg::format::context::Output,
    audio: AudioTrack,
}

impl AudioWriter {
    /// Creates the file, or returns `Ok(None)` without creating anything if the source has no
    /// audio. `source` must copy ([`crate::AudioMode::Copy`]).
    pub fn create(path: impl AsRef<Path>, source: &AudioSource) -> Result<Option<AudioWriter>> {
        let path = path.as_ref().to_path_buf();
        if source.mode != crate::AudioMode::Copy {
            return Err(unsupported(
                "an audio sidecar holds the source's packets untouched, so it can't conform them",
            ));
        }
        crate::init().context(|| "initialising FFmpeg".into())?;
        // Opened before the output, so a source without audio creates no file.
        if crate::audio::audio_copies(source, Container::Mkv)?.is_none() {
            return Ok(None);
        }
        let mut octx = ffmpeg::format::output_as(&path, Container::Mkv.muxer())
            .context(|| format!("creating {}", path.display()))?;
        let Some(mut audio) = AudioTrack::open(source, &mut octx, Container::Mkv, true)? else {
            return Ok(None);
        };
        octx.write_header()
            .context(|| format!("writing the header of {}", path.display()))?;
        audio.started(&octx);
        Ok(Some(AudioWriter { path, octx, audio }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes the audio that starts before `seconds` (from the video's start).
    pub fn write_until(&mut self, seconds: f64) -> Result<()> {
        self.audio.write_until(&mut self.octx, seconds)
    }

    /// Writes the audio up to `video_end` seconds and finishes the file.
    pub fn finish(mut self, video_end: f64) -> Result<()> {
        self.write_until(video_end)?;
        self.octx
            .write_trailer()
            .context(|| format!("finishing {}", self.path.display()))
    }
}

impl std::fmt::Debug for AudioWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioWriter")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

fn set_rates(stream: &mut ffmpeg::format::stream::StreamMut, format: &FrameFormat) {
    let rate = meta::rational_to_ffmpeg(format.frame_rate);
    stream.set_avg_frame_rate(rate);
    stream.set_rate(rate);
    stream.set_sample_aspect_ratio(meta::rational_to_ffmpeg(format.par));
}

impl std::fmt::Debug for Writer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Writer")
            .field("path", &self.path)
            .field("frames", &self.frames)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_table() {
        assert!(Container::Mov.accepts_codec(VideoCodec::ProRes));
        assert!(!Container::Mp4.accepts_codec(VideoCodec::ProRes));
        assert!(Container::Vob.accepts_raw(CodecId::Mpeg2Video));
        assert!(!Container::Vob.accepts_raw(CodecId::DvVideo));
        assert!(Container::M2v.accepts_raw(CodecId::Mpeg2Video));
        assert!(!Container::M2v.accepts_raw(CodecId::Mpeg1Video));
        assert_eq!(Container::from_path("t/a.m2v"), Some(Container::M2v));
        assert_eq!(Container::Vob.muxer(), "dvd");
        assert_eq!(Container::from_path("a.mpg"), Some(Container::Mpg));
        assert!(Container::Vcd.accepts_raw(CodecId::Mpeg1Video));
        assert!(!Container::Vcd.accepts_raw(CodecId::Mpeg2Video));
        assert!(Container::Svcd.accepts_raw(CodecId::Mpeg2Video));
        assert!(!Container::Svcd.accepts_raw(CodecId::Mpeg1Video));
        assert!(!Container::Mkv.accepts_raw(CodecId::MrvsIntraDct));
        assert_eq!(Container::from_path("a/b.TS"), Some(Container::MpegTs));
        assert_eq!(Container::from_path("x.mov"), Some(Container::Mov));
        assert_eq!(Container::from_path("x.avi"), None);
        let err = Container::Mp4
            .check(VideoKind::Mpeg2)
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            "unsupported: MPEG-2 video can't be written to .mp4; use vob, mpg, m2t, mxf, mkv, m2v"
        );
    }
}
