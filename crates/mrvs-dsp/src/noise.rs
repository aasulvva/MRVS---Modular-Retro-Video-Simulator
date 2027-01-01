//! Seeded noise generators. Each takes a generator (use `ctx.seeder.rng(field, line)` in a
//! module) and writes into a slice. Floats are made from the generator's bits and Gaussian samples
//! use Box–Muller with `libm`, so the output is the same on every machine.

use rand_core::Rng;

use crate::fir::{Fir, FirScratch, FirStream};
use crate::math::sin_cos_turns;

/// A uniform sample in [0, 1).
#[inline]
pub fn uniform<R: Rng + ?Sized>(rng: &mut R) -> f32 {
    (rng.next_u32() >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// A uniform sample in (0, 1], in `f64`.
#[inline]
pub fn uniform_open<R: Rng + ?Sized>(rng: &mut R) -> f64 {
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
    let (pairs, rest) = out.as_chunks_mut::<2>();
    for p in pairs {
        let (a, b) = gaussian_pair(rng);
        p[0] = a * sigma;
        p[1] = b * sigma;
    }
    if let [last] = rest {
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

/// Taps of a [`Hiss`]'s shaping filter (smooths its spectrum over about 300 Hz at 48 kHz).
const HISS_TAPS: usize = 511;

/// Tape hiss (or any steady noise with a spectrum): Gaussian noise shaped by a curve through
/// `(Hz, dB)` points, straight on a log-frequency scale between them and flat outside, scaled
/// to a total standard deviation. Streaming: cutting the output into blocks doesn't change it
/// (given the generator draws in the same order).
#[derive(Debug, Clone)]
pub struct Hiss {
    shape: FirStream,
    white_sigma: f32,
    white: Vec<f32>,
    coloured: Vec<f32>,
    /// The second of the last Gaussian pair, not yet used.
    spare: Option<f32>,
    primed: bool,
}

impl Hiss {
    pub fn new(fs: f64, sigma: f32, spectrum: &[(f64, f64)]) -> Self {
        let shape = Fir::from_response(fs, HISS_TAPS, 60.0, |f| {
            libm::pow(10.0, spectrum_db(spectrum, f) / 20.0)
        });
        let energy: f64 = shape.taps().iter().map(|t| f64::from(*t).powi(2)).sum();
        Hiss {
            shape: FirStream::new(&shape),
            white_sigma: (f64::from(sigma) / libm::sqrt(energy)) as f32,
            white: Vec::new(),
            coloured: Vec::new(),
            spare: None,
            primed: false,
        }
    }

    /// Adds the next `out.len()` samples of hiss to `out`. The first call fills the filter with
    /// noise first, so the hiss is at its level from the first sample.
    pub fn add<R: Rng + ?Sized>(&mut self, rng: &mut R, out: &mut [f32]) {
        if !self.primed {
            self.primed = true;
            self.run(rng, HISS_TAPS);
        }
        self.run(rng, out.len());
        for (o, v) in out.iter_mut().zip(&self.coloured) {
            *o += v;
        }
    }

    /// The next `len` samples, into `self.coloured`.
    fn run<R: Rng + ?Sized>(&mut self, rng: &mut R, len: usize) {
        self.white.resize(len, 0.0);
        self.coloured.resize(len, 0.0);
        for w in &mut self.white {
            let g = match self.spare.take() {
                Some(g) => g,
                None => {
                    let (a, b) = gaussian_pair(rng);
                    self.spare = Some(b);
                    a
                }
            };
            *w = g * self.white_sigma;
        }
        self.shape.process(&self.white, &mut self.coloured);
    }
}

/// The level of a `(Hz, dB)` curve at `f`: straight between points on a log-frequency scale,
/// flat outside them, 0 dB with none.
fn spectrum_db(points: &[(f64, f64)], f: f64) -> f64 {
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return 0.0;
    };
    if f <= first.0 {
        return first.1;
    }
    if f >= last.0 {
        return last.1;
    }
    let i = points.partition_point(|p| p.0 <= f);
    let ((f0, d0), (f1, d1)) = (points[i - 1], points[i]);
    let u = libm::log(f / f0) / libm::log(f1 / f0);
    d0 + u * (d1 - d0)
}

/// Mains hum: the mains frequency and its harmonics, each `(harmonic, peak amplitude)`, phase
/// continuous from sample 0 of the stream.
#[derive(Debug, Clone, PartialEq)]
pub struct Hum {
    pub mains_hz: f64,
    pub harmonics: Vec<(u32, f32)>,
}

impl Hum {
    /// Adds the hum for samples `first ..` of the stream to `out`.
    pub fn add(&self, fs: f64, first: u64, out: &mut [f32]) {
        for &(k, amplitude) in &self.harmonics {
            let f = self.mains_hz * f64::from(k) / fs;
            for (i, o) in out.iter_mut().enumerate() {
                let turns = (first + i as u64) as f64 * f;
                *o += amplitude * sin_cos_turns((turns - libm::floor(turns)) as f32).0;
            }
        }
    }
}

/// Dropouts as a gain envelope: dips at Poisson-distributed times, each a raised-cosine ramp
/// down, a hold of exponentially distributed length and a ramp back up, to a depth drawn
/// uniformly in dB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dropouts {
    /// Mean dropouts per second.
    pub rate_hz: f64,
    /// The hold's mean length, s.
    pub mean_len_s: f64,
    /// The depth's range, dB below unity (e.g. (6, 30)).
    pub depth_db: (f64, f64),
    /// Each ramp's length, s.
    pub ramp_s: f64,
}

/// Where a [`Dropouts`] envelope is: in a gap, or in a dropout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DropoutState {
    /// Samples until the next dropout.
    Gap(f64),
    /// Position, length and gain of the dropout under way, samples.
    In { at: f64, len: f64, gain: f64 },
}

impl Dropouts {
    /// The state at the start of the stream (the first gap drawn).
    pub fn start<R: Rng + ?Sized>(&self, rng: &mut R, fs: f64) -> DropoutState {
        DropoutState::Gap(self.gap(rng, fs))
    }

    fn gap<R: Rng + ?Sized>(&self, rng: &mut R, fs: f64) -> f64 {
        if self.rate_hz <= 0.0 {
            f64::INFINITY
        } else {
            -libm::log(uniform_open(rng)) * fs / self.rate_hz
        }
    }

    /// Writes the next `out.len()` samples of the envelope (gains in (0, 1]) into `out`.
    pub fn envelope<R: Rng + ?Sized>(
        &self,
        rng: &mut R,
        fs: f64,
        state: &mut DropoutState,
        out: &mut [f32],
    ) {
        let ramp = (self.ramp_s * fs).max(1.0);
        for o in out.iter_mut() {
            match state {
                DropoutState::Gap(left) => {
                    *o = 1.0;
                    *left -= 1.0;
                    if *left <= 0.0 {
                        let hold = -libm::log(uniform_open(rng)) * self.mean_len_s * fs;
                        let (lo, hi) = self.depth_db;
                        let depth = lo + f64::from(uniform(rng)) * (hi - lo);
                        *state = DropoutState::In {
                            at: 0.0,
                            len: 2.0 * ramp + hold,
                            gain: libm::pow(10.0, -depth.abs() / 20.0),
                        };
                    }
                }
                DropoutState::In { at, len, gain } => {
                    let edge = (*at).min(*len - *at) / ramp;
                    let w = if edge >= 1.0 {
                        1.0
                    } else {
                        let (s, _) = sin_cos_turns((edge / 4.0) as f32);
                        f64::from(s * s)
                    };
                    *o = (1.0 - (1.0 - *gain) * w) as f32;
                    *at += 1.0;
                    if *at >= *len {
                        *state = DropoutState::Gap(self.gap(rng, fs));
                    }
                }
            }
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

    #[test]
    fn hiss_has_its_level_and_spectrum() {
        let fs = 48_000.0;
        // Rising 6 dB from 1 kHz to 10 kHz.
        let mut h = Hiss::new(fs, 0.01, &[(1000.0, 0.0), (10_000.0, 6.0)]);
        let mut r = rng(7);
        let mut whole = vec![0.0f32; 96_000];
        for c in whole.chunks_mut(1000) {
            h.add(&mut r, c);
        }
        let (_, sd) = stats(&whole);
        assert!((sd - 0.01).abs() < 0.0005, "{sd}");
        assert!((spectrum_db(&[(1000.0, 0.0), (10_000.0, 6.0)], 3162.3) - 3.0).abs() < 1e-3);
        // Blocks don't change it.
        let (mut h2, mut r2) = (
            Hiss::new(fs, 0.01, &[(1000.0, 0.0), (10_000.0, 6.0)]),
            rng(7),
        );
        let mut one = vec![0.0f32; 96_000];
        for c in one.chunks_mut(777) {
            h2.add(&mut r2, c);
        }
        assert_eq!(whole, one);
    }

    #[test]
    fn hum_is_phase_continuous() {
        let hum = Hum {
            mains_hz: 50.0,
            harmonics: vec![(1, 0.1), (3, 0.02)],
        };
        let mut whole = vec![0.0f32; 4800];
        hum.add(48_000.0, 0, &mut whole);
        let mut parts = vec![0.0f32; 4800];
        hum.add(48_000.0, 0, &mut parts[..1234]);
        hum.add(48_000.0, 1234, &mut parts[1234..]);
        assert_eq!(whole, parts);
        // A quarter of a 50 Hz period in: the fundamental's crest, the third's trough.
        assert!((whole[240] - 0.08).abs() < 1e-5, "{}", whole[240]);
    }

    #[test]
    fn dropouts_dip_and_recover() {
        let fs = 48_000.0;
        let d = Dropouts {
            rate_hz: 20.0,
            mean_len_s: 0.002,
            depth_db: (10.0, 20.0),
            ramp_s: 0.0005,
        };
        let mut r = rng(3);
        let mut st = d.start(&mut r, fs);
        let mut env = vec![0.0f32; 480_000];
        d.envelope(&mut r, fs, &mut st, &mut env);
        assert!(env.iter().all(|g| *g <= 1.0 && *g >= 0.099));
        let starts = env.windows(2).filter(|w| w[0] == 1.0 && w[1] < 1.0).count();
        assert!((150..250).contains(&starts), "{starts}");
        // In blocks, the same.
        let mut r = rng(3);
        let mut st = d.start(&mut r, fs);
        let mut parts = vec![0.0f32; 480_000];
        for c in parts.chunks_mut(777) {
            d.envelope(&mut r, fs, &mut st, c);
        }
        assert_eq!(env, parts);
    }
}
