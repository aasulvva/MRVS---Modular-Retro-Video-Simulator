//! The analog output low-pass: a continuous-time filter set by its −3 dB bandwidth, sampled as
//! an FIR for picture rows already on the sample grid, and integrated into a step response for
//! synthesising a DAC's held samples exactly.
//!
//! Times are in µs and frequencies in MHz.

use std::f64::consts::PI;

use mrvs_core::CoreError;
use mrvs_dsp::fir::Fir;
use mrvs_dsp::math::sinc;

/// The shape of the output filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Shape {
    /// Gaussian: no overshoot or ringing, a gentle roll-off.
    #[default]
    Gaussian,
    /// A steep (raised-cosine, 15% roll-off) reconstruction filter: flat passband, rings on
    /// edges.
    Sharp,
}

/// Raised-cosine roll-off of [`Shape::Sharp`].
const SHARP_ROLLOFF: f64 = 0.15;
/// Where a cos² transition is at −3 dB, as a fraction of its width: acos(2^−¼) / (π/2).
const COS2_3DB: f64 = 0.364_518_8;
/// Step response table resolution (intervals across the kernel).
const TABLE: usize = 4096;

/// A low-pass filter with its −3 dB point at `f3db_mhz`.
#[derive(Debug, Clone)]
pub struct Lowpass {
    shape: Shape,
    f3db_mhz: f64,
    /// The kernel reaches ±`reach` µs.
    reach: f64,
    /// 1 / ∫h, so the tabulated kernel has unity DC gain.
    norm: f64,
    /// The step response at `TABLE + 1` points across −reach … +reach.
    step: Vec<f64>,
}

impl Lowpass {
    pub fn new(shape: Shape, f3db_mhz: f64) -> Lowpass {
        assert!(f3db_mhz > 0.0, "bandwidth must be positive");
        let reach = match shape {
            Shape::Gaussian => 6.0 * gauss_sigma_t(f3db_mhz),
            Shape::Sharp => 12.0 / (2.0 * sharp_fc(f3db_mhz)),
        };
        let mut lp = Lowpass {
            shape,
            f3db_mhz,
            reach,
            norm: 1.0,
            step: Vec::new(),
        };
        // Trapezoidal integration of the kernel on a fine grid.
        let dt = 2.0 * reach / TABLE as f64;
        let mut step = Vec::with_capacity(TABLE + 1);
        let mut acc = 0.0;
        let mut prev = lp.raw(-reach);
        step.push(0.0);
        for k in 1..=TABLE {
            let h = lp.raw(-reach + k as f64 * dt);
            acc += 0.5 * (prev + h) * dt;
            prev = h;
            step.push(acc);
        }
        lp.norm = 1.0 / acc;
        for s in &mut step {
            *s *= lp.norm;
        }
        lp.step = step;
        lp
    }

    pub fn shape(&self) -> Shape {
        self.shape
    }

    pub fn f3db_mhz(&self) -> f64 {
        self.f3db_mhz
    }

    /// How far either side of an impulse the response reaches, in µs.
    pub fn reach_us(&self) -> f64 {
        self.reach
    }

    /// Refuses a bandwidth the sample rate can't carry: above a quarter of it, the sampled
    /// response would differ from the continuous one by more than about 0.5 dB at the band edge.
    pub fn check(&self, fs_mhz: f64) -> Result<(), CoreError> {
        if self.f3db_mhz > fs_mhz / 4.0 {
            return Err(CoreError::Incompatible(format!(
                "a {:.3} MHz bandwidth needs a sample rate of at least {:.1} MHz (now {fs_mhz:.1}); \
                 raise the sample rate",
                self.f3db_mhz,
                4.0 * self.f3db_mhz
            )));
        }
        Ok(())
    }

    /// The continuous impulse response, before normalisation.
    fn raw(&self, t: f64) -> f64 {
        if t.abs() >= self.reach {
            return 0.0;
        }
        match self.shape {
            Shape::Gaussian => {
                let s = gauss_sigma_t(self.f3db_mhz);
                libm::exp(-t * t / (2.0 * s * s))
            }
            Shape::Sharp => {
                let fc = sharp_fc(self.f3db_mhz);
                let x = 2.0 * fc * t;
                let d = 2.0 * SHARP_ROLLOFF * x;
                let shape = if (1.0 - d * d).abs() < 1e-9 {
                    PI / 4.0 * sinc(1.0 / (2.0 * SHARP_ROLLOFF)) / sinc(x)
                } else {
                    libm::cos(PI * SHARP_ROLLOFF * x) / (1.0 - d * d)
                };
                sinc(x) * shape
            }
        }
    }

    /// The impulse response (unity area), per µs.
    pub fn impulse(&self, t: f64) -> f64 {
        self.raw(t) * self.norm
    }

    /// The step response: 0 well before `t = 0`, 1 well after.
    pub fn step(&self, t: f64) -> f64 {
        if t <= -self.reach {
            return 0.0;
        }
        if t >= self.reach {
            return 1.0;
        }
        let x = (t + self.reach) / (2.0 * self.reach) * TABLE as f64;
        let i = (x as usize).min(TABLE - 1);
        let f = x - i as f64;
        self.step[i] + f * (self.step[i + 1] - self.step[i])
    }

    /// The filter sampled at `fs_mhz`, with unity DC gain.
    pub fn fir(&self, fs_mhz: f64) -> Fir {
        self.fir_delayed(fs_mhz, 0.0)
    }

    /// [`Lowpass::fir`] delaying its output by `delay_us` (any value, not only whole samples):
    /// the continuous impulse response sampled `delay_us` late.
    pub fn fir_delayed(&self, fs_mhz: f64, delay_us: f64) -> Fir {
        let half = libm::ceil((self.reach + delay_us.abs()) * fs_mhz) as i64;
        let taps: Vec<f64> = (-half..=half)
            .map(|n| self.raw(n as f64 / fs_mhz - delay_us))
            .collect();
        let sum: f64 = taps.iter().sum();
        Fir::from_taps_f64(&taps.iter().map(|t| t / sum).collect::<Vec<_>>())
    }

    /// The continuous filter's magnitude response at `f_mhz`.
    pub fn response(&self, f_mhz: f64) -> f64 {
        let f = f_mhz.abs();
        match self.shape {
            Shape::Gaussian => libm::exp2(-(f / self.f3db_mhz).powi(2) / 2.0),
            Shape::Sharp => {
                let fc = sharp_fc(self.f3db_mhz);
                let (f1, f2) = (fc * (1.0 - SHARP_ROLLOFF), fc * (1.0 + SHARP_ROLLOFF));
                if f <= f1 {
                    1.0
                } else if f >= f2 {
                    0.0
                } else {
                    libm::cos(PI / 2.0 * (f - f1) / (f2 - f1)).powi(2)
                }
            }
        }
    }
}

/// The Gaussian's time-domain σ for a −3 dB bandwidth: H(f) = 2^(−(f/B)²/2).
fn gauss_sigma_t(f3db_mhz: f64) -> f64 {
    let sigma_f = f3db_mhz / libm::sqrt(core::f64::consts::LN_2);
    1.0 / (2.0 * PI * sigma_f)
}

/// The raised-cosine centre (−6 dB) frequency that puts −3 dB at `f3db_mhz`.
fn sharp_fc(f3db_mhz: f64) -> f64 {
    // −3 dB sits COS2_3DB of the way through the transition fc(1 ± α).
    f3db_mhz / (1.0 - SHARP_ROLLOFF + 2.0 * SHARP_ROLLOFF * COS2_3DB)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_dsp::math::db;
    use mrvs_dsp::response::FrequencyResponse;

    #[test]
    fn minus_3db_at_the_bandwidth() {
        for shape in [Shape::Gaussian, Shape::Sharp] {
            let lp = Lowpass::new(shape, 5.5);
            assert!((db(lp.response(5.5)) + 3.0103).abs() < 0.01, "{shape:?}");
            // The sampled FIR follows the continuous response at 54 MHz.
            let fir = lp.fir(54.0);
            for f in [1.0, 3.0, 5.5, 7.0] {
                let h = fir.magnitude_db(f * 1e6, 54e6);
                let want = db(lp.response(f));
                if want < -40.0 {
                    assert!(h < -40.0, "{shape:?} {f} MHz: {h}");
                } else {
                    assert!((h - want).abs() < 0.1, "{shape:?} {f} MHz: {h} vs {want}");
                }
            }
        }
    }

    #[test]
    fn delayed_fir_moves_the_centroid() {
        let fs = 54.0;
        let lp = Lowpass::new(Shape::Gaussian, 1.3);
        assert_eq!(lp.fir_delayed(fs, 0.0).taps(), lp.fir(fs).taps());
        for delay_us in [-0.2, 0.037, 0.5] {
            // An impulse in the middle: the output's centroid moves by the delay.
            let mut x = vec![0.0f32; 1001];
            x[500] = 1.0;
            let y = lp.fir_delayed(fs, delay_us).apply_vec(&x);
            let (sum, moment) = y.iter().enumerate().fold((0.0, 0.0), |(s, m), (i, v)| {
                (s + f64::from(*v), m + f64::from(*v) * i as f64)
            });
            let got = (moment / sum - 500.0) / fs;
            assert!((got - delay_us).abs() < 1e-4, "{delay_us} µs: {got}");
        }
    }

    #[test]
    fn step_response_settles_and_is_half_at_zero() {
        for shape in [Shape::Gaussian, Shape::Sharp] {
            let lp = Lowpass::new(shape, 2.0);
            assert!((lp.step(0.0) - 0.5).abs() < 1e-4, "{shape:?}");
            assert_eq!(
                (lp.step(-lp.reach_us()), lp.step(lp.reach_us())),
                (0.0, 1.0)
            );
        }
        // The sharp filter rings (overshoots); the Gaussian doesn't.
        let over = |shape| {
            let lp = Lowpass::new(shape, 2.0);
            (0..200)
                .map(|k| lp.step(k as f64 * 0.005))
                .fold(0.0f64, f64::max)
        };
        assert!(over(Shape::Gaussian) <= 1.0 + 1e-9);
        assert!(over(Shape::Sharp) > 1.05);
    }

    #[test]
    fn bandwidth_must_fit_the_sample_rate() {
        assert!(Lowpass::new(Shape::Gaussian, 5.5).check(54.0).is_ok());
        assert!(Lowpass::new(Shape::Gaussian, 5.5).check(13.5).is_err());
    }
}
