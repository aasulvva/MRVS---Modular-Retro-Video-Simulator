//! Validation for MRVS modules: the measurements a broadcast engineer would make on a video
//! signal, a harness that runs test patterns through a module and checks its response against
//! published figures, and golden snapshots.
//!
//! Part of MRVS, the Modular Retro Video Simulator. See `docs/ARCHITECTURE.md` ("Validation").
//!
//! - [`waveform`]: [`Line`], one line of a signal on the pattern time axis (µs from the start of
//!   active video), from a `[DIGITAL-VIDEO]` frame row or an `[ANALOG-VIDEO]` field line.
//! - [`measure`]: frequency response (multiburst, sweep), chroma bandwidth, SNR (unweighted and
//!   unified-weighted), chroma/luma delay and gain, differential gain and phase, K-factor, timing
//!   jitter and vectors.
//! - [`audio`]: audio levels through the A, ITU-R 468 and ARM weightings (r.m.s. and the 468
//!   quasi-peak meter), SNR, THD+N and THD, frequency response, crosstalk, wow and flutter, and
//!   A/V sync from a flash and beep.
//! - [`coding`]: block-transform coding artefacts, blocking and ringing (mosquito noise),
//!   measured on the coding error.
//! - [`harness`]: [`assert_response`] and [`capture`], which run a test pattern through a module
//!   into the `test.capture` sink.
//! - [`golden`]: [`assert_golden`], perceptual comparison against reference images.
//!
//! Used as a dev-dependency: module crates test themselves with it.

pub mod audio;
pub mod coding;
pub mod golden;
pub mod harness;
pub mod measure;
pub mod waveform;

pub use golden::{Tolerance, assert_golden, check_golden};
pub use harness::{
    Captured, GraphCapture, ResponseTest, Source, Stage, Stimulus, assert_response, capture,
    capture_graph, capture_port, register_test_modules, test_registry,
};
pub use waveform::Line;
