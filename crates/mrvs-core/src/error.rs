//! Error type for `mrvs-core`.

use thiserror::Error;

/// Errors from validating or combining signal formats and standards.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CoreError {
    /// A format's parameters are inconsistent (for example RGB with chroma subsampling).
    #[error("invalid format: {0}")]
    InvalidFormat(String),
    /// Two things that must match do not (for example an HD sample clock with an SD standard).
    #[error("incompatible: {0}")]
    Incompatible(String),
}

pub(crate) fn invalid(msg: impl Into<String>) -> CoreError {
    CoreError::InvalidFormat(msg.into())
}

pub(crate) fn incompatible(msg: impl Into<String>) -> CoreError {
    CoreError::Incompatible(msg.into())
}
