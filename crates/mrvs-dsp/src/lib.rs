//! DSP building blocks: FIR/IIR filters, resampling, FM modulation and demodulation, Hilbert
//! transform, emphasis, clipping, noise generators, delay lines and tracking loops.
//!
//! Part of MRVS, the Modular Retro Video Simulator. See `docs/ARCHITECTURE.md`.
//!
//! - Filters: [`fir`] (windowed-sinc design, direct or FFT application), [`cfir`] (complex taps,
//!   for I/Q signals), [`iir`] (RBJ biquads, cascades, analog prototypes), [`pulse`] (Gaussian,
//!   raised cosine, 2T/T), [`hilbert`].
//! - [`fft`]: 2D and 3D FFTs over small real tiles.
//! - [`resample`]: band-limited reads at any position, fractional delays, rate changes.
//! - [`stretch`]: changing audio's speed and keeping its pitch (WSOLA).
//! - [`fm`]: modulator, quadrature and zero-crossing demodulators.
//! - [`emphasis`]: linear and level-dependent pre-/de-emphasis.
//! - [`clip`], [`noise`], [`delay`], [`pll`] (tracking loops).
//! - [`response`]: designed and measured frequency responses; [`math`]: deterministic maths.
//!
//! # Conventions
//! - Samples are `f32`. Design maths and IIR state are `f64`.
//! - Processing writes into caller-provided slices and doesn't allocate in inner loops. Filters
//!   are `Sync`; give each thread its own scratch ([`fir::FirScratch`], [`fm::DemodScratch`]).
//! - Block filters work in "same" mode: output aligned with input, edges extended.
//!
//! # Determinism
//! The same input gives bit-identical output on every machine:
//! - design maths uses the pure-Rust `libm`, never the platform's maths library;
//! - per-sample maths uses MRVS's own polynomial `sin_cos_turns` and `atan2` ([`math`]);
//! - SIMD comes only from auto-vectorisation of loops written with a fixed summation order (no
//!   runtime CPU dispatch, no `unsafe`);
//! - FFTs use rustfft's scalar code path (its AVX/SSE/NEON paths, chosen at run time, are off).

pub mod cfir;
pub mod clip;
pub mod delay;
pub mod emphasis;
pub mod fft;
pub mod fir;
pub mod fm;
pub mod hilbert;
pub mod iir;
pub mod math;
pub mod noise;
pub mod pll;
pub mod pulse;
pub mod resample;
pub mod response;
pub mod stretch;
pub mod window;

pub use cfir::{ComplexFir, ComplexFirScratch};
pub use fir::{Fir, FirScratch, FirStream};
pub use fm::{FmMap, FmModulator, QuadratureDemod, ZeroCrossingDemod};
pub use iir::{Biquad, Cascade};
pub use resample::Interpolator;
pub use response::{Complex, FrequencyResponse};
