//! Digital format modules (DV family, MPEG family, generic intra-DCT) with damage and error
//! concealment.
//!
//! Part of MRVS, the Modular Retro Video Simulator. See `docs/ARCHITECTURE.md`.
//!
//! - [`dv`]: the DV engine (FFmpeg `dvvideo`, the DIF structure and its macroblock shuffling).
//! - [`mpeg`]: the MPEG engine (FFmpeg `mpeg2video`, rate control, two passes, soft pulldown,
//!   the elementary stream's headers and a format's rules).
//! - [`dvd`]: the DVD as a medium (sector layout, disc geometry, scratches, rot and error
//!   correction).
//! - [`formats`]: the formats' parameter sets.
//! - [`modules`]: the format modules for the pipeline graph.

pub mod dv;
pub mod dvd;
pub mod formats;
pub mod modules;
pub mod mpeg;
