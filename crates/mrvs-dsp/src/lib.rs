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
//! - [`emphasis`]: linear and level-dependent pre-/de-emphasis; [`eq`]: tape record/playback
//!   equalisation from time constants, FM broadcast emphasis.
//! - Audio: [`detector`] (peak, r.m.s. and syllabic level detectors), [`agc`] (a levelling
//!   amplifier, a recorder's ALC), [`transport`] (the speed
//!   fluctuations shared by video time-base error and audio wow and flutter), [`tape`]
//!   (saturation, HF self-erasure), [`compander`] (dbx Type I and II, CX, Hi-Fi and BTSC noise
//!   reduction, mistracking), [`dolby`] (Dolby B and C sliding bands), [`nicam`] (near-instantaneous companding, J.17),
//!   [`loudness`] (BS.1770 / EBU R128 LUFS).
//! - [`clip`], [`noise`] (also hiss, hum and dropouts), [`delay`], [`pll`] (tracking loops).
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

pub mod agc;
pub mod cfir;
pub mod clip;
pub mod compander;
pub mod delay;
pub mod detector;
pub mod dolby;
pub mod emphasis;
pub mod eq;
pub mod fft;
pub mod fir;
pub mod fm;
pub mod hilbert;
pub mod iir;
pub mod loudness;
pub mod math;
pub mod nicam;
pub mod noise;
pub mod pll;
pub mod pulse;
pub mod resample;
pub mod response;
pub mod stretch;
pub mod tape;
pub mod transport;
pub mod window;

pub use cfir::{ComplexFir, ComplexFirScratch};
pub use fir::{Align, Fir, FirScratch, FirStream};
pub use fm::{FmMap, FmModulator, QuadratureDemod, ZeroCrossingDemod};
pub use iir::{Biquad, Cascade};
pub use resample::Interpolator;
pub use response::{Complex, FrequencyResponse};
