//! DSP building blocks: FIR/IIR filters, resampling, FM modulation and demodulation, Hilbert
//! transform, emphasis, clipping, noise generators and delay lines.
//!
//! Part of MRVS, the Modular Retro Video Simulator. See `docs/ARCHITECTURE.md`.

pub mod fir;
pub mod hilbert;
pub mod iir;
pub mod math;
pub mod pulse;
pub mod response;
pub mod window;

pub use fir::{Fir, FirScratch, FirStream};
pub use iir::{Biquad, Cascade};
pub use response::{Complex, FrequencyResponse};
