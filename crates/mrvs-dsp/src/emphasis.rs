//! Pre- and de-emphasis: linear (a first-order RC shelf) and level-dependent (non-linear).
//!
//! The linear pre-emphasis is H(s) = (1 + sτ) / (1 + sτ/G): flat at low frequencies, rising
//! from 1/(2πτ) and levelling off at a high-frequency gain G. De-emphasis is its inverse. Both
//! use the bilinear transform with the same pre-warping, so pre followed by de is flat to rounding.
//!
//! Non-linear emphasis (VHS, S-VHS) reduces the boost for large high-frequency excursions so
//! sharp edges don't over-deviate the FM carrier. Here it is a shelf whose zero time constant
//! moves between τ/G (no boost) and τ (full boost) with a gain `g` in [0, 1] from an
//! [`EmphasisCurve`] driven by the envelope of the high-frequency component. The format modules
//! supply the real curves.

use std::f64::consts::PI;

use realfft::num_complex::Complex;

use crate::iir::{Cascade, CascadeState, analog};
use crate::response::FrequencyResponse;

/// A linear pre- or de-emphasis network.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearEmphasis {
    analog: analog::Section,
    cascade: Cascade,
}

impl LinearEmphasis {
    /// Pre-emphasis with time constant `tau_s` and high-frequency gain `hf_gain_db` (> 0).
    pub fn pre(fs: f64, tau_s: f64, hf_gain_db: f64) -> Self {
        let g = libm::pow(10.0, hf_gain_db / 20.0);
        Self::build(fs, tau_s, g, [1.0, tau_s, 0.0], [1.0, tau_s / g, 0.0])
    }

    /// The matching de-emphasis.
    pub fn de(fs: f64, tau_s: f64, hf_gain_db: f64) -> Self {
        let g = libm::pow(10.0, hf_gain_db / 20.0);
        Self::build(fs, tau_s, g, [1.0, tau_s / g, 0.0], [1.0, tau_s, 0.0])
    }

    fn build(fs: f64, tau: f64, g: f64, b: [f64; 3], a: [f64; 3]) -> Self {
        let analog = analog::Section { b, a };
        // Pre-warp at the geometric mean of the corners, where the slope is steepest.
        let prewarp = libm::sqrt(g) / (2.0 * PI * tau);
        LinearEmphasis {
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

impl FrequencyResponse for LinearEmphasis {
    fn response(&self, f_hz: f64, fs: f64) -> Complex<f64> {
        self.cascade.response(f_hz, fs)
    }
}

/// Maps the envelope of the high-frequency component to an emphasis amount in [0, 1]
/// (1 = full linear emphasis, 0 = none).
pub trait EmphasisCurve: Send + Sync {
    fn gain(&self, envelope: f32) -> f32;
}

/// A piecewise-linear [`EmphasisCurve`] through `(envelope, gain)` points, held flat outside
/// them.
#[derive(Debug, Clone, PartialEq)]
pub struct GainCurve {
    points: Vec<(f32, f32)>,
}

impl GainCurve {
    pub fn new(mut points: Vec<(f32, f32)>) -> Self {
        assert!(!points.is_empty(), "a gain curve needs at least one point");
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        GainCurve { points }
    }

    /// Full emphasis up to `threshold`, falling linearly to `min_gain` at 4 × `threshold`.
    pub fn compressor(threshold: f32, min_gain: f32) -> Self {
        Self::new(vec![(threshold, 1.0), (4.0 * threshold, min_gain)])
    }

    /// Always full emphasis (the non-linear network then equals the linear one).
    pub fn linear() -> Self {
        Self::new(vec![(0.0, 1.0)])
    }
}

impl EmphasisCurve for GainCurve {
    fn gain(&self, e: f32) -> f32 {
        let p = &self.points;
        if e <= p[0].0 {
            return p[0].1;
        }
        for w in p.windows(2) {
            let ((x0, y0), (x1, y1)) = (w[0], w[1]);
            if e <= x1 {
                return y0 + (y1 - y0) * (e - x0) / (x1 - x0);
            }
        }
        p[p.len() - 1].1
    }
}

/// Level-dependent emphasis (see the module docs).
#[derive(Debug, Clone)]
pub struct NonLinearEmphasis<C: EmphasisCurve = GainCurve> {
    curve: C,
    tau: f64,
    g: f64,
    k: f64,
    release: f64,
}

impl<C: EmphasisCurve> NonLinearEmphasis<C> {
    /// `tau_s` and `hf_gain_db` define the full (linear) emphasis; the envelope follower attacks
    /// instantly and releases with time constant `release_s`.
    pub fn new(fs: f64, tau_s: f64, hf_gain_db: f64, curve: C, release_s: f64) -> Self {
        let g = libm::pow(10.0, hf_gain_db / 20.0);
        // The same pre-warping as [`LinearEmphasis`].
        let w = 2.0 * PI * libm::sqrt(g) / (2.0 * PI * tau_s);
        NonLinearEmphasis {
            curve,
            tau: tau_s,
            g,
            k: w / libm::tan(w / (2.0 * fs)),
            release: libm::exp(-1.0 / (release_s * fs)),
        }
    }

    /// The first-order section (b0, b1, a1), normalised, for zero and pole time constants.
    fn section(&self, tz: f64, tp: f64) -> (f64, f64, f64) {
        let a0 = 1.0 + self.k * tp;
        (
            (1.0 + self.k * tz) / a0,
            (1.0 - self.k * tz) / a0,
            (1.0 - self.k * tp) / a0,
        )
    }

    fn zero_tau(&self, amount: f32) -> f64 {
        self.tau * (1.0 / self.g + f64::from(amount) * (1.0 - 1.0 / self.g))
    }

    /// Non-linear pre-emphasis. The envelope is of what the full linear emphasis would add to
    /// the input.
    pub fn pre(&self, input: &[f32], output: &mut [f32]) {
        assert_eq!(input.len(), output.len(), "input and output lengths differ");
        let mut env = Envelope::new(self, input.first().copied());
        let mut y1 = env.x1;
        for (x, o) in input.iter().zip(output.iter_mut()) {
            let x = f64::from(*x);
            let peak = env.peak_with(self, x);
            let y = self.step(&env, peak, x, y1);
            *o = y as f32;
            y1 = y;
            env.push(self, x);
        }
    }

    /// The emphasised sample for input `x`, with the envelope at `peak`.
    fn step(&self, env: &Envelope, peak: f64, x: f64, y1: f64) -> f64 {
        let (b0, b1, a1) = self.section(self.zero_tau(env.amount(self, peak)), env.tp);
        b0 * x + b1 * env.x1 - a1 * y1
    }

    /// Non-linear de-emphasis: the complementary network. Its envelope comes from its own
    /// output, the reconstructed signal, the same way the pre-emphasis took it from its input,
    /// so it inverts [`NonLinearEmphasis::pre`] (to well under 10⁻⁵ of the signal) whatever the
    /// curve. Each sample solves the pre-emphasis for its input, starting from the envelope of
    /// the samples before, by bisection between the no-boost and full-boost answers.
    pub fn de(&self, input: &[f32], output: &mut [f32]) {
        assert_eq!(input.len(), output.len(), "input and output lengths differ");
        let mut env = Envelope::new(self, input.first().copied());
        let mut y1 = env.x1;
        for (y, o) in input.iter().zip(output.iter_mut()) {
            let y = f64::from(*y);
            // Invert y = b0·x + b1·x1 − a1·y1 for x at either end of the boost; the answer lies
            // between them, as the boost is monotonic in the envelope.
            let solve = |amount: f32| {
                let (b0, b1, a1) = self.section(self.zero_tau(amount), env.tp);
                (y - b1 * env.x1 + a1 * y1) / b0
            };
            let (mut lo, mut hi) = (solve(0.0), solve(1.0));
            let residual = |x: f64| self.step(&env, env.peak_with(self, x), x, y1) - y;
            let mut x = solve(env.amount(self, env.peak));
            if residual(x).abs() > 1e-12 {
                if residual(lo) > residual(hi) {
                    std::mem::swap(&mut lo, &mut hi);
                }
                for _ in 0..40 {
                    x = 0.5 * (lo + hi);
                    if residual(x) < 0.0 {
                        lo = x;
                    } else {
                        hi = x;
                    }
                }
            }
            *o = x as f32;
            y1 = y;
            env.push(self, x);
        }
    }
}

/// The envelope follower shared by both directions: the full linear emphasis run on the
/// (original or reconstructed) signal, and the peak of what it adds.
struct Envelope {
    linear: (f64, f64, f64),
    tp: f64,
    /// The signal's last sample and the linear emphasis's last output.
    x1: f64,
    l1: f64,
    peak: f64,
}

impl Envelope {
    /// In the steady state of a signal starting at `first`.
    fn new<C: EmphasisCurve>(nl: &NonLinearEmphasis<C>, first: Option<f32>) -> Envelope {
        let tp = nl.tau / nl.g;
        let x0 = first.map_or(0.0, f64::from);
        Envelope {
            linear: nl.section(nl.tau, tp),
            tp,
            x1: x0,
            l1: x0,
            peak: 0.0,
        }
    }

    fn amount<C: EmphasisCurve>(&self, nl: &NonLinearEmphasis<C>, peak: f64) -> f32 {
        nl.curve.gain(peak as f32).clamp(0.0, 1.0)
    }

    /// What the linear emphasis would put out for the next sample `x`.
    fn linear(&self, x: f64) -> f64 {
        let (b0, b1, a1) = self.linear;
        b0 * x + b1 * self.x1 - a1 * self.l1
    }

    /// The envelope once the next sample is `x` (instant attack).
    fn peak_with<C: EmphasisCurve>(&self, nl: &NonLinearEmphasis<C>, x: f64) -> f64 {
        (self.linear(x) - x).abs().max(self.peak * nl.release)
    }

    /// Takes the next sample of the signal.
    fn push<C: EmphasisCurve>(&mut self, nl: &NonLinearEmphasis<C>, x: f64) {
        let l = self.linear(x);
        self.peak = self.peak_with(nl, x);
        (self.x1, self.l1) = (x, l);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::db;
    use crate::response::{measure, snr_db};

    const FS: f64 = 54.0e6;
    const TAU: f64 = 1.3e-6;

    #[test]
    fn matches_the_analog_network() {
        let pre = LinearEmphasis::pre(FS, TAU, 14.0);
        let mut f = 10.0e3;
        while f <= FS / 10.0 {
            let want = db(pre.analog_response(f).norm());
            let designed = pre.magnitude_db(f, FS);
            let measured = db(measure(FS, f, 200_000, |i, o| pre.apply(i, o)).norm());
            assert!((designed - want).abs() < 0.1, "{f}: {designed} vs {want}");
            assert!((measured - designed).abs() < 0.01, "{f}");
            f *= 1.5;
        }
    }

    #[test]
    fn pre_then_de_is_flat() {
        let (pre, de) = (
            LinearEmphasis::pre(FS, TAU, 14.0),
            LinearEmphasis::de(FS, TAU, 14.0),
        );
        for f in [1.0e3, 1.0e5, 1.0e6, 5.0e6, 20.0e6] {
            let r = pre.response(f, FS) * de.response(f, FS);
            assert!(db(r.norm()).abs() < 0.01, "{f}");
        }
    }

    fn edges() -> Vec<f32> {
        // Slow steps of different sizes, plus a small ripple.
        (0..20_000)
            .map(|n| {
                let step = if (n / 2500) % 2 == 0 { 0.0 } else { 0.8 };
                let small = 0.02 * libm::sin(n as f64 * 0.05) as f32;
                step + small
            })
            .collect()
    }

    #[test]
    fn constant_curve_inverts_exactly() {
        let nl = NonLinearEmphasis::new(FS, TAU, 14.0, GainCurve::linear(), 1e-6);
        let x = edges();
        let (mut y, mut z) = (vec![0.0; x.len()], vec![0.0; x.len()]);
        nl.pre(&x, &mut y);
        nl.de(&y, &mut z);
        assert!(snr_db(&x, &z, 10..x.len()) > 100.0);
        // With full emphasis it matches the linear network.
        let mut lin = vec![0.0; x.len()];
        LinearEmphasis::pre(FS, TAU, 14.0).apply(&x, &mut lin);
        assert!(snr_db(&lin, &y, 10..x.len()) > 80.0);
    }

    #[test]
    fn large_edges_get_less_boost() {
        let curve = GainCurve::compressor(0.05, 0.2);
        let nl = NonLinearEmphasis::new(FS, TAU, 14.0, curve, 2e-6);
        let x = edges();
        let mut y = vec![0.0; x.len()];
        nl.pre(&x, &mut y);
        let mut lin = vec![0.0; x.len()];
        LinearEmphasis::pre(FS, TAU, 14.0).apply(&x, &mut lin);
        // Overshoot at the big step is much smaller than with linear emphasis.
        let over = |v: &[f32]| v[2500..2600].iter().fold(0.0f32, |m, s| m.max(*s)) - 0.8;
        assert!(
            over(&y) < 0.5 * over(&lin),
            "{} vs {}",
            over(&y),
            over(&lin)
        );
        // Playback recovers the signal exactly.
        let mut z = vec![0.0; x.len()];
        nl.de(&y, &mut z);
        assert!(
            snr_db(&x, &z, 10..x.len()) > 100.0,
            "{}",
            snr_db(&x, &z, 10..x.len())
        );
    }
}
