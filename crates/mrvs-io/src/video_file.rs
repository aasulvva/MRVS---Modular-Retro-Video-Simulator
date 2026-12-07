//! [`VideoFileWriter`]: the Video File Output's encode. It takes `[DIGITAL-VIDEO]` frames of any
//! format, converts what the profile can't store (subsampling, per field for interlaced
//! material; R'G'B' to Y'CbCr) and encodes them in one or two passes with
//! [`VideoSettings`], with the graph's audio or the source's passed through.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use mrvs_core::signal::{AudioBlock, DigitalAudioFormat, Frame, FrameFormat};
use mrvs_video::digital::convert::{Converter, Spec};

use crate::audio::{AudioCodec, AudioSource};
use crate::audio_out::check_graph_audio;
use crate::codec::{Resolved, VideoSettings};
use crate::encode::{Pass, TempFile, VideoEncoder};
use crate::error::{IoError, Result, unsupported};
use crate::mux::{Container, TrackAudio, VideoTrack, Writer, check_encode};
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
    /// The first of two passes: statistics only, the frames (and the graph's audio) kept for
    /// the second.
    FirstPass {
        encoder: Box<VideoEncoder>,
        spool: Spool,
        audio: Option<AudioSpool>,
        stats: TempFile,
    },
}

/// Encodes a video file with [`VideoSettings`]: frames of the input format in, converted as
/// [`VideoSettings::resolve`] says, coded in one pass (written as they come) or two (the file
/// is written by [`VideoFileWriter::finish`], from frames spooled to a temporary file).
pub struct VideoFileWriter {
    path: PathBuf,
    container: Container,
    audio: TrackAudio,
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
        Self::create_inner(path.as_ref(), container, input, settings, audio.into())
    }

    /// [`VideoFileWriter::create`] with the graph's audio: blocks of `audio`, given to
    /// [`VideoFileWriter::write_audio`] after each frame, encoded with `codec` (as
    /// [`AudioCodec`] picks it for the container; see [`check_graph_audio`]).
    pub fn create_with_audio(
        path: impl AsRef<Path>,
        container: Container,
        input: &FrameFormat,
        settings: &VideoSettings,
        audio: &DigitalAudioFormat,
        codec: AudioCodec,
    ) -> Result<VideoFileWriter> {
        check_graph_audio(container, codec, audio)?;
        let audio = TrackAudio::Graph(*audio, codec);
        Self::create_inner(path.as_ref(), container, input, settings, audio)
    }

    fn create_inner(
        path: &Path,
        container: Container,
        input: &FrameFormat,
        settings: &VideoSettings,
        audio: TrackAudio,
    ) -> Result<VideoFileWriter> {
        let path = path.to_path_buf();
        let file_audio = match &audio {
            TrackAudio::File(source) => Some(source),
            _ => None,
        };
        let resolved = check_video_file(container, input, settings, file_audio)?;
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
                audio: match &audio {
                    TrackAudio::Graph(..) => Some(AudioSpool::new()?),
                    _ => None,
                },
                stats,
            }
        } else {
            let video = VideoTrack::Encode {
                format: coded,
                settings: resolved.settings.clone(),
            };
            Stage::Writing(Writer::create_pass(
                &path,
                container,
                video,
                audio.clone(),
                &Pass::One,
                None,
            )?)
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

    /// Writes the graph's next audio block, after the frame it goes with (only for a writer
    /// made with [`VideoFileWriter::create_with_audio`]).
    pub fn write_audio(&mut self, block: &AudioBlock<DigitalAudioFormat>) -> Result<()> {
        let TrackAudio::Graph(format, _) = &self.audio else {
            return Err(unsupported(
                "this writer was made without the graph's audio",
            ));
        };
        if block.format() != format {
            return Err(unsupported(format!(
                "an audio block of {} came to a writer of {}",
                block.format().short(),
                format.short()
            )));
        }
        match &mut self.stage {
            Stage::Writing(writer) => writer.write_audio_block(&channels(block.channels())),
            Stage::FirstPass { audio, .. } => audio
                .as_mut()
                .expect("graph audio has a spool")
                .push(block.channels()),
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
                audio,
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
                    self.audio,
                    &Pass::Second(String::new()),
                    Some(stats.path()),
                )?;
                // Each frame and then its audio block, as the first pass got them.
                let mut audio = audio.map(AudioSpool::read).transpose()?;
                let mut next_block = |writer: &mut Writer| -> Result<bool> {
                    match audio
                        .as_mut()
                        .map(AudioSpoolReader::next)
                        .transpose()?
                        .flatten()
                    {
                        Some(block) => {
                            writer.write_audio_block(&channels(&block))?;
                            Ok(true)
                        }
                        None => Ok(false),
                    }
                };
                while let Some(frame) = spool.read()? {
                    writer.write_frame(&frame)?;
                    next_block(&mut writer)?;
                }
                while next_block(&mut writer)? {}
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

fn channels(block: &[Vec<f32>]) -> Vec<&[f32]> {
    block.iter().map(Vec::as_slice).collect()
}

fn spool_io(e: std::io::Error) -> IoError {
    IoError::Unsupported(format!("two-pass audio spool: {e}"))
}

/// The graph's audio blocks during a two-pass encode's first pass, in a temporary file: each
/// block its length and channel count, then its channels as `f32`s.
struct AudioSpool {
    file: TempFile,
    out: BufWriter<File>,
}

impl AudioSpool {
    fn new() -> Result<AudioSpool> {
        let file = TempFile::new("audio", "f32");
        let out = BufWriter::new(File::create(file.path()).map_err(spool_io)?);
        Ok(AudioSpool { file, out })
    }

    fn push(&mut self, block: &[Vec<f32>]) -> Result<()> {
        let len = block.first().map_or(0, Vec::len);
        let mut write = |bytes: &[u8]| self.out.write_all(bytes).map_err(spool_io);
        write(&(len as u32).to_le_bytes())?;
        write(&(block.len() as u32).to_le_bytes())?;
        for channel in block {
            for v in channel {
                write(&v.to_le_bytes())?;
            }
        }
        Ok(())
    }

    fn read(mut self) -> Result<AudioSpoolReader> {
        self.out.flush().map_err(spool_io)?;
        let input = BufReader::new(File::open(self.file.path()).map_err(spool_io)?);
        Ok(AudioSpoolReader {
            _file: self.file,
            input,
        })
    }
}

struct AudioSpoolReader {
    _file: TempFile,
    input: BufReader<File>,
}

impl AudioSpoolReader {
    /// The next block, `None` after the last.
    fn next(&mut self) -> Result<Option<Vec<Vec<f32>>>> {
        let mut word = [0u8; 4];
        match self.input.read_exact(&mut word) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(spool_io(e)),
        }
        let len = u32::from_le_bytes(word) as usize;
        self.input.read_exact(&mut word).map_err(spool_io)?;
        let count = u32::from_le_bytes(word) as usize;
        let mut bytes = vec![0u8; len * 4];
        (0..count)
            .map(|_| {
                self.input.read_exact(&mut bytes).map_err(spool_io)?;
                Ok(bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b))
                    .collect())
            })
            .collect::<Result<_>>()
            .map(Some)
    }
}
