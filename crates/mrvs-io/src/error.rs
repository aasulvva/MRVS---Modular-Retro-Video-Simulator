//! The error type of `mrvs-io`.

use std::path::PathBuf;

use ffmpeg_the_third as ffmpeg;

/// Anything that can go wrong reading, encoding or writing media.
#[derive(Debug, thiserror::Error)]
pub enum IoError {
    /// An FFmpeg call failed.
    #[error("{context}: {source}")]
    Ffmpeg {
        /// What MRVS was doing.
        context: String,
        #[source]
        source: ffmpeg::Error,
    },
    /// The linked FFmpeg lacks an encoder MRVS needs.
    #[error("FFmpeg encoder `{name}` is not available. {hint}")]
    MissingEncoder { name: String, hint: String },
    /// The input has no video stream (or isn't a media file FFmpeg can read).
    #[error("no video stream in {}", .0.display())]
    NoVideoStream(PathBuf),
    /// A combination MRVS (or FFmpeg) can't handle, with an explanation.
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// A frame format is inconsistent.
    #[error(transparent)]
    Format(#[from] mrvs_core::CoreError),
}

/// `Result` with [`IoError`].
pub type Result<T, E = IoError> = std::result::Result<T, E>;

/// Adds context to FFmpeg errors.
pub(crate) trait Context<T> {
    fn context(self, what: impl FnOnce() -> String) -> Result<T>;
}

impl<T> Context<T> for Result<T, ffmpeg::Error> {
    fn context(self, what: impl FnOnce() -> String) -> Result<T> {
        self.map_err(|source| IoError::Ffmpeg {
            context: what(),
            source,
        })
    }
}

pub(crate) fn unsupported(msg: impl Into<String>) -> IoError {
    IoError::Unsupported(msg.into())
}

/// FFmpeg's "try again" (`AVERROR(EAGAIN)`).
pub(crate) fn is_again(err: &ffmpeg::Error) -> bool {
    matches!(err, ffmpeg::Error::Other { errno } if *errno == libc::EAGAIN)
}
