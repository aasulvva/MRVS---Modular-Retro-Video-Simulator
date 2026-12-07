//! `[DIGITAL-VIDEO]` → `[ANALOG-VIDEO]` component output: the Analog Video Source's engine, which the DAC
//! module (#14) reuses.
//!
//! - [`filter`]: the output low-pass (Gaussian or sharp), as an FIR and as a step response.
//! - [`render`]: the [`AnalogRenderer`], with pure-analog and DAC horizontal modes.

pub mod filter;
pub mod render;

pub use filter::{Lowpass, Shape};
pub use render::{
    AnalogRenderer, AnalogSpec, Dac, Horizontal, colorimetry_for, default_bandwidths,
    default_multiplier,
};
