//! Analog tape engines (colour-under, component CTDM, direct FM) and the per-format parameter sets.
//!
//! Part of MRVS, the Modular Retro Video Simulator. See `docs/ARCHITECTURE.md`.
//!
//! - [`colour_under`]: the heterodyne colour-under engine (VHS, S-VHS, Betamax, Video8, Hi8,
//!   U-matic, Philips VCR, Video 2000) and its parameter-set types.
//! - [`direct_fm`]: the direct-FM engine (LaserDisc, 1-inch, quadruplex) and its parameter-set
//!   types.
//! - [`deck`]: the deck around an engine (Y/C split, DOC, TBC, noise reduction, picture control)
//!   and generations of dubbing.
//! - [`deck_audio`]: a deck's sound (the linear track and/or the Hi-Fi / AFM carriers, and the
//!   output switch between them) through generations of dubbing.
//! - [`formats`]: the formats' parameter sets.
//! - [`hifi_audio`]: the Hi-Fi / AFM audio (FM carriers on the rotary heads) and its parameter
//!   sets.
//! - [`linear_audio`]: the linear (longitudinal) audio track and its parameter sets.
//! - [`modules`]: the format modules for the pipeline graph.

pub mod colour_under;
pub mod deck;
pub mod deck_audio;
pub mod direct_fm;
pub mod formats;
pub mod hifi_audio;
pub mod linear_audio;
pub mod modules;
mod track;

use mrvs_dsp::fir::{Align, Fir};
use mrvs_dsp::iir::analog::{Shape, lowpass};

/// The order and pole layout of a deck's luma low-passes (record and playback).
const LUMA_LOWPASS: (usize, Shape) = (4, Shape::Butterworth);
/// How far down a luma low-pass's impulse response is cut.
const LUMA_LOWPASS_ATTEN_DB: f64 = 60.0;

/// A deck's luma low-pass, −3 dB at `corner_hz`, so that the record and playback filters
/// together are −6 dB there: the LC ladder the circuit is, so an edge rings only after it,
/// centred (its DC group delay taken out) as the deck's delay lines line luma up with chroma
/// and sync.
pub(crate) fn luma_lowpass(fs: f64, corner_hz: f64) -> Fir {
    let (order, shape) = LUMA_LOWPASS;
    Fir::from_analog(
        fs,
        &lowpass(order, corner_hz, -3.0, shape),
        LUMA_LOWPASS_ATTEN_DB,
        Align::Centre,
    )
}
