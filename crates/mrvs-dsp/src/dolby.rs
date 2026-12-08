//! Dolby B and C: sliding-band noise reduction, as [`SlidingBand`] stages of a [`Compander`].
//!
//! A sliding-band stage adds a sidechain to the direct signal, y = x + k·s, k setting the most
//! boost (1 + k). The sidechain s is the input through a first-order high-pass whose corner
//! slides up once the sidechain's own level passes a threshold, so s stays near the threshold
//! (at rest the stage is a shelf rising from corner/(1 + k) to the corner): quiet highs get the full boost, loud ones little, and the band
//! only moves for what passes its filter (a loud bass note leaves the boost of quiet highs
//! alone, unlike a wideband compander). A limiter on the sidechain catches what the detector
//! hasn't caught up with yet (Dolby's overshoot suppression).
//!
//! The decoder subtracts the same sidechain in a feedback loop fed from its own output, the
//! reconstructed input. The corner at each sample comes from past samples, and the stage is
//! affine in the current sample on each side of the limiter (and increasing), so the decoder
//! solves it exactly, as with the gain stages: encode → decode inverts to rounding.
//! [`Mistracking`](crate::compander::Mistracking) shows the systems' failure: a level error
//! moves the decoder's band, so the highs decode with more error than the lows.
//!
//! The constants approximate the published curves (the boosts, the corners and the thresholds
//! re Dolby level), not the circuits.

use crate::compander::Compander;
use crate::detector::{DetectorKind, DetectorState, LevelDetector};
use crate::iir::{Biquad, Cascade, CascadeState};
use crate::math::from_db;

/// Dolby level (200 nWb/m on cassette) as an amplitude: 6 dB under full scale.
pub const DOLBY_LEVEL: f64 = 0.5;

/// How steeply the corner rises with the sidechain's level over the threshold: the corner
/// frequency goes as the level ratio to this power.
const SLIDE: f64 = 4.0;

/// The sidechain limiter, re the threshold.
const LIMIT: f64 = 4.0;

/// The highest corner, a fraction of the sample rate.
const MAX_CORNER: f64 = 0.45;

/// A sliding-band stage (see the module docs).
#[derive(Debug, Clone, PartialEq)]
pub struct SlidingBand {
    /// A fixed network in the direct path (Dolby C's anti-saturation), or none.
    main: Cascade,
    detector: LevelDetector,
    /// The sidechain's gain.
    k: f64,
    /// tan(π·corner/fs) at rest and at the highest corner.
    t0: f64,
    t_max: f64,
    threshold: f64,
    limit: f64,
}

/// The state of a [`SlidingBand`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SlidingBandState {
    main: CascadeState,
    detector: DetectorState,
    /// The sliding filter's last input and output.
    u1: f64,
    s1: f64,
}

impl SlidingBand {
    /// A stage boosting quiet highs by up to `boost_db`, its sliding corner at `corner_hz` at
    /// rest, sliding once the sidechain passes `threshold` (an amplitude).
    pub fn new(
        fs: f64,
        corner_hz: f64,
        boost_db: f64,
        threshold: f64,
        detector: LevelDetector,
    ) -> Self {
        assert!(
            corner_hz > 0.0 && corner_hz < MAX_CORNER * fs,
            "corner must be within (0, {MAX_CORNER}·fs)"
        );
        assert!(
            boost_db > 0.0 && threshold > 0.0,
            "boost and threshold must be positive"
        );
        let t = |f: f64| libm::tan(std::f64::consts::PI * f / fs);
        SlidingBand {
            main: Cascade::new(Vec::new()),
            detector,
            k: from_db(boost_db) - 1.0,
            t0: t(corner_hz),
            t_max: t(MAX_CORNER * fs),
            threshold,
            limit: LIMIT * threshold,
        }
    }

    /// The same stage with a fixed network in its direct path.
    pub fn with_main(mut self, main: Cascade) -> Self {
        self.main = main;
        self
    }

    pub(crate) fn state(&self) -> SlidingBandState {
        SlidingBandState {
            main: self.main.state(),
            detector: DetectorState::default(),
            u1: 0.0,
            s1: 0.0,
        }
    }

    /// The sliding filter's coefficients (g, a) for this sample: s = g·(u − u₁) + a·s₁.
    fn coefficients(&self, st: &SlidingBandState) -> (f64, f64) {
        let r = self.detector.level(&st.detector) / self.threshold;
        let t = if r > 1.0 {
            (self.t0 * libm::pow(r, SLIDE)).min(self.t_max)
        } else {
            self.t0
        };
        (1.0 / (1.0 + t), (1.0 - t) / (1.0 + t))
    }

    /// Runs the sidechain on the stage's input `x`, returning the sidechain's output.
    fn advance(&self, st: &mut SlidingBandState, g: f64, a: f64, x: f64) -> f64 {
        let s = g * (x - st.u1) + a * st.s1;
        st.u1 = x;
        st.s1 = s;
        self.detector.tick(&mut st.detector, s);
        s
    }

    pub(crate) fn encode(&self, st: &mut SlidingBandState, x: f64) -> f64 {
        let (g, a) = self.coefficients(st);
        let m = self.main.tick(&mut st.main, x);
        let s = self.advance(st, g, a, x);
        m + self.k * s.clamp(-self.limit, self.limit)
    }

    pub(crate) fn decode(&self, st: &mut SlidingBandState, y: f64) -> f64 {
        let (g, a) = self.coefficients(st);
        // y = cm·x + dm + k·clamp(cs·x + ds): solve on the limiter's linear part, or else on
        // the side the linear answer overshot to (y rises with x, so the answer is unique).
        let (cm, dm) = self.main.next_affine(&st.main);
        let (cs, ds) = (g, a * st.s1 - g * st.u1);
        let mut x = (y - dm - self.k * ds) / (cm + self.k * cs);
        let s = cs * x + ds;
        if s.abs() > self.limit {
            x = (y - dm - self.k * self.limit.copysign(s)) / cm;
        }
        self.main.tick(&mut st.main, x);
        self.advance(st, g, a, x);
        x
    }
}

/// Dolby B's sidechain detector.
fn detector(fs: f64) -> LevelDetector {
    LevelDetector::new(fs, DetectorKind::Rms, 0.002, 0.06)
}

impl Compander {
    /// Dolby B (cassette): one sliding band, up to 10 dB of boost from about 2 kHz up at low
    /// levels, falling to nearly none at Dolby level ([`DOLBY_LEVEL`]).
    pub fn dolby_b(fs: f64) -> Self {
        let stage = SlidingBand::new(fs, 2800.0, 10.0, DOLBY_LEVEL * from_db(-30.0), detector(fs));
        Compander::new(fs, None, vec![stage.into()])
    }

    /// Dolby C (cassette): two staggered sliding bands of 10 dB each, the low-level stage's
    /// threshold 20 dB under the high-level stage's, reaching lower in frequency than Dolby B
    /// (up to 20 dB of boost); spectral skewing (an HF cut before encoding, restored after
    /// decoding) and an anti-saturation shelf in the high-level stage's direct path that
    /// lowers loud highs.
    pub fn dolby_c(fs: f64) -> Self {
        let q = std::f64::consts::FRAC_1_SQRT_2;
        let high = SlidingBand::new(fs, 1000.0, 10.0, DOLBY_LEVEL * from_db(-25.0), detector(fs))
            .with_main(Cascade::new(vec![Biquad::high_shelf(
                fs, 12_000.0, q, -6.0,
            )]));
        let low = SlidingBand::new(fs, 1000.0, 10.0, DOLBY_LEVEL * from_db(-45.0), detector(fs));
        let skew = (1.0 / (2.0 * std::f64::consts::PI * 20_000.0), -8.0);
        Compander::new(fs, Some(skew), vec![high.into(), low.into()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compander::Mistracking;
    use crate::math::db;
    use crate::response::measure;

    const FS: f64 = 48_000.0;

    /// The encoder's gain at `f` and `level_db` re Dolby level, dB.
    fn boost_db(c: &Compander, f: f64, level_db: f64) -> f64 {
        let a = DOLBY_LEVEL * from_db(level_db);
        let g = measure(FS, f, 24_000, |x, y| {
            let x: Vec<f32> = x.iter().map(|v| (f64::from(*v) * a) as f32).collect();
            c.encode(&mut c.state(), &x, y);
        });
        db(g.norm() / a)
    }

    #[test]
    fn dolby_b_boosts_quiet_highs_only() {
        let c = Compander::dolby_b(FS);
        let quiet = boost_db(&c, 10_000.0, -40.0);
        assert!((quiet - 10.0).abs() < 0.5, "{quiet}");
        assert!(boost_db(&c, 100.0, -40.0).abs() < 0.2);
        let mid = boost_db(&c, 10_000.0, -20.0);
        assert!(mid > 3.0 && mid < 8.0, "{mid}");
        let loud = boost_db(&c, 10_000.0, 0.0);
        assert!(loud.abs() < 1.5, "{loud}");
    }

    #[test]
    fn dolby_c_boosts_twice_as_much_and_cuts_loud_highs() {
        let c = Compander::dolby_c(FS);
        let quiet = boost_db(&c, 3000.0, -60.0);
        assert!(quiet > 17.0 && quiet < 21.0, "{quiet}");
        // Anti-saturation and skewing take loud highs down.
        assert!(boost_db(&c, 15_000.0, 0.0) < -4.0);
        assert!(boost_db(&c, 1000.0, 0.0).abs() < 0.5);
    }

    #[test]
    fn loud_bass_leaves_the_band_alone() {
        let c = Compander::dolby_b(FS);
        let a = DOLBY_LEVEL * from_db(-40.0);
        let bass =
            |n: usize| DOLBY_LEVEL * libm::sin(2.0 * std::f64::consts::PI * 50.0 * n as f64 / FS);
        let g = measure(FS, 10_000.0, 24_000, |x, y| {
            let x: Vec<f32> = x
                .iter()
                .enumerate()
                .map(|(n, v)| (f64::from(*v) * a + bass(n)) as f32)
                .collect();
            c.encode(&mut c.state(), &x, y);
        });
        let boost = db(g.norm() / a);
        assert!(boost > 8.0, "{boost}");
    }

    #[test]
    fn decoder_inverts_through_the_limiter() {
        // A loud burst out of silence: the detector lags, so the limiter catches the start.
        let mut x = vec![0.0f32; 9600];
        for (n, v) in x.iter_mut().enumerate().skip(4800) {
            *v = (DOLBY_LEVEL * libm::sin(2.0 * std::f64::consts::PI * 8000.0 * n as f64 / FS))
                as f32;
        }
        let stage = SlidingBand::new(FS, 2800.0, 10.0, DOLBY_LEVEL * from_db(-30.0), detector(FS));
        let mut st = stage.state();
        let limited = x
            .iter()
            .filter(|v| {
                stage.encode(&mut st, f64::from(**v));
                st.s1.abs() > stage.limit
            })
            .count();
        assert!(limited > 0);
        for c in [Compander::dolby_b(FS), Compander::dolby_c(FS)] {
            let mut e = vec![0.0; x.len()];
            c.encode(&mut c.state(), &x, &mut e);
            let mut y = vec![0.0; x.len()];
            c.decode(&mut c.state(), &e, &mut y);
            let err = x
                .iter()
                .zip(&y)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(err < 1e-5, "{err}");
        }
    }

    /// The error a mistracked decoder leaves at `f` and `level_db` re Dolby level, dB.
    fn mistracked_db(c: &Compander, m: Mistracking, f: f64, level_db: f64) -> f64 {
        let a = DOLBY_LEVEL * from_db(level_db);
        let decoder = c.clone().with_mistracking(FS, m);
        let g = measure(FS, f, 24_000, |x, y| {
            let x: Vec<f32> = x.iter().map(|v| (f64::from(*v) * a) as f32).collect();
            let mut e = vec![0.0; x.len()];
            c.encode(&mut c.state(), &x, &mut e);
            decoder.decode(&mut decoder.state(), &e, y);
        });
        db(g.norm() / a)
    }

    #[test]
    fn mistracking_errs_most_in_the_band() {
        let m = Mistracking {
            level_db: 2.0,
            hf_db: 0.0,
        };
        let c = Compander::dolby_b(FS);
        // Below the band, and above the threshold or below it, the error is the mistracking.
        assert!((mistracked_db(&c, m, 100.0, -20.0) - 2.0).abs() < 0.05);
        assert!((mistracked_db(&c, m, 10_000.0, -40.0) - 2.0).abs() < 0.05);
        // Where the band slides, the decoder cuts less than the encoder boosted.
        let e = mistracked_db(&c, m, 10_000.0, -20.0);
        assert!(e > 3.5, "{e}");
    }
}
