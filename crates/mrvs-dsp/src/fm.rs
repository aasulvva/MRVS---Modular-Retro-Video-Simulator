//! FM modulation and demodulation.
//!
//! [`FmModulator`] holds the instantaneous frequency for one sample and integrates it in a 64-bit
//! fixed-point phase accumulator, so phase is exact and continuous across calls (and lines).
//! [`QuadratureDemod`] mixes down to complex baseband and differentiates the phase; with the
//! modulator's per-sample hold, the round trip is exact apart from the baseband filter.
//! [`ZeroCrossingDemod`] counts zero crossings like an analog pulse-count detector.

use std::f64::consts::PI;

use crate::fir::{Fir, FirScratch};
use crate::math::{atan2, sin_cos_turns};
use crate::resample::Interpolator;

/// 2^64 as f64.
const TWO_POW_64: f64 = 18_446_744_073_709_551_616.0;

/// A linear map between signal level and instantaneous frequency, set by two points (for VHS,
/// sync tip → 3.4 MHz and peak white → 4.4 MHz).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FmMap {
    level_a: f64,
    freq_a: f64,
    hz_per_level: f64,
}

impl FmMap {
    /// The map through (`a.0` level, `a.1` Hz) and (`b.0`, `b.1`).
    pub fn new(a: (f64, f64), b: (f64, f64)) -> Self {
        assert!(a.0 != b.0, "the two levels must differ");
        FmMap {
            level_a: a.0,
            freq_a: a.1,
            hz_per_level: (b.1 - a.1) / (b.0 - a.0),
        }
    }

    pub fn freq(&self, level: f64) -> f64 {
        self.freq_a + (level - self.level_a) * self.hz_per_level
    }

    pub fn level(&self, freq_hz: f64) -> f64 {
        self.level_a + (freq_hz - self.freq_a) / self.hz_per_level
    }
}

/// Phase in turns, in [−0.5, 0.5), from a 64-bit phase.
#[inline]
fn turns(phase: u64) -> f32 {
    ((phase >> 32) as u32 as i32) as f32 * (1.0 / 4_294_967_296.0)
}

/// An FM modulator with continuous phase.
///
/// The frequency for sample n is held until sample n + 1, so in continuous time the
/// instantaneous frequency is centred half a sample after the input (9 ns at 54 MS/s).
/// [`QuadratureDemod`] undoes this exactly; [`ZeroCrossingDemod`], which measures continuous
/// time like an analog detector, returns the signal half a sample late.
#[derive(Debug, Clone)]
pub struct FmModulator {
    map: FmMap,
    /// Phase increment per sample (in 2^-64 turns) at level 0, and per unit of level.
    inc0: f64,
    inc1: f64,
    phase: u64,
}

impl FmModulator {
    pub fn new(fs: f64, map: FmMap) -> Self {
        FmModulator {
            map,
            inc0: map.freq(0.0) / fs * TWO_POW_64,
            inc1: map.hz_per_level / fs * TWO_POW_64,
            phase: 0,
        }
    }

    pub fn map(&self) -> &FmMap {
        &self.map
    }

    /// The current phase, in 2^-64 turns.
    pub fn phase(&self) -> u64 {
        self.phase
    }

    pub fn set_phase(&mut self, phase: u64) {
        self.phase = phase;
    }

    #[inline]
    fn step(&mut self, level: f32) -> u64 {
        let p = self.phase;
        let inc = self.inc0 + self.inc1 * f64::from(level);
        self.phase = p.wrapping_add(inc as i64 as u64);
        p
    }

    /// `output[n] = cos(phase)`, unit amplitude.
    pub fn modulate(&mut self, input: &[f32], output: &mut [f32]) {
        assert_eq!(input.len(), output.len(), "input and output lengths differ");
        for (x, o) in input.iter().zip(output.iter_mut()) {
            *o = sin_cos_turns(turns(self.step(*x))).1;
        }
    }

    /// The analytic output: `i = cos(phase)`, `q = sin(phase)`.
    pub fn modulate_iq(&mut self, input: &[f32], i: &mut [f32], q: &mut [f32]) {
        assert!(input.len() == i.len() && input.len() == q.len());
        for ((x, i), q) in input.iter().zip(i.iter_mut()).zip(q.iter_mut()) {
            let (s, c) = sin_cos_turns(turns(self.step(*x)));
            *i = c;
            *q = s;
        }
    }
}

/// Buffers for [`QuadratureDemod`]; keep one per thread.
#[derive(Default)]
pub struct DemodScratch {
    i: Vec<f32>,
    q: Vec<f32>,
    fi: Vec<f32>,
    fq: Vec<f32>,
    fir: FirScratch,
}

/// A quadrature (phase-differentiating) FM demodulator.
#[derive(Debug, Clone)]
pub struct QuadratureDemod {
    fs: f64,
    map: FmMap,
    centre_hz: f64,
    lpf: Fir,
}

impl QuadratureDemod {
    /// Mixes down by `centre_hz` and keeps ±`half_bandwidth_hz` of FM spectrum around it. The
    /// filter rejects the mixing image at −2·centre.
    pub fn new(fs: f64, map: FmMap, centre_hz: f64, half_bandwidth_hz: f64) -> Self {
        let stop = (2.0 * centre_hz - half_bandwidth_hz).min(fs / 2.0);
        assert!(
            stop > half_bandwidth_hz,
            "bandwidth too wide for the carrier"
        );
        let lpf = Fir::lowpass(
            fs,
            (half_bandwidth_hz + stop) / 2.0,
            stop - half_bandwidth_hz,
            90.0,
        );
        QuadratureDemod {
            fs,
            map,
            centre_hz,
            lpf,
        }
    }

    /// Demodulates a real FM signal to levels. The output has the full rate and still needs the
    /// format's video low-pass. The last sample repeats the one before it.
    pub fn demod(&self, input: &[f32], output: &mut [f32], scratch: &mut DemodScratch) {
        let n = input.len();
        assert_eq!(n, output.len(), "input and output lengths differ");
        let DemodScratch { i, q, fi, fq, fir } = scratch;
        for v in [&mut *i, &mut *q, &mut *fi, &mut *fq] {
            v.clear();
            v.resize(n, 0.0);
        }
        let inc = (self.centre_hz / self.fs * TWO_POW_64) as i64 as u64;
        let mut phase = 0u64;
        for (k, x) in input.iter().enumerate() {
            let (s, c) = sin_cos_turns(turns(phase));
            i[k] = 2.0 * x * c;
            q[k] = -2.0 * x * s;
            phase = phase.wrapping_add(inc);
        }
        self.lpf.apply(i, fi, fir);
        self.lpf.apply(q, fq, fir);
        self.demod_iq(fi, fq, output);
    }

    /// Demodulates complex baseband centred on `centre_hz` (what [`QuadratureDemod::demod`] mixes
    /// down to). For an analytic RF signal, build the demodulator with a centre of 0.
    pub fn demod_iq(&self, i: &[f32], q: &[f32], output: &mut [f32]) {
        let n = output.len();
        assert!(i.len() == n && q.len() == n);
        if n == 0 {
            return;
        }
        let scale = self.fs / (2.0 * PI);
        for k in 0..n.saturating_sub(1) {
            // arg(z[k+1] · conj(z[k]))
            let re = i[k + 1] * i[k] + q[k + 1] * q[k];
            let im = q[k + 1] * i[k] - i[k + 1] * q[k];
            let f = self.centre_hz + f64::from(atan2(im, re)) * scale;
            output[k] = self.map.level(f) as f32;
        }
        output[n - 1] = if n > 1 {
            output[n - 2]
        } else {
            self.map.level(self.centre_hz) as f32
        };
    }
}

/// A zero-crossing (pulse-count) FM demodulator. Each crossing deposits a pulse of fixed area
/// at its interpolated time, so the low-passed output is proportional to the crossing rate, as in
/// an analog pulse-count detector. Pulses are band-limited (placed with the [`Interpolator`]
/// kernel) so they don't alias. The raw output is spiky: always low-pass filter it.
#[derive(Debug, Clone)]
pub struct ZeroCrossingDemod {
    fs: f64,
    map: FmMap,
    kernel: Interpolator,
}

impl ZeroCrossingDemod {
    pub fn new(fs: f64, map: FmMap) -> Self {
        ZeroCrossingDemod {
            fs,
            map,
            kernel: Interpolator::new(),
        }
    }

    pub fn demod(&self, input: &[f32], output: &mut [f32]) {
        assert_eq!(input.len(), output.len(), "input and output lengths differ");
        // Accumulate frequency (Hz) as pulses: each crossing is half a cycle, worth fs/2 Hz over
        // one sample.
        output.fill(0.0);
        let area = (self.fs / 2.0) as f32;
        let n = output.len() as i64;
        for k in 0..input.len().saturating_sub(1) {
            let (a, b) = (input[k], input[k + 1]);
            if (a < 0.0) != (b < 0.0) {
                let t = self.crossing(input, k, a, b);
                let (first, w, sum) = self.kernel.weights(t);
                let scale = area / sum;
                for (j, wj) in w.iter().enumerate() {
                    let i = first + j as i64;
                    if (0..n).contains(&i) {
                        output[i as usize] += wj * scale;
                    }
                }
            }
        }
        let (l0, k) = (self.map.level(0.0), 1.0 / self.map.hz_per_level);
        for o in output.iter_mut() {
            *o = (l0 + f64::from(*o) * k) as f32;
        }
    }

    /// The time of the zero crossing between samples `k` (value `a`) and `k + 1` (value `b`) of
    /// the continuous (band-limited) signal, as an analog detector sees it: linear
    /// interpolation, refined by one regula-falsi step on the interpolated waveform (a second
    /// step gains nothing measurable).
    fn crossing(&self, input: &[f32], k: usize, a: f32, b: f32) -> f64 {
        let (lo, hi) = (k as f64, k as f64 + 1.0);
        let (va, vb) = (f64::from(a), f64::from(b));
        let t = lo + va / (va - vb);
        let v = f64::from(self.kernel.sample_at(input, t));
        // Keep the sub-interval that still brackets the crossing and interpolate again.
        let ((lo, va), (hi, vb)) = if (v < 0.0) == (va < 0.0) {
            ((t, v), (hi, vb))
        } else {
            ((lo, va), (t, v))
        };
        if va == vb {
            t
        } else {
            lo + va * (hi - lo) / (va - vb)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 54.0e6;

    #[test]
    fn map_round_trips() {
        let m = FmMap::new((-0.3, 3.4e6), (1.0, 4.4e6));
        assert!((m.freq(-0.3) - 3.4e6).abs() < 1e-6);
        assert!((m.level(4.4e6) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn constant_level_gives_a_pure_tone() {
        let map = FmMap::new((0.0, 3.4e6), (1.0, 4.4e6));
        let mut m = FmModulator::new(FS, map);
        let mut out = vec![0.0; 1000];
        m.modulate(&[0.5; 1000], &mut out);
        let w = 2.0 * PI * 3.9e6 / FS;
        for (n, v) in out.iter().enumerate() {
            assert!((v - libm::cos(w * n as f64) as f32).abs() < 1e-5, "{n}");
        }
    }

    #[test]
    fn phase_is_continuous_across_calls() {
        let map = FmMap::new((0.0, 3.4e6), (1.0, 4.4e6));
        let input: Vec<f32> = (0..3000).map(|i| ((i % 97) as f32) / 97.0).collect();
        let mut whole = vec![0.0; 3000];
        FmModulator::new(FS, map).modulate(&input, &mut whole);
        let mut m = FmModulator::new(FS, map);
        let mut parts = vec![0.0; 3000];
        for (a, b) in [(0, 858), (858, 1716), (1716, 3000)] {
            m.modulate(&input[a..b], &mut parts[a..b]);
        }
        assert_eq!(whole, parts);
    }
}
