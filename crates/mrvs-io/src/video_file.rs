//! [`VideoFileWriter`]: the Video File Output's encode. It takes `[DIGITAL-VIDEO]` frames of any
//! format, converts what the profile can't store (subsampling, per field for interlaced
//! material; R'G'B' to Y'CbCr) and encodes them in one or two passes with
//! [`VideoSettings`], passing the source's audio through.

use std::path::{Path, PathBuf};

use mrvs_core::signal::{Frame, FrameFormat};
use mrvs_video::digital::convert::{Converter, Spec};

use crate::audio::AudioSource;
use crate::codec::{Resolved, VideoSettings};
use crate::encode::{Pass, TempFile, VideoEncoder};
use crate::error::Result;
use crate::mux::{Container, VideoTrack, Writer, check_encode};
use crate::spool::Spool;

/// Checks, without creating anything, that frames of `input` can be written to `container`
/// with `settings` and `audio`, and returns what they'll be coded as (and the notices about
/// any conversion).
pub fn check_video_file(
    container: Container,
    input: &FrameFormat,
    settings: &VideoSettings,
    audio: Option<&AudioSource>,
) -> Result<Resolved> {
    let resolved = settings.resolve(input)?;
    check_encode(container, &resolved.format, &resolved.settings)?;
    if let Some(audio) = audio {
        audio.codec.check(container)?;
    }
    Ok(resolved)
}

enum Stage {
    /// One pass, straight into the file.
    Writing(Writer),
    /// The first of two passes: statistics only, the frames kept for the second.
    FirstPass {
        encoder: Box<VideoEncoder>,
        spool: Spool,
        stats: TempFile,
    },
}

/// Encodes a video file with [`VideoSettings`]: frames of the input format in, converted as
/// [`VideoSettings::resolve`] says, coded in one pass (written as they come) or two (the file
/// is written by [`VideoFileWriter::finish`], from frames spooled to a temporary file).
pub struct VideoFileWriter {
    path: PathBuf,
    container: Container,
    audio: Option<AudioSource>,
    resolved: Resolved,
    converter: Option<Converter>,
    stage: Stage,
    input: FrameFormat,
}

impl VideoFileWriter {
    /// Starts the encode. One pass creates the file now; two passes create it at the end.
    pub fn create(
        path: impl AsRef<Path>,
        container: Container,
        input: &FrameFormat,
        settings: &VideoSettings,
        audio: Option<AudioSource>,
    ) -> Result<VideoFileWriter> {
        let path = path.as_ref().to_path_buf();
        let resolved = check_video_file(container, input, settings, audio.as_ref())?;
        let coded = resolved.format;
        let spec = Spec {
            color_model: coded.color_model,
            subsampling: coded.subsampling,
            bit_depth: coded.bit_depth,
            ..Spec::keep(input)
        };
        let converter = Converter::new(*input, &spec)?;
        let converter = (!converter.is_passthrough()).then_some(converter);
        let stage = if resolved.two_pass {
            let stats = TempFile::new("2pass", "log");
            let encoder = VideoEncoder::open_settings(
                &coded,
                &resolved.settings,
                true,
                &Pass::First,
                Some(stats.path()),
            )?;
            Stage::FirstPass {
                encoder: Box::new(encoder),
                spool: Spool::new(coded, resolved.settings.dither)?,
                stats,
            }
        } else {
            let video = VideoTrack::Encode {
                format: coded,
                settings: resolved.settings.clone(),
            };
            Stage::Writing(Writer::create(&path, container, video, audio.clone())?)
        };
        Ok(VideoFileWriter {
            path,
            container,
            audio,
            resolved,
            converter,
            stage,
            input: *input,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What the frames are coded as, and what was converted.
    pub fn resolved(&self) -> &Resolved {
        &self.resolved
    }

    /// Converts and encodes the next frame (of the input format).
    pub fn write_frame(&mut self, frame: &Frame) -> Result<()> {
        if *frame.format() != self.input {
            return Err(crate::error::unsupported(format!(
                "frame is {} but the writer takes {}",
                frame.format(),
                self.input
            )));
        }
        match &mut self.converter {
            None => self.encode(frame),
            Some(converter) => {
                converter.push(frame.clone())?;
                while let Some(converted) = converter.pop()? {
                    Self::encode_in(&mut self.stage, &converted)?;
                }
                Ok(())
            }
        }
    }

    fn encode(&mut self, frame: &Frame) -> Result<()> {
        Self::encode_in(&mut self.stage, frame)
    }

    fn encode_in(stage: &mut Stage, frame: &Frame) -> Result<()> {
        match stage {
            Stage::Writing(writer) => writer.write_frame(frame),
            Stage::FirstPass { encoder, spool, .. } => {
                encoder.send(frame)?;
                while encoder.receive()?.is_some() {}
                spool.push(frame)
            }
        }
    }

    /// Encodes what's left (and, with two passes, the whole second pass) and finishes the file.
    pub fn finish(mut self) -> Result<()> {
        if let Some(converter) = &mut self.converter {
            converter.finish();
            while let Some(converted) = converter.pop()? {
                Self::encode_in(&mut self.stage, &converted)?;
            }
        }
        match self.stage {
            Stage::Writing(writer) => writer.finish(),
            Stage::FirstPass {
                mut encoder,
                mut spool,
                stats,
            } => {
                encoder.send_eof()?;
                while encoder.receive()?.is_some() {}
                // x264 and x265 write their statistics when the encoder closes.
                drop(encoder);
                let video = VideoTrack::Encode {
                    format: self.resolved.format,
                    settings: self.resolved.settings.clone(),
                };
                let mut writer = Writer::create_pass(
                    &self.path,
                    self.container,
                    video,
                    self.audio.take(),
                    &Pass::Second(String::new()),
                    Some(stats.path()),
                )?;
                while let Some(frame) = spool.read()? {
                    writer.write_frame(&frame)?;
                }
                writer.finish()
            }
        }
    }
}

impl std::fmt::Debug for VideoFileWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoFileWriter")
            .field("path", &self.path)
            .field("container", &self.container)
            .field("resolved", &self.resolved)
            .finish_non_exhaustive()
    }
}
