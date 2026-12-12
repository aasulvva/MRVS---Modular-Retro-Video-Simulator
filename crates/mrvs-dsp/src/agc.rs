//! Automatic gain control: a levelling amplifier that rides a signal's peak level towards a
//! target, as a recorder's automatic level control (ALC) does.
//!
//! A peak [`LevelDetector`] with attack and release reads the side-chain, and the gain is
//! `target / level`, held between a floor and a ceiling. The detector reads only past samples,
//! so the gain lags the signal: a sudden rise overshoots for about the attack time (pumping), a
//! fall leaves the gain low for about the release time, and in silence the gain rides up to its
//! ceiling and lifts the noise floor (breathing). One gain vector can drive several channels:
//! build the side-chain from all of them (the largest magnitude) to keep a stereo image.

use crate::detector::{DetectorKind, DetectorState, LevelDetector};

/// A levelling amplifier (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Agc {
    detector: LevelDetector,
    target: f64,
    min_gain: f64,
    max_gain: f64,
}

/// The lowest level the gain is computed from, so silence gives the ceiling, not a division by
/// zero.
const LEVEL_FLOOR: f64 = 1e-12;

impl Agc {
    /// A levelling amp at `fs` with time constants `attack_s` and `release_s`, holding the
    /// peak level at `target_peak`, with a gain between `gain_range_db.0` and
    /// `gain_range_db.1` dB.
    pub fn new(
        fs: f64,
        attack_s: f64,
        release_s: f64,
        target_peak: f64,
        gain_range_db: (f64, f64),
    ) -> Self {
        let from_db = |db: f64| libm::pow(10.0, db / 20.0);
        Agc {
            detector: LevelDetector::new(fs, DetectorKind::Peak, attack_s, release_s),
            target: target_peak,
            min_gain: from_db(gain_range_db.0),
            max_gain: from_db(gain_range_db.1),
        }
    }

    pub fn target(&self) -> f64 {
        self.target
    }

    /// The gain range, as factors.
    pub fn gain_range(&self) -> (f64, f64) {
        (self.min_gain, self.max_gain)
    }

    /// A detector state at which the gain is unity (settled on the target).
    pub fn unity_state(&self) -> DetectorState {
        self.detector.settled(self.target)
    }

    /// The gain for a peak level `level`.
    pub fn gain_for(&self, level: f64) -> f64 {
        (self.target / level.max(LEVEL_FLOOR)).clamp(self.min_gain, self.max_gain)
    }

    /// Writes the gain for each sample of `sidechain` into `out` (from the level before it).
    pub fn gains(&self, state: &mut DetectorState, sidechain: &[f32], out: &mut [f32]) {
        assert_eq!(
            sidechain.len(),
            out.len(),
            "side-chain and output lengths differ"
        );
        for (x, g) in sidechain.iter().zip(out.iter_mut()) {
            *g = self.gain_for(self.detector.tick(state, f64::from(*x))) as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    const FS: f64 = 48_000.0;

    fn sine(amp: f64, secs: f64) -> Vec<f32> {
        (0..(secs * FS) as usize)
            .map(|n| (amp * libm::sin(TAU * 1000.0 * n as f64 / FS)) as f32)
            .collect()
    }

    fn agc() -> Agc {
        Agc::new(FS, 0.01, 1.0, 0.5, (-30.0, 26.0))
    }

    #[test]
    fn a_steady_sine_reaches_the_target() {
        for amp in [0.05, 0.2, 1.0, 5.0] {
            let x = sine(amp, 2.0);
            let (mut st, mut g) = (DetectorState::default(), vec![0.0; x.len()]);
            let a = agc();
            a.gains(&mut st, &x, &mut g);
            let peak = x[x.len() - 480..]
                .iter()
                .zip(&g[g.len() - 480..])
                .map(|(x, g)| (x * g).abs())
                .fold(0.0f32, f32::max);
            let err_db = 20.0 * libm::log10(f64::from(peak) / 0.5);
            assert!(err_db.abs() < 0.5, "{amp}: {err_db} dB");
        }
    }

    #[test]
    fn the_unity_state_starts_at_unity_gain() {
        let a = agc();
        let mut st = a.unity_state();
        let mut g = vec![0.0; 4800];
        a.gains(&mut st, &vec![0.0; 4800], &mut g);
        assert!((g[0] - 1.0).abs() < 1e-6, "{}", g[0]);
        // Then silence breathes it up over the release time, not at once.
        assert!(
            g[4799] > 1.0 && f64::from(g[4799]) < a.gain_range().1 / 2.0,
            "{}",
            g[4799]
        );
    }

    #[test]
    fn the_gain_stays_in_range() {
        let a = agc();
        let (lo, hi) = a.gain_range();
        let mut x = sine(100.0, 0.5);
        x.extend(vec![0.0; 48_000]);
        let (mut st, mut g) = (DetectorState::default(), vec![0.0; x.len()]);
        a.gains(&mut st, &x, &mut g);
        assert!(
            g.iter()
                .all(|&g| f64::from(g) >= lo * 0.999 && f64::from(g) <= hi * 1.001)
        );
        // Silence from a fresh detector gives the ceiling.
        assert!((f64::from(g[0]) - hi).abs() < 1e-3 * hi);
        // A level far over the target pulls it to the floor.
        assert!((f64::from(g[20_000]) - lo).abs() < 1e-3);
    }
}
