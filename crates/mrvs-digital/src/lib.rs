//! Digital format modules (DV family, MPEG family, generic intra-DCT) with damage and error
//! concealment.
//!
//! Part of MRVS, the Modular Retro Video Simulator. See `docs/ARCHITECTURE.md`.
//!
//! - [`dv`]: the DV engine (FFmpeg `dvvideo`, the DIF structure and its macroblock shuffling).
//! - [`mpeg`]: the MPEG engine (FFmpeg `mpeg1video` and `mpeg2video`, rate control, two passes,
//!   soft pulldown, the elementary stream's headers and a format's rules).
//! - [`dvd`]: optical discs as a medium, a DVD or a (Super) Video CD's CD (sector layout, disc geometry,
//!   scratches, rot and error correction).
//! - [`hdv`]: HDV tape as a medium (the transport stream's packets).
//! - [`formats`]: the formats' parameter sets.
//! - [`modules`]: the format modules for the pipeline graph.

pub mod dv;
pub mod dvd;
pub mod formats;
pub mod hdv;
pub mod modules;
pub mod mpeg;
