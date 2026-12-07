//! FFmpeg-based media I/O: decoding files into `[DIGITAL-VIDEO]` frames, encoding and muxing them,
//! raw DV/MPEG packet access, and audio pass-through.
//!
//! Part of MRVS, the Modular Retro Video Simulator. See `docs/ARCHITECTURE.md` ("Media I/O").
//!
//! - [`Input`] reads any video FFmpeg can decode, with its colorimetry, range, field order,
//!   chroma siting and pixel aspect ratio ([`InputOverrides`] replace them).
//! - [`VideoFileWriter`] is the Video File Output's encode: x264, x265 or ProRes with typed
//!   settings ([`VideoSettings`]: profile, rate control, speed, tune, level, interlacing),
//!   converting what the profile can't store, in one or two passes.
//! - [`Writer`] encodes frames with x264, x265 or ProRes ([`EncoderSettings`]), or writes raw
//!   packets, into a [`Container`], passing audio through from a source ([`AudioSource`]);
//!   [`AudioWriter`] copies it to a Matroska sidecar instead.
//! - [`AudioReader`] decodes a file's audio into samples for the graph.
//! - [`RawEncoder`] and [`RawDecoder`] give packet access to DV, MPEG-1 and MPEG-2, so format
//!   modules can damage the real bitstream.
//! - [`info`] reports the linked FFmpeg and checks for the encoders MRVS needs.
//! - [`modules`]: the pipeline module types built on these (file source and output).
//!
//! FFmpeg is initialised on first use, or explicitly with [`init`].

mod audio;
mod audio_in;
mod audio_out;
mod codec;
mod encode;
mod error;
mod ffi;
pub mod info;
mod input;
pub mod meta;
pub mod modules;
mod mux;
mod pixfmt;
mod raw;
mod spool;
mod video_file;

use std::sync::OnceLock;

use ffmpeg_the_third as ffmpeg;

pub use audio::{AudioCodec, AudioMode, AudioSource, Pitch, audio_copies};
pub use audio_in::{AudioReader, AudioSettings};
pub use audio_out::check_graph_audio;
pub use codec::{
    H264_LEVELS, HEVC_LEVELS, Profile, QuantMatrix, RateControl, Resolved, Speed, Tune,
    VideoSettings,
};
pub use encode::{EncoderSettings, InterlaceCoding, Pass, VideoCodec};
pub use error::{IoError, Result};
pub use info::{
    ENCODER_HINT, FfmpegInfo, REQUIRED_ENCODERS, Version, ffmpeg_info, require_encoder,
};
pub use input::{AudioStreamInfo, Input, InputOverrides};
pub use mux::{AudioWriter, Container, VideoTrack, Writer, check_encode, check_raw};
pub use raw::{RawDecodeOptions, RawDecoder, RawEncoder};
pub use spool::Spool;
pub use video_file::{VideoFileWriter, check_video_file};

/// Initialises FFmpeg once (later calls return the first result) and limits its logging to
/// errors.
pub fn init() -> Result<(), ffmpeg::Error> {
    static INIT: OnceLock<Result<(), ffmpeg::Error>> = OnceLock::new();
    *INIT.get_or_init(|| {
        ffmpeg::init()?;
        ffmpeg::util::log::set_level(ffmpeg::util::log::Level::Error);
        Ok(())
    })
}
