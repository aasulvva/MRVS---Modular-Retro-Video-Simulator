//! Signal types, timing and standards tables, the module (node) trait, the graph executor and the
//! parameter system.
//!
//! Part of MRVS, the Modular Retro Video Simulator. See `docs/ARCHITECTURE.md`.
//!
//! - [`standards`]: line standards, colour systems, levels and sample rates.
//! - [`module`]: the [`module::Module`] trait, parameters, presets and the module registry.
//! - [`graph`]: pipeline graphs, building (type checking and format negotiation) and running.
//! - [`file`](mod@file): pipeline files (versioned JSON) and their schema.
//! - [`signal`]: the signal types that flow between modules: [`signal::digital`]
//!   (`[DIGITAL-VIDEO]`), [`signal::analog`] (`[ANALOG-VIDEO]`), [`signal::raw`] (`[RAW-VIDEO]`) and
//!   [`signal::audio`] (`[DIGITAL-AUDIO]` and `[ANALOG-AUDIO]`).

pub mod error;
pub mod file;
pub mod graph;
pub mod module;
pub mod rational;
pub mod signal;
pub mod standards;

pub use error::CoreError;
pub use rational::Rational;
