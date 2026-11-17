//! Digital format modules (DV family, MPEG family, generic intra-DCT) with damage and error
//! concealment.
//!
//! Part of MRVS, the Modular Retro Video Simulator. See `docs/ARCHITECTURE.md`.
//!
//! - [`dv`]: the DV engine (FFmpeg `dvvideo`, the DIF structure and its macroblock shuffling).
//! - [`formats`]: the formats' parameter sets.
//! - [`modules`]: the format modules for the pipeline graph.

pub mod dv;
pub mod formats;
pub mod modules;
