//! Level detectors with attack and release, as companders, limiters and noise reductions use:
//! peak, r.m.s. and syllabic.
//!
//! Each is a one-pole smoother on the rectified (peak) or squared (r.m.s.) signal that moves
//! with the attack time constant while the level rises and the release one while it falls. The
//! syllabic detector is an r.m.s. one with a programme-dependent release: a second, slower
//! smoother follows the first, and the reading is the larger of the two, so a short burst
//! decays quickly but a sustained level holds (the dual time constant of dbx and Dolby
//! detectors). Readings are amplitudes: a steady sine of peak `a` reads `a` on the peak
//! detector and `a/√2` on the others (a little more with an attack much faster than the
//! release, which rides the squared sine's ripple).
//!
//! [`LevelDetector::tick`] reads the level *before* the new sample, so a gain computed from it
//! depends only on past samples, and a decoder that runs the same detector on its own output
//! can solve for its input exactly.

/// What a [`LevelDetector`] measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectorKind {
    Peak,
    Rms,
    Syllabic,
}

/// How much slower the syllabic detector's second smoother is than its first.
const SYLLABIC_SLOW: f64 = 10.0;

/// A level detector (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LevelDetector {
    kind: DetectorKind,
    attack: f64,
    release: f64,
    slow_attack: f64,
    slow_release: f64,
}

/// The state of a [`LevelDetector`]: its smoothed level (squared for r.m.s.) and the syllabic
/// detector's slow one.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DetectorState {
    fast: f64,
    slow: f64,
}

/// The one-pole coefficient for time constant `tau_s` at `fs` (1: instant).
fn coefficient(fs: f64, tau_s: f64) -> f64 {
    if tau_s <= 0.0 {
        1.0
    } else {
        1.0 - libm::exp(-1.0 / (tau_s * fs))
    }
}

impl LevelDetector {
    /// A detector with time constants `attack_s` and `release_s` (0: instant).
    pub fn new(fs: f64, kind: DetectorKind, attack_s: f64, release_s: f64) -> Self {
        LevelDetector {
            kind,
            attack: coefficient(fs, attack_s),
            release: coefficient(fs, release_s),
            slow_attack: coefficient(fs, attack_s * SYLLABIC_SLOW),
            slow_release: coefficient(fs, release_s * SYLLABIC_SLOW),
        }
    }

    pub fn kind(&self) -> DetectorKind {
        self.kind
    }

    /// The state settled on a steady level `level` (as [`Self::level`] reads it).
    pub fn settled(&self, level: f64) -> DetectorState {
        let v = match self.kind {
            DetectorKind::Peak => level,
            DetectorKind::Rms | DetectorKind::Syllabic => level * level,
        };
        DetectorState { fast: v, slow: v }
    }

    /// The level as the state reads it.
    pub fn level(&self, state: &DetectorState) -> f64 {
        match self.kind {
            DetectorKind::Peak => state.fast,
            DetectorKind::Rms => libm::sqrt(state.fast),
            DetectorKind::Syllabic => libm::sqrt(state.fast.max(state.slow)),
        }
    }

    /// Returns the level before `x`, then takes `x` in.
    pub fn tick(&self, state: &mut DetectorState, x: f64) -> f64 {
        let level = self.level(state);
        let v = match self.kind {
            DetectorKind::Peak => x.abs(),
            DetectorKind::Rms | DetectorKind::Syllabic => x * x,
        };
        let step = |y: &mut f64, attack: f64, release: f64, v: f64| {
            *y += if v > *y { attack } else { release } * (v - *y);
        };
        step(&mut state.fast, self.attack, self.release, v);
        if self.kind == DetectorKind::Syllabic {
            step(
                &mut state.slow,
                self.slow_attack,
                self.slow_release,
                state.fast,
            );
        }
        level
    }

    /// Writes the level before each sample of `input` into `output`.
    pub fn process(&self, state: &mut DetectorState, input: &[f32], output: &mut [f32]) {
        assert_eq!(input.len(), output.len(), "input and output lengths differ");
        for (x, o) in input.iter().zip(output.iter_mut()) {
            *o = self.tick(state, f64::from(*x)) as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{SQRT_2, TAU};

    const FS: f64 = 48_000.0;

    fn sine(amp: f64, secs: f64) -> Vec<f32> {
        (0..(secs * FS) as usize)
            .map(|n| (amp * libm::sin(TAU * 1000.0 * n as f64 / FS)) as f32)
            .collect()
    }

    fn settle(d: &LevelDetector, x: &[f32]) -> (DetectorState, Vec<f32>) {
        let (mut st, mut out) = (DetectorState::default(), vec![0.0; x.len()]);
        d.process(&mut st, x, &mut out);
        (st, out)
    }

    #[test]
    fn steady_sines_read_their_level() {
        let x = sine(0.5, 1.0);
        // Peak: instant attack, slow release, holds the crest.
        let (st, _) = settle(&LevelDetector::new(FS, DetectorKind::Peak, 0.0, 0.5), &x);
        assert!((st.fast - 0.5).abs() < 1e-3, "{st:?}");
        // R.m.s.: long enough averaging to smooth the ripple.
        let d = LevelDetector::new(FS, DetectorKind::Rms, 0.02, 0.02);
        let (st, _) = settle(&d, &x);
        assert!((d.level(&st) - 0.5 / SQRT_2).abs() < 0.01, "{st:?}");
        let d = LevelDetector::new(FS, DetectorKind::Syllabic, 0.03, 0.03);
        let (st, _) = settle(&d, &x);
        assert!((d.level(&st) - 0.5 / SQRT_2).abs() < 0.01, "{st:?}");
    }

    #[test]
    fn attack_and_release_follow_their_time_constants() {
        let d = LevelDetector::new(FS, DetectorKind::Peak, 0.001, 0.1);
        let mut st = DetectorState::default();
        for _ in 0..48 {
            d.tick(&mut st, 1.0);
        }
        // One attack time constant: 1 − 1/e.
        assert!((d.level(&st) - (1.0 - (-1.0f64).exp())).abs() < 0.01);
        let mut st = d.settled(1.0);
        for _ in 0..4800 {
            d.tick(&mut st, 0.0);
        }
        assert!((d.level(&st) - (-1.0f64).exp()).abs() < 0.01);
    }

    #[test]
    fn syllabic_release_depends_on_the_programme() {
        let d = LevelDetector::new(FS, DetectorKind::Syllabic, 0.002, 0.02);
        let after = |burst_s: f64| {
            let mut st = DetectorState::default();
            for v in sine(1.0, burst_s) {
                d.tick(&mut st, f64::from(v));
            }
            let start = d.level(&st);
            for _ in 0..(0.05 * FS) as usize {
                d.tick(&mut st, 0.0);
            }
            d.level(&st) / start
        };
        // After a long tone the level holds up longer than after a short burst.
        let (short, long) = (after(0.01), after(1.0));
        assert!(long > 1.3 * short, "{short} {long}");
    }

    #[test]
    fn tick_reads_before_the_sample() {
        let d = LevelDetector::new(FS, DetectorKind::Peak, 0.0, 0.1);
        let mut st = DetectorState::default();
        assert_eq!(d.tick(&mut st, 1.0), 0.0);
        assert_eq!(d.tick(&mut st, 0.0), 1.0);
    }
}
