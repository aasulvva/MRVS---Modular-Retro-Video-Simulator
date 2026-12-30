//! What magnetic tape does to audio's level: saturation toward its maximum output level, the
//! self-erasure of strong high frequencies, and the spacing loss of a head lifted off the tape. Hiss, hum and dropouts are in
//! [`noise`](crate::noise); wow and flutter in [`transport`](crate::transport).

use std::f64::consts::PI;

use crate::detector::{DetectorKind, DetectorState, LevelDetector};
use crate::iir::{Biquad, BiquadState, analog};

/// The distortion at a tape's maximum output level (MOL): 3% third-harmonic, by convention.
pub const MOL_THD: f64 = 0.03;

/// Tape saturation: a smooth compression (`L·tanh(x/L)`) that is linear at low levels and
/// reaches [`MOL_THD`] for a sine of peak `mol`, levelling off a little above it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Saturation {
    limit: f64,
}

/// The total harmonic distortion of `tanh(r·sin θ)`, from one period.
fn tanh_thd(r: f64) -> f64 {
    const N: usize = 256;
    let y: Vec<f64> = (0..N)
        .map(|n| libm::tanh(r * libm::sin(2.0 * PI * n as f64 / N as f64)))
        .collect();
    // An odd function of a sine: only odd sine harmonics.
    let harmonic = |k: usize| {
        let s: f64 = y
            .iter()
            .enumerate()
            .map(|(n, v)| v * libm::sin(2.0 * PI * (k * n) as f64 / N as f64))
            .sum();
        2.0 * s / N as f64
    };
    let distortion: f64 = (3..40).step_by(2).map(|k| harmonic(k).powi(2)).sum();
    libm::sqrt(distortion) / harmonic(1)
}

impl Saturation {
    /// Saturation whose maximum output level (a sine's peak at [`MOL_THD`]) is `mol`.
    pub fn new(mol: f64) -> Self {
        // tanh's distortion rises with the drive: bisect for the drive that gives MOL_THD.
        let (mut lo, mut hi) = (0.01, 3.0);
        for _ in 0..60 {
            let mid = 0.5 * (lo + hi);
            if tanh_thd(mid) < MOL_THD {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Saturation {
            limit: mol / (0.5 * (lo + hi)),
        }
    }

    /// The level the output approaches as the input grows.
    pub fn limit(&self) -> f64 {
        self.limit
    }

    #[inline]
    pub fn tick(&self, x: f64) -> f64 {
        self.limit * libm::tanh(x / self.limit)
    }

    pub fn apply(&self, samples: &mut [f32]) {
        for v in samples {
            *v = self.tick(f64::from(*v)) as f32;
        }
    }
}

/// High-frequency self-erasure: strong high frequencies partly erase themselves as they're
/// recorded (and, at short wavelengths, the bias does too). A first-order shelf above `corner`
/// whose cut follows the envelope of what's above it: half the full loss when the envelope is
/// at `onset`, approaching `max_loss_db` as it grows.
#[derive(Debug, Clone, PartialEq)]
pub struct HfSelfErasure {
    highpass: Biquad,
    detector: LevelDetector,
    onset: f64,
    min_gain: f64,
}

/// The state of an [`HfSelfErasure`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HfSelfErasureState {
    highpass: BiquadState,
    detector: DetectorState,
}

/// The HF envelope's attack and release, s.
const ERASURE_ATTACK_S: f64 = 0.001;
const ERASURE_RELEASE_S: f64 = 0.05;

impl HfSelfErasure {
    pub fn new(fs: f64, corner_hz: f64, onset: f64, max_loss_db: f64) -> Self {
        let tau = 1.0 / (2.0 * PI * corner_hz);
        let section = analog::Section {
            b: [0.0, tau, 0.0],
            a: [1.0, tau, 0.0],
        };
        HfSelfErasure {
            highpass: section.bilinear(fs, Some(corner_hz)),
            detector: LevelDetector::new(
                fs,
                DetectorKind::Peak,
                ERASURE_ATTACK_S,
                ERASURE_RELEASE_S,
            ),
            onset,
            min_gain: libm::pow(10.0, -max_loss_db.abs() / 20.0),
        }
    }

    /// The high frequencies' gain with their envelope at `level`.
    pub fn gain(&self, level: f64) -> f64 {
        let e2 = level * level;
        let share = e2 / (e2 + self.onset * self.onset);
        1.0 - share * (1.0 - self.min_gain)
    }

    pub fn process(&self, state: &mut HfSelfErasureState, input: &[f32], output: &mut [f32]) {
        assert_eq!(input.len(), output.len(), "input and output lengths differ");
        for (x, o) in input.iter().zip(output.iter_mut()) {
            let x = f64::from(*x);
            let hf = self.highpass.tick(&mut state.highpass, x);
            let level = self.detector.tick(&mut state.detector, hf);
            *o = (x - (1.0 - self.gain(level)) * hf) as f32;
        }
    }
}

/// The step between a [`SpacingLoss`]'s filters, as the loss at its top frequency, dB.
const SPACING_STEP_DB: f64 = 3.0;

/// A spacing loss that changes from sample to sample: the head lifted `d` µm off the tape
/// loses `exp(−2π·d/λ)`, 54.6·d/λ dB, so the treble goes and the bass stays. A bank of
/// linear-phase filters at evenly spaced lifts (neighbours [`SPACING_STEP_DB`] apart at the top
/// frequency), crossfaded per sample; all share one delay, so the crossfade only moves the
/// magnitude. With no lift the input is only delayed.
#[derive(Debug, Clone)]
pub struct SpacingLoss {
    /// Each lift's taps (`k · step_um`), reversed; the first (no lift) unused.
    bank: Vec<Vec<f32>>,
    step_um: f64,
    delay: usize,
}

/// A [`SpacingLoss`]'s history.
#[derive(Debug, Clone)]
pub struct SpacingLossState {
    buf: Vec<f32>,
}

impl SpacingLoss {
    /// Lifts up to `max_um` on tape moving at `tape_um_s`, with filters of `taps` taps (odd)
    /// stepped by their loss at `top_hz`.
    pub fn new(fs: f64, tape_um_s: f64, top_hz: f64, max_um: f64, taps: usize) -> Self {
        let loss_db_per_um =
            20.0 * libm::log10(core::f64::consts::E) * 2.0 * PI * top_hz / tape_um_s;
        let step_um = SPACING_STEP_DB / loss_db_per_um;
        let count = (max_um / step_um).ceil().max(1.0) as usize + 1;
        let bank = (0..count)
            .map(|k| {
                let d = k as f64 * step_um;
                let fir = crate::Fir::from_response(fs, taps, 60.0, |f| {
                    libm::exp(-2.0 * PI * d * f / tape_um_s)
                });
                fir.taps().iter().rev().copied().collect()
            })
            .collect();
        SpacingLoss {
            bank,
            step_um,
            delay: (taps - 1) / 2,
        }
    }

    /// The output's delay, samples.
    pub fn delay(&self) -> usize {
        self.delay
    }

    /// The highest lift the bank reaches, µm (more is held there).
    pub fn max_um(&self) -> f64 {
        (self.bank.len() - 1) as f64 * self.step_um
    }

    /// No history.
    pub fn state(&self) -> SpacingLossState {
        SpacingLossState {
            buf: vec![0.0; 2 * self.delay],
        }
    }

    /// Filters `input` with the head lifted `lift_um` (one per sample) into `output`.
    pub fn process(
        &self,
        state: &mut SpacingLossState,
        input: &[f32],
        lift_um: &[f32],
        output: &mut [f32],
    ) {
        assert_eq!(input.len(), output.len(), "input and output lengths differ");
        assert_eq!(input.len(), lift_um.len(), "a lift for each sample");
        let len = 2 * self.delay + 1;
        let last = self.bank.len() - 1;
        state.buf.extend_from_slice(input);
        for (n, (o, &d)) in output.iter_mut().zip(lift_um).enumerate() {
            let window = &state.buf[n..n + len];
            let at = |k: usize| {
                if k == 0 {
                    window[self.delay]
                } else {
                    crate::fir::dot(&self.bank[k], window)
                }
            };
            let x = f64::from(d.max(0.0)) / self.step_um;
            let k = (x as usize).min(last);
            let frac = if k == last {
                0.0
            } else {
                (x - k as f64) as f32
            };
            *o = if frac == 0.0 {
                at(k)
            } else {
                (1.0 - frac) * at(k) + frac * at(k + 1)
            };
        }
        state.buf.drain(..input.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::db;

    const FS: f64 = 48_000.0;

    fn tone(f: f64, amp: f64, secs: f64) -> Vec<f32> {
        (0..(secs * FS) as usize)
            .map(|n| (amp * libm::sin(2.0 * PI * f * n as f64 / FS)) as f32)
            .collect()
    }

    /// The amplitude of `f` in `x` (from its second half).
    fn amplitude(x: &[f32], f: f64) -> f64 {
        let h = &x[x.len() / 2..];
        let (mut s, mut c) = (0.0, 0.0);
        for (n, v) in h.iter().enumerate() {
            let w = 2.0 * PI * f * (n + x.len() / 2) as f64 / FS;
            s += f64::from(*v) * libm::sin(w);
            c += f64::from(*v) * libm::cos(w);
        }
        2.0 * libm::sqrt(s * s + c * c) / h.len() as f64
    }

    #[test]
    fn mol_gives_three_percent_third_harmonic() {
        let s = Saturation::new(0.8);
        let mut x = tone(1000.0, 0.8, 0.2);
        s.apply(&mut x);
        let (h1, h3) = (amplitude(&x, 1000.0), amplitude(&x, 3000.0));
        assert!((h3 / h1 - MOL_THD).abs() < 0.002, "{}", h3 / h1);
        // Linear at low levels, bounded at high ones.
        assert!((s.tick(0.001) - 0.001).abs() < 1e-8);
        assert!(s.tick(100.0) <= s.limit());
    }

    #[test]
    fn self_erasure_takes_loud_highs_only() {
        let e = HfSelfErasure::new(FS, 4000.0, 0.3, 6.0);
        let run = |f: f64, amp: f64| {
            let x = tone(f, amp, 0.3);
            let mut y = vec![0.0; x.len()];
            e.process(&mut HfSelfErasureState::default(), &x, &mut y);
            db(amplitude(&y, f) / amp)
        };
        assert!(run(10_000.0, 0.01).abs() < 0.05, "{}", run(10_000.0, 0.01));
        assert!(run(10_000.0, 1.0) < -3.0, "{}", run(10_000.0, 1.0));
        assert!(run(100.0, 1.0).abs() < 0.1, "{}", run(100.0, 1.0));
        assert!(run(10_000.0, 1.0) > -6.0);
    }

    /// VHS EP's speed, µm/s.
    const EP_UM_S: f64 = 11_120.0;

    fn spacing_run(s: &SpacingLoss, x: &[f32], lift: f32, chunk: usize) -> Vec<f32> {
        let mut st = s.state();
        let mut y = vec![0.0; x.len()];
        let lifts = vec![lift; chunk];
        for (xi, yi) in x.chunks(chunk).zip(y.chunks_mut(chunk)) {
            s.process(&mut st, xi, &lifts[..xi.len()], yi);
        }
        y
    }

    #[test]
    fn a_steady_lift_follows_the_spacing_loss() {
        let s = SpacingLoss::new(FS, EP_UM_S, 12_000.0, 3.0, 127);
        for lift in [0.25, 0.6, 1.0, 1.9] {
            for f in [200.0, 1000.0, 3000.0, 6000.0] {
                let want = -54.575 * lift * f / EP_UM_S;
                if want < -40.0 {
                    continue;
                }
                let y = spacing_run(&s, &tone(f, 1.0, 0.2), lift as f32, 960);
                let got = db(amplitude(&y, f));
                assert!(
                    (got - want).abs() < 1.0,
                    "{lift} µm at {f} Hz: {got:.2} vs {want:.2}"
                );
            }
        }
    }

    #[test]
    fn no_lift_is_a_pure_delay() {
        let s = SpacingLoss::new(FS, EP_UM_S, 12_000.0, 3.0, 127);
        let x = tone(1234.0, 0.7, 0.05);
        let y = spacing_run(&s, &x, 0.0, 333);
        let d = s.delay();
        assert_eq!(&y[d..], &x[..x.len() - d]);
        assert!(y[..d].iter().all(|v| *v == 0.0));
    }
}
