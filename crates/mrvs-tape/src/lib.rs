//! Analog tape engines (colour-under, component CTDM, direct FM) and the per-format parameter sets.
//!
//! Part of MRVS, the Modular Retro Video Simulator. See `docs/ARCHITECTURE.md`.
//!
//! - [`colour_under`]: the heterodyne colour-under engine (VHS, S-VHS, Betamax, Video8, Hi8,
//!   U-matic, Philips VCR, Video 2000) and its parameter-set types.
//! - [`formats`]: the formats' parameter sets.
//! - [`modules`]: the format modules for the pipeline graph.

pub mod colour_under;
pub mod formats;
pub mod modules;
