//! IIR filters: RBJ cookbook biquads, cascades, and the bilinear transform of analog (s-domain)
//! prototypes, used to model real RC networks such as emphasis.
//!
//! Coefficients and state are `f64` (transposed direct form II): sections with corner
//! frequencies far below the sample rate, such as emphasis at ~100 kHz sampled at 54 MHz, are
//! badly conditioned in `f32`. Samples in and out are `f32`.

use std::f64::consts::PI;

use realfft::num_complex::Complex;

use crate::response::{FrequencyResponse, unit};

/// One second-order section, normalised so that a0 = 1:
/// H(z) = (b0 + b1 z⁻¹ + b2 z⁻²) / (1 + a1 z⁻¹ + a2 z⁻²).
/// A first-order section has b2 = a2 = 0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Biquad {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

/// The state of one [`Biquad`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BiquadState {
    s1: f64,
    s2: f64,
}

struct Rbj {
    cos: f64,
    alpha: f64,
}

fn rbj(fs: f64, f0: f64, q: f64) -> Rbj {
    let w0 = 2.0 * PI * f0 / fs;
    Rbj {
        cos: libm::cos(w0),
        alpha: libm::sin(w0) / (2.0 * q),
    }
}

impl Biquad {
    /// Passes the input unchanged.
    pub const IDENTITY: Biquad = Biquad {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// From un-normalised coefficients.
    pub fn new(b: [f64; 3], a: [f64; 3]) -> Self {
        let a0 = a[0];
        Biquad {
            b0: b[0] / a0,
            b1: b[1] / a0,
            b2: b[2] / a0,
            a1: a[1] / a0,
            a2: a[2] / a0,
        }
    }

    pub fn lowpass(fs: f64, f0: f64, q: f64) -> Self {
        let Rbj { cos, alpha } = rbj(fs, f0, q);
        Self::new(
            [(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        )
    }

    pub fn highpass(fs: f64, f0: f64, q: f64) -> Self {
        let Rbj { cos, alpha } = rbj(fs, f0, q);
        Self::new(
            [(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        )
    }

    /// Band-pass with 0 dB gain at `f0`.
    pub fn bandpass(fs: f64, f0: f64, q: f64) -> Self {
        let Rbj { cos, alpha } = rbj(fs, f0, q);
        Self::new([alpha, 0.0, -alpha], [1.0 + alpha, -2.0 * cos, 1.0 - alpha])
    }

    pub fn notch(fs: f64, f0: f64, q: f64) -> Self {
        let Rbj { cos, alpha } = rbj(fs, f0, q);
        Self::new(
            [1.0, -2.0 * cos, 1.0],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        )
    }

    pub fn allpass(fs: f64, f0: f64, q: f64) -> Self {
        let Rbj { cos, alpha } = rbj(fs, f0, q);
        Self::new(
            [1.0 - alpha, -2.0 * cos, 1.0 + alpha],
            [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
        )
    }

    /// Peaking EQ: `gain_db` at `f0`.
    pub fn peaking(fs: f64, f0: f64, q: f64, gain_db: f64) -> Self {
        let Rbj { cos, alpha } = rbj(fs, f0, q);
        let a = libm::pow(10.0, gain_db / 40.0);
        Self::new(
            [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
            [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
        )
    }

    /// Low shelf: `gain_db` below `f0`.
    pub fn low_shelf(fs: f64, f0: f64, q: f64, gain_db: f64) -> Self {
        let Rbj { cos, alpha } = rbj(fs, f0, q);
        let a = libm::pow(10.0, gain_db / 40.0);
        let k = 2.0 * libm::sqrt(a) * alpha;
        Self::new(
            [
                a * ((a + 1.0) - (a - 1.0) * cos + k),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                a * ((a + 1.0) - (a - 1.0) * cos - k),
            ],
            [
                (a + 1.0) + (a - 1.0) * cos + k,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                (a + 1.0) + (a - 1.0) * cos - k,
            ],
        )
    }

    /// High shelf: `gain_db` above `f0`.
    pub fn high_shelf(fs: f64, f0: f64, q: f64, gain_db: f64) -> Self {
        let Rbj { cos, alpha } = rbj(fs, f0, q);
        let a = libm::pow(10.0, gain_db / 40.0);
        let k = 2.0 * libm::sqrt(a) * alpha;
        Self::new(
            [
                a * ((a + 1.0) + (a - 1.0) * cos + k),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                a * ((a + 1.0) + (a - 1.0) * cos - k),
            ],
            [
                (a + 1.0) - (a - 1.0) * cos + k,
                2.0 * ((a - 1.0) - (a + 1.0) * cos),
                (a + 1.0) - (a - 1.0) * cos - k,
            ],
        )
    }

    /// One sample.
    #[inline]
    pub fn tick(&self, state: &mut BiquadState, x: f64) -> f64 {
        let y = self.b0 * x + state.s1;
        state.s1 = self.b1 * x - self.a1 * y + state.s2;
        state.s2 = self.b2 * x - self.a2 * y;
        y
    }

    /// The gain at DC.
    pub fn dc_gain(&self) -> f64 {
        (self.b0 + self.b1 + self.b2) / (1.0 + self.a1 + self.a2)
    }

    /// The state this section settles to with a constant input `x`.
    pub fn steady_state(&self, x: f64) -> BiquadState {
        let y = self.dc_gain() * x;
        let s2 = self.b2 * x - self.a2 * y;
        BiquadState {
            s1: self.b1 * x - self.a1 * y + s2,
            s2,
        }
    }
}

impl FrequencyResponse for Biquad {
    fn response(&self, f_hz: f64, fs: f64) -> Complex<f64> {
        let (z1, z2) = (unit(f_hz, fs, 1.0), unit(f_hz, fs, 2.0));
        (z1 * self.b1 + z2 * self.b2 + self.b0) / (z1 * self.a1 + z2 * self.a2 + 1.0)
    }
}

/// Second-order sections in series.
#[derive(Debug, Clone, PartialEq)]
pub struct Cascade {
    pub sections: Vec<Biquad>,
}

/// The state of a [`Cascade`].
#[derive(Debug, Clone, PartialEq)]
pub struct CascadeState(Vec<BiquadState>);

impl Cascade {
    pub fn new(sections: Vec<Biquad>) -> Self {
        Cascade { sections }
    }

    /// From analog sections, by the bilinear transform (see [`analog::Section::bilinear`]).
    pub fn from_analog(sections: &[analog::Section], fs: f64, prewarp_hz: Option<f64>) -> Self {
        Cascade::new(
            sections
                .iter()
                .map(|s| s.bilinear(fs, prewarp_hz))
                .collect(),
        )
    }

    /// Zero state.
    pub fn state(&self) -> CascadeState {
        CascadeState(vec![BiquadState::default(); self.sections.len()])
    }

    /// The state settled to a constant input `x` (avoids a start-up transient).
    pub fn steady_state(&self, x: f32) -> CascadeState {
        let mut x = f64::from(x);
        CascadeState(
            self.sections
                .iter()
                .map(|s| {
                    let st = s.steady_state(x);
                    x *= s.dc_gain();
                    st
                })
                .collect(),
        )
    }

    /// One sample.
    #[inline]
    pub fn tick(&self, state: &mut CascadeState, mut x: f64) -> f64 {
        for (s, st) in self.sections.iter().zip(state.0.iter_mut()) {
            x = s.tick(st, x);
        }
        x
    }

    /// The next output as an affine function of the next input: `(gain, offset)` such that
    /// [`Cascade::tick`] with input `x` returns `gain·x + offset` (to rounding). Lets a feedback
    /// loop solve for the input that gives an output.
    pub fn next_affine(&self, state: &CascadeState) -> (f64, f64) {
        let (mut gain, mut offset) = (1.0, 0.0);
        for (s, st) in self.sections.iter().zip(state.0.iter()) {
            gain *= s.b0;
            offset = s.b0 * offset + st.s1;
        }
        (gain, offset)
    }

    /// Filters a block, continuing from `state`.
    pub fn process(&self, state: &mut CascadeState, input: &[f32], output: &mut [f32]) {
        assert_eq!(input.len(), output.len(), "input and output lengths differ");
        for (i, o) in input.iter().zip(output.iter_mut()) {
            *o = self.tick(state, f64::from(*i)) as f32;
        }
    }

    /// Filters a block from the steady state of its first sample.
    pub fn apply(&self, input: &[f32], output: &mut [f32]) {
        let Some(first) = input.first() else { return };
        let mut state = self.steady_state(*first);
        self.process(&mut state, input, output);
    }
}

impl FrequencyResponse for Cascade {
    fn response(&self, f_hz: f64, fs: f64) -> Complex<f64> {
        self.sections
            .iter()
            .map(|s| s.response(f_hz, fs))
            .fold(Complex::new(1.0, 0.0), |a, b| a * b)
    }
}

/// Analog (s-domain) prototypes: for the bilinear transform here, or sampled into a causal
/// FIR by [`crate::fir::Fir::from_analog`].
pub mod analog {
    use std::f64::consts::PI;

    use realfft::num_complex::Complex;

    use super::Biquad;

    /// `H(s) = (b[0] + b[1]·s + b[2]·s²) / (a[0] + a[1]·s + a[2]·s²)`, with s in rad/s.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Section {
        pub b: [f64; 3],
        pub a: [f64; 3],
    }

    impl Section {
        /// The response at `f_hz` (s = j2πf).
        pub fn response(&self, f_hz: f64) -> Complex<f64> {
            let s = Complex::new(0.0, 2.0 * PI * f_hz);
            let eval = |c: &[f64; 3]| s * s * c[2] + s * c[1] + c[0];
            eval(&self.b) / eval(&self.a)
        }

        /// The bilinear transform s = K(1 − z⁻¹)/(1 + z⁻¹). Without pre-warping K = 2·fs; with
        /// it, K is chosen so that the digital response matches the analog one exactly at
        /// `prewarp_hz`.
        pub fn bilinear(&self, fs: f64, prewarp_hz: Option<f64>) -> Biquad {
            let k = match prewarp_hz {
                Some(f) => {
                    let w = 2.0 * PI * f;
                    w / libm::tan(w / (2.0 * fs))
                }
                None => 2.0 * fs,
            };
            let map = |c: &[f64; 3]| {
                [
                    c[0] + c[1] * k + c[2] * k * k,
                    2.0 * c[0] - 2.0 * c[2] * k * k,
                    c[0] - c[1] * k + c[2] * k * k,
                ]
            };
            Biquad::new(map(&self.b), map(&self.a))
        }
    }

    /// The response of a cascade of sections at `f_hz`.
    pub fn response(sections: &[Section], f_hz: f64) -> Complex<f64> {
        sections
            .iter()
            .map(|s| s.response(f_hz))
            .fold(Complex::new(1.0, 0.0), |a, b| a * b)
    }

    /// The pole layout of an all-pole low-pass.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Shape {
        /// Maximally flat group delay: a step barely overshoots; a gentle roll-off.
        Bessel,
        /// Maximally flat magnitude: a sharper knee, and a step overshoots and rings.
        Butterworth,
    }

    /// Bessel poles for orders 1–6 (the reverse Bessel polynomial's roots, unit delay), upper
    /// half plane only.
    const BESSEL: [&[(f64, f64)]; 6] = [
        &[(-1.0, 0.0)],
        &[(-1.5, 0.866_025_4)],
        &[(-2.322_185_4, 0.0), (-1.838_907_3, 1.754_380_7)],
        &[(-2.896_210_3, 0.867_234_3), (-2.103_789_7, 2.657_418_0)],
        &[
            (-3.646_738_6, 0.0),
            (-3.351_956_6, 1.742_661_3),
            (-2.324_674_1, 3.571_022_4),
        ],
        &[
            (-4.248_359_4, 0.867_509_5),
            (-3.735_708_8, 2.626_272_3),
            (-2.515_932_8, 4.492_672_9),
        ],
    ];

    /// An all-pole low-pass of `order` (1–6) and `shape`, with unity gain at DC and
    /// `corner_db` (negative) at `corner_hz` (−6 dB is where a windowed-sinc low-pass puts its
    /// cutoff), as a ladder of LC sections would be built: causal, so a step's ringing only
    /// follows it.
    pub fn lowpass(order: usize, corner_hz: f64, corner_db: f64, shape: Shape) -> Vec<Section> {
        assert!((1..=6).contains(&order), "order 1–6, not {order}");
        let poles: Vec<(f64, f64)> = match shape {
            Shape::Bessel => BESSEL[order - 1].to_vec(),
            Shape::Butterworth => (0..order.div_ceil(2))
                .map(|k| {
                    let theta = PI * (2 * k + order + 1) as f64 / (2 * order) as f64;
                    let (re, im) = (libm::cos(theta), libm::sin(theta).abs());
                    (re, if im < 1e-12 { 0.0 } else { im })
                })
                .collect(),
        };
        let unit = |w: f64| sections(&poles, w);
        // |H| falls monotonically: find the unit-scale frequency where it is at the corner.
        let corner = libm::pow(10.0, corner_db / 20.0);
        let half = |x: f64| response(&unit(1.0), x / (2.0 * PI)).norm() - corner;
        let (mut lo, mut hi) = (1e-3f64, 1e3f64);
        for _ in 0..200 {
            let mid = (lo * hi).sqrt();
            if half(mid) > 0.0 { lo = mid } else { hi = mid }
        }
        unit(2.0 * PI * corner_hz / lo)
    }

    /// The sections of poles (upper half plane) scaled by `w` rad/s, each with unity DC gain.
    fn sections(poles: &[(f64, f64)], w: f64) -> Vec<Section> {
        poles
            .iter()
            .map(|&(re, im)| {
                let (re, im) = (re * w, im * w);
                if im == 0.0 {
                    Section {
                        b: [-re, 0.0, 0.0],
                        a: [-re, 1.0, 0.0],
                    }
                } else {
                    let m = re * re + im * im;
                    Section {
                        b: [m, 0.0, 0.0],
                        a: [m, -2.0 * re, 1.0],
                    }
                }
            })
            .collect()
    }

    /// A series-resonant LC trap at `f0_hz`: `(s² + ω0²) / (s² + (ω0/Q)·s + ω0²)`, −3 dB
    /// `f0/q` wide, unity gain away from `f0`.
    pub fn trap(f0_hz: f64, q: f64) -> Section {
        let w = 2.0 * PI * f0_hz;
        Section {
            b: [w * w, 0.0, 1.0],
            a: [w * w, w / q, 1.0],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::db;
    use crate::response::measure;

    const FS: f64 = 27.0e6;

    fn all() -> Vec<(&'static str, Biquad)> {
        vec![
            ("lowpass", Biquad::lowpass(FS, 3.0e6, 0.707)),
            ("highpass", Biquad::highpass(FS, 1.0e6, 1.2)),
            ("bandpass", Biquad::bandpass(FS, 3.58e6, 2.0)),
            ("notch", Biquad::notch(FS, 3.58e6, 1.5)),
            ("allpass", Biquad::allpass(FS, 2.0e6, 0.9)),
            ("peaking", Biquad::peaking(FS, 2.0e6, 1.0, 6.0)),
            ("low shelf", Biquad::low_shelf(FS, 0.5e6, 0.707, -4.0)),
            ("high shelf", Biquad::high_shelf(FS, 2.0e6, 0.707, 8.0)),
        ]
    }

    #[test]
    fn measured_matches_analytic() {
        for (name, bq) in all() {
            let c = Cascade::new(vec![bq]);
            for f in [0.2e6, 1.0e6, 2.0e6, 3.58e6, 5.0e6, 9.0e6] {
                let want = bq.response(f, FS).norm();
                if want < 1e-3 {
                    continue; // inside a notch
                }
                let got = measure(FS, f, 40_000, |i, o| c.apply(i, o)).norm();
                assert!((db(got) - db(want)).abs() < 0.01, "{name} at {f}");
            }
        }
    }

    #[test]
    fn designs_hit_their_targets() {
        let at = |b: &Biquad, f| b.magnitude_db(f, FS);
        assert!((at(&Biquad::lowpass(FS, 3.0e6, 2.0), 3.0e6) - db(2.0)).abs() < 1e-9);
        assert!((at(&Biquad::peaking(FS, 2.0e6, 1.0, 6.0), 2.0e6) - 6.0).abs() < 1e-9);
        assert!((at(&Biquad::low_shelf(FS, 0.5e6, 0.707, -4.0), 1.0) + 4.0).abs() < 1e-6);
        assert!((at(&Biquad::high_shelf(FS, 2.0e6, 0.707, 8.0), 13.4e6) - 8.0).abs() < 0.01);
        assert!(at(&Biquad::notch(FS, 3.58e6, 1.5), 3.58e6) < -100.0);
        for f in [1.0e5, 2.0e6, 1.0e7] {
            assert!(at(&Biquad::allpass(FS, 2.0e6, 0.9), f).abs() < 1e-9);
        }
    }

    #[test]
    fn bilinear_matches_analog_at_the_prewarp_frequency() {
        // A first-order RC low-pass at 1 MHz: H(s) = 1 / (1 + s/ω).
        let w = 2.0 * PI * 1.0e6;
        let rc = analog::Section {
            b: [1.0, 0.0, 0.0],
            a: [1.0, 1.0 / w, 0.0],
        };
        let d = rc.bilinear(FS, Some(1.0e6));
        assert!((d.response(1.0e6, FS) - rc.response(1.0e6)).norm() < 1e-12);
        assert!((d.dc_gain() - 1.0).abs() < 1e-12);
    }

    #[test]
    fn steady_state_start_has_no_transient() {
        let c = Cascade::new(vec![
            Biquad::lowpass(FS, 1.0e6, 0.9),
            Biquad::high_shelf(FS, 2.0e6, 0.7, 3.0),
        ]);
        let mut out = [0.0f32; 64];
        c.apply(&[0.3; 64], &mut out);
        assert!(out.iter().all(|v| (v - 0.3).abs() < 1e-6), "{out:?}");
    }
}
