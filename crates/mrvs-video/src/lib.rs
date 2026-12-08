//! Colour maths (BT.601/709) and analog video encoders and decoders: composite, S-Video,
//! component, SECAM and RF. So far: the SD and HD raster and sync generator, the ideal and the
//! realistic composite encoders, analog component output and the test patterns.
//!
//! Part of MRVS, the Modular Retro Video Simulator. See `docs/ARCHITECTURE.md`.
//!
//! - [`colour`]: R'G'B' ↔ Y'PbPr, U/V and I/Q.
//! - [`composite`]: the composite and S-Video encoder (from component), and the errors of a
//!   composite or S-Video link.
//! - [`component`]: YPbPr ↔ RGB conversion, component levels and sync, and a component
//!   link's errors (bandwidth, skew, gain, cable loss, noise).
//! - [`decode`]: the composite and S-Video decoder (to YPbPr) and the Y/C separator.
//! - [`analog_out`]: `[DIGITAL-VIDEO]` frames to component `[ANALOG-VIDEO]` fields, pure analog or through a
//!   DAC.
//! - [`digital`]: `[DIGITAL-VIDEO]` conversion: chroma, scaling, colorimetry, aspect, frame rate and
//!   interlacing.
//! - [`raster`]: SD and HD sync, blanking and burst timing; 0H is sample 0 of every line.
//! - [`rf`]: the RF modulator (composite to a vestigial-sideband envelope) and receiver.
//! - [`tbc`]: the time-base corrector and frame synchroniser, with its dropout compensator.
//! - [`encode`]: exact quadrature modulation.
//! - [`pattern`]: test patterns defined in continuous time, and [`generate`] to render them as
//!   `[DIGITAL-VIDEO]` frames or `[ANALOG-VIDEO]` fields.
//! - [`tone`]: audio test signals (line-up, idents, sweep, multitone, noise, sync beep) for the
//!   pattern sources' audio.
//! - [`modules`]: the `input.test_pattern` and `input.analog_test_pattern` source modules.

pub mod adc;
pub mod analog_out;
pub mod colour;
pub mod component;
pub mod composite;
pub mod decode;
pub mod digital;
pub mod encode;
pub mod generate;
pub mod modules;
pub mod pattern;
pub mod raster;
pub mod rf;
pub mod shapes;
pub mod tbc;
pub mod tone;
