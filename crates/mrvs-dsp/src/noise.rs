//! Seeded noise generators. Each takes a generator (use `ctx.seeder.rng(field, line)` in a
//! module) and writes into a slice. Floats are made from the generator's bits and Gaussian samples
//! use Box–Muller with `libm`, so the output is the same on every machine.

use rand_core::Rng;

use crate::fir::{Fir, FirScratch};
use crate::math::sin_cos_turns;

/// A uniform sample in [0, 1).
#[inline]
pub fn uniform<R: Rng + ?Sized>(rng: &mut R) -> f32 {
    (rng.next_u32() >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// A uniform sample in (0, 1], in `f64`.
#[inline]
fn uniform_open<R: Rng + ?Sized>(rng: &mut R) -> f64 {
    ((rng.next_u64() >> 11) + 1) as f64 * (1.0 / 9_007_199_254_740_992.0)
}

/// Two independent standard normal samples (Box–Muller).
#[inline]
pub fn gaussian_pair<R: Rng + ?Sized>(rng: &mut R) -> (f32, f32) {
    let r = libm::sqrt(-2.0 * libm::log(uniform_open(rng))) as f32;
    let (s, c) = sin_cos_turns(uniform(rng));
    (r * c, r * s)
}

/// Fills `out` with white Gaussian noise of standard deviation `sigma`.
pub fn white_gaussian<R: Rng + ?Sized>(rng: &mut R, sigma: f32, out: &mut [f32]) {
    let mut pairs = out.chunks_exact_mut(2);
    for p in &mut pairs {
        let (a, b) = gaussian_pair(rng);
        p[0] = a * sigma;
        p[1] = b * sigma;
    }
    if let [last] = pairs.into_remainder() {
        *last = gaussian_pair(rng).0 * sigma;
    }
}

/// Fills `out` with Gaussian noise shaped by `shape` and scaled to standard deviation `sigma`.
pub fn coloured<R: Rng + ?Sized>(
    rng: &mut R,
    sigma: f32,
    shape: &Fir,
    out: &mut [f32],
    scratch: &mut FirScratch,
) {
    let energy: f64 = shape.taps().iter().map(|t| f64::from(*t).powi(2)).sum();
    let mut white = vec![0.0f32; out.len()];
    white_gaussian(
        rng,
        (f64::from(sigma) / libm::sqrt(energy)) as f32,
        &mut white,
    );
    shape.apply(&white, out, scratch);
}

/// The noise shape of FM detection ("triangular" noise): amplitude rising in proportion to
/// frequency up to `bandwidth_hz`. Pass it to [`coloured`].
pub fn triangular_fm_shape(fs: f64, bandwidth_hz: f64) -> Fir {
    let lp = Fir::lowpass(fs, bandwidth_hz, (bandwidth_hz * 0.2).max(fs * 0.005), 70.0);
    // Differentiate: convolve with [1, −1].
    let t = lp.taps();
    let mut taps = vec![0.0f32; t.len() + 1];
    for (i, v) in t.iter().enumerate() {
        taps[i] += v;
        taps[i + 1] -= v;
    }
    // Keep an odd length (append a zero) so "same" mode stays aligned to within half a sample.
    taps.push(0.0);
    Fir::from_taps(taps)
}

/// Sparse impulses (clicks) at Poisson-distributed times.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImpulseNoise {
    /// Mean impulses per second.
    pub rate_hz: f64,
    /// Standard deviation of the impulse peak (the sign is random).
    pub amplitude: f32,
    /// Width of each impulse (a raised-cosine bump), in seconds.
    pub width_s: f64,
}

impl ImpulseNoise {
    /// Adds impulses to `out`.
    pub fn add<R: Rng + ?Sized>(&self, rng: &mut R, fs: f64, out: &mut [f32]) {
        if self.rate_hz <= 0.0 {
            return;
        }
        let mean_gap = fs / self.rate_hz;
        let width = (self.width_s * fs).max(1.0);
        let half = libm::ceil(width / 2.0) as i64;
        let mut t = -libm::log(uniform_open(rng)) * mean_gap;
        while t < out.len() as f64 {
            let peak = gaussian_pair(rng).0 * self.amplitude;
            let centre = libm::round(t) as i64;
            for k in -half..=half {
                let i = centre + k;
                if i >= 0 && (i as usize) < out.len() {
                    let x = k as f32 / width as f32; // in about [−0.5, 0.5]
                    if x.abs() <= 0.5 {
                        let (_, c) = sin_cos_turns(x / 2.0);
                        out[i as usize] += peak * c * c;
                    }
                }
            }
            t += -libm::log(uniform_open(rng)) * mean_gap;
        }
    }
}

/// Bursts of Gaussian noise with exponentially distributed gaps and lengths.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BurstNoise {
    pub mean_gap_s: f64,
    pub mean_len_s: f64,
    pub sigma: f32,
}

impl BurstNoise {
    /// Adds bursts to `out`.
    pub fn add<R: Rng + ?Sized>(&self, rng: &mut R, fs: f64, out: &mut [f32]) {
        let mut t = -libm::log(uniform_open(rng)) * self.mean_gap_s * fs;
        while t < out.len() as f64 {
            let len = -libm::log(uniform_open(rng)) * self.mean_len_s * fs;
            let (a, b) = (t as usize, ((t + len) as usize).min(out.len()));
            for v in &mut out[a..b] {
                *v += gaussian_pair(rng).0 * self.sigma;
            }
            t += len - libm::log(uniform_open(rng)) * self.mean_gap_s * fs;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::response::FrequencyResponse;
    use rand_pcg::Pcg64Mcg;
    use rand_pcg::rand_core::SeedableRng;

    fn rng(seed: u8) -> Pcg64Mcg {
        Pcg64Mcg::from_seed([seed; 16])
    }

    fn stats(v: &[f32]) -> (f64, f64) {
        let n = v.len() as f64;
        let mean = v.iter().map(|x| f64::from(*x)).sum::<f64>() / n;
        let var = v
            .iter()
            .map(|x| (f64::from(*x) - mean).powi(2))
            .sum::<f64>()
            / n;
        (mean, var.sqrt())
    }

    #[test]
    fn white_noise_statistics_and_reproducibility() {
        let mut a = vec![0.0; 200_001];
        white_gaussian(&mut rng(1), 0.5, &mut a);
        let (mean, sd) = stats(&a);
        assert!(mean.abs() < 0.005, "{mean}");
        assert!((sd - 0.5).abs() < 0.005, "{sd}");
        let mut b = vec![0.0; 200_001];
        white_gaussian(&mut rng(1), 0.5, &mut b);
        assert_eq!(a, b);
        white_gaussian(&mut rng(2), 0.5, &mut b);
        assert_ne!(a, b);
    }

    #[test]
    fn coloured_noise_has_the_requested_level() {
        let fs = 54.0e6;
        let shape = Fir::lowpass(fs, 2.0e6, 0.5e6, 60.0);
        let mut out = vec![0.0; 100_000];
        coloured(
            &mut rng(3),
            0.1,
            &shape,
            &mut out,
            &mut FirScratch::default(),
        );
        let (_, sd) = stats(&out);
        assert!((sd - 0.1).abs() < 0.005, "{sd}");
    }

    #[test]
    fn triangular_shape_rises_with_frequency() {
        let fs = 54.0e6;
        let s = triangular_fm_shape(fs, 3.0e6);
        let (a, b) = (s.magnitude_db(0.5e6, fs), s.magnitude_db(1.0e6, fs));
        // Doubling the frequency adds 6 dB.
        assert!((b - a - 6.02).abs() < 0.1, "{}", b - a);
        assert!(s.magnitude_db(6.0e6, fs) < b - 50.0);
    }

    #[test]
    fn impulse_rate_is_about_right() {
        let fs = 1.0e6;
        let imp = ImpulseNoise {
            rate_hz: 1000.0,
            amplitude: 1.0,
            width_s: 1e-6,
        };
        let mut out = vec![0.0f32; 1_000_000];
        imp.add(&mut rng(4), fs, &mut out);
        let count = out.iter().filter(|v| v.abs() > 1e-6).count();
        // 1000 expected; Poisson σ ≈ 32.
        assert!((850..1150).contains(&count), "{count}");
    }

    #[test]
    fn bursts_cover_the_expected_fraction() {
        let fs = 1.0e6;
        let b = BurstNoise {
            mean_gap_s: 1e-3,
            mean_len_s: 1e-4,
            sigma: 1.0,
        };
        let mut out = vec![0.0f32; 2_000_000];
        b.add(&mut rng(5), fs, &mut out);
        let frac = out.iter().filter(|v| **v != 0.0).count() as f64 / out.len() as f64;
        // len / (gap + len) = 1/11
        assert!((frac - 1.0 / 11.0).abs() < 0.02, "{frac}");
    }
}
