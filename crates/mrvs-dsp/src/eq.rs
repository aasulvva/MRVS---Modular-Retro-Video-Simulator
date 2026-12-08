//! Tape equalisation from the standards' time constants, and FM broadcast emphasis.
//!
//! A tape standard fixes the flux recorded for a constant input with two time constants: flat
//! in the middle, rising 6 dB/octave below 1/(2πτ_lf) and falling 6 dB/octave above
//! 1/(2πτ_hf) (IEC 60094):
//!
//! N(s) = (1 + sτ_lf) / (sτ_lf · (1 + sτ_hf)).
//!
//! [`TapeEq::record`] is that curve, from the input to the flux; [`TapeEq::playback`] is its
//! inverse, from the flux back to a flat signal (the replay head's differentiation and the
//! amplifier's integration cancel and aren't modelled). Whatever sits between them (the tape's
//! losses, saturation, self-erasure, hiss) is shaped as on a real machine. The LF rise is
//! unbounded in the standard; here it levels off [`LF_LIMIT_DB`] above mid-band, as a real
//! record amplifier's does, so DC stays finite. Both directions use the same bilinear pre-warp,
//! so a record and playback pair is flat to rounding; the warp leaves the curve itself a little
//! high near the top of the band (+1.4 dB at 10 kHz for 120 µs at 48 kHz).
//!
//! Shelving and peaking filters are [`Biquad::low_shelf`](crate::Biquad::low_shelf),
//! [`high_shelf`](crate::Biquad::high_shelf) and [`peaking`](crate::Biquad::peaking).

use std::f64::consts::PI;

use realfft::num_complex::Complex;

use crate::emphasis::LinearEmphasis;
use crate::iir::{Cascade, CascadeState, analog};
use crate::response::FrequencyResponse;

/// How far the record EQ's LF rise goes above mid-band, dB.
pub const LF_LIMIT_DB: f64 = 20.0;

/// A tape standard's two equalisation time constants, s. `lf_s` is `None` where the standard
/// has no LF term (flux constant down to DC).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeConstants {
    pub lf_s: Option<f64>,
    pub hf_s: f64,
}

impl TimeConstants {
    /// IEC Type I cassette (ferric, "normal"): 3180 µs and 120 µs.
    pub const IEC_TYPE_I: TimeConstants = TimeConstants::new(Some(3180e-6), 120e-6);
    /// IEC Types II and IV cassette (chrome and metal): 3180 µs and 70 µs.
    pub const IEC_TYPE_II: TimeConstants = TimeConstants::new(Some(3180e-6), 70e-6);
    /// NAB open reel at 7½ and 15 in/s: 3180 µs and 50 µs.
    pub const NAB: TimeConstants = TimeConstants::new(Some(3180e-6), 50e-6);
    /// IEC (CCIR) open reel at 7½ in/s: 70 µs.
    pub const IEC_REEL_7_5: TimeConstants = TimeConstants::new(None, 70e-6);
    /// IEC (CCIR) open reel at 15 in/s: 35 µs.
    pub const IEC_REEL_15: TimeConstants = TimeConstants::new(None, 35e-6);

    pub const fn new(lf_s: Option<f64>, hf_s: f64) -> Self {
        TimeConstants { lf_s, hf_s }
    }
}

/// A tape standard's record or playback equalisation (see the module docs).
#[derive(Debug, Clone, PartialEq)]
pub struct TapeEq {
    analog: analog::Section,
    cascade: Cascade,
}

impl TapeEq {
    /// The record equalisation: input to flux.
    pub fn record(fs: f64, tc: TimeConstants) -> Self {
        let (b, a) = Self::flux(tc);
        Self::build(fs, tc, b, a)
    }

    /// The playback equalisation: flux back to a flat signal.
    pub fn playback(fs: f64, tc: TimeConstants) -> Self {
        let (b, a) = Self::flux(tc);
        Self::build(fs, tc, a, b)
    }

    /// The flux curve's numerator and denominator.
    fn flux(tc: TimeConstants) -> ([f64; 3], [f64; 3]) {
        let t2 = tc.hf_s;
        match tc.lf_s {
            // (1 + sτ1) / ((1/G + sτ1)(1 + sτ2)): the LF rise levels off at G.
            Some(t1) => {
                let g = libm::pow(10.0, -LF_LIMIT_DB / 20.0);
                ([1.0, t1, 0.0], [g, t1 + g * t2, t1 * t2])
            }
            None => ([1.0, 0.0, 0.0], [1.0, t2, 0.0]),
        }
    }

    fn build(fs: f64, tc: TimeConstants, b: [f64; 3], a: [f64; 3]) -> Self {
        let analog = analog::Section { b, a };
        // Pre-warp at the HF corner, where the response matters most.
        let prewarp = (1.0 / (2.0 * PI * tc.hf_s)).min(0.4 * fs);
        TapeEq {
            analog,
            cascade: Cascade::from_analog(&[analog], fs, Some(prewarp)),
        }
    }

    /// The response of the analog network being modelled.
    pub fn analog_response(&self, f_hz: f64) -> Complex<f64> {
        self.analog.response(f_hz)
    }

    pub fn cascade(&self) -> &Cascade {
        &self.cascade
    }

    /// Filters a block from the steady state of its first sample.
    pub fn apply(&self, input: &[f32], output: &mut [f32]) {
        self.cascade.apply(input, output);
    }

    /// Filters a block, continuing from `state` (see [`Cascade::state`]).
    pub fn process(&self, state: &mut CascadeState, input: &[f32], output: &mut [f32]) {
        self.cascade.process(state, input, output);
    }
}

impl FrequencyResponse for TapeEq {
    fn response(&self, f_hz: f64, fs: f64) -> Complex<f64> {
        self.cascade.response(f_hz, fs)
    }
}

/// FM broadcast emphasis: 50 µs (Europe, most of the world).
pub const FM_50_US: f64 = 50e-6;
/// FM broadcast emphasis: 75 µs (the Americas, Korea; also BTSC's L+R).
pub const FM_75_US: f64 = 75e-6;
/// Where an FM pre-emphasis levels off, dB: above the audio band (the transmitter's 15 kHz
/// low-pass limits it on air).
pub const FM_HF_LIMIT_DB: f64 = 20.0;

/// FM pre-emphasis with time constant `tau_s` ([`FM_50_US`], [`FM_75_US`]).
pub fn fm_pre(fs: f64, tau_s: f64) -> LinearEmphasis {
    LinearEmphasis::pre(fs, tau_s, FM_HF_LIMIT_DB)
}

/// The matching FM de-emphasis.
///
/// At audio rates the bilinear transform bends both a little (within 0.7 dB of the analog curve
/// to 10 kHz at 48 kHz, 1.7 dB high at 15 kHz); a pair still inverts to rounding.
pub fn fm_de(fs: f64, tau_s: f64) -> LinearEmphasis {
    LinearEmphasis::de(fs, tau_s, FM_HF_LIMIT_DB)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::db;

    const FS: f64 = 48_000.0;
    const ALL: [TimeConstants; 5] = [
        TimeConstants::IEC_TYPE_I,
        TimeConstants::IEC_TYPE_II,
        TimeConstants::NAB,
        TimeConstants::IEC_REEL_7_5,
        TimeConstants::IEC_REEL_15,
    ];

    #[test]
    fn record_follows_the_flux_curve() {
        let r = TapeEq::record(FS, TimeConstants::IEC_TYPE_I);
        // Flat in the middle, 3 dB down at the HF corner, 3 dB up at the LF one.
        let at = |f: f64| db(r.response(f, FS).norm());
        assert!(at(400.0).abs() < 0.5, "{}", at(400.0));
        let f2 = 1.0 / (2.0 * PI * 120e-6);
        assert!((at(f2) + 3.01).abs() < 0.1, "{}", at(f2));
        let f1 = 1.0 / (2.0 * PI * 3180e-6);
        assert!((at(f1) - 3.0).abs() < 0.2, "{}", at(f1));
        // Bounded at DC.
        assert!((at(0.01) - LF_LIMIT_DB).abs() < 0.1, "{}", at(0.01));
        // The digital filter matches the analog curve to a few kHz (the bilinear transform
        // warps it above: +1.4 dB at 10 kHz at 48 kHz).
        for f in [20.0, 100.0, 1000.0, 3000.0] {
            let d = at(f) - db(r.analog_response(f).norm());
            assert!(d.abs() < 0.2, "{f}: {d}");
        }
    }

    #[test]
    fn record_and_playback_invert() {
        for tc in ALL {
            let (r, p) = (TapeEq::record(FS, tc), TapeEq::playback(FS, tc));
            for f in [20.0, 100.0, 1000.0, 10_000.0, 20_000.0] {
                let g = r.response(f, FS) * p.response(f, FS);
                assert!((g.norm() - 1.0).abs() < 1e-9, "{tc:?} {f}: {g}");
            }
        }
    }

    #[test]
    fn fm_emphasis_follows_the_analog_curve() {
        for tau in [FM_50_US, FM_75_US] {
            let (p, d) = (fm_pre(FS, tau), fm_de(FS, tau));
            for f in [100.0, 1000.0, 3000.0, 10_000.0] {
                let err = db(p.response(f, FS).norm()) - db(p.analog_response(f).norm());
                assert!(err.abs() < 0.7, "{tau} {f}: {err}");
                let g = p.response(f, FS) * d.response(f, FS);
                assert!((g.norm() - 1.0).abs() < 1e-9);
            }
        }
    }
}
