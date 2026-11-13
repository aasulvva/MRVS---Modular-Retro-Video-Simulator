//! FFmpeg-based media I/O: decoding files into `[DIGITAL]` frames, encoding and muxing them,
//! raw DV/MPEG packet access, and audio pass-through.
//!
//! Part of MRVS, the Modular Retro Video Simulator. See `docs/ARCHITECTURE.md` ("Media I/O").
//!
//! - [`Input`] reads any video FFmpeg can decode, with its colorimetry, range, field order,
//!   chroma siting and pixel aspect ratio ([`InputOverrides`] replace them).
//! - [`info`] reports the linked FFmpeg and checks for the encoders MRVS needs.
//!
//! FFmpeg is initialised on first use, or explicitly with [`init`].

mod error;
mod ffi;
pub mod info;
mod input;
pub mod meta;
mod pixfmt;

use std::sync::OnceLock;

use ffmpeg_the_third as ffmpeg;

pub use error::{IoError, Result};
pub use info::{
    ENCODER_HINT, FfmpegInfo, REQUIRED_ENCODERS, Version, ffmpeg_info, require_encoder,
};
pub use input::{AudioStreamInfo, Input, InputOverrides};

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
