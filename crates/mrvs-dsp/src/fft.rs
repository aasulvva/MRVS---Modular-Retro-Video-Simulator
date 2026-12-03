//! Multi-dimensional FFTs over small real tiles (2D and 3D), for frequency-domain filters such
//! as Transform PAL, and [`impulse_response`] for designing a filter by frequency sampling.
//!
//! A tile is `z × y × x` real samples, x varying fastest. Its spectrum is `z × y × (x/2 + 1)`
//! complex bins: only the non-negative horizontal frequencies, the rest being their conjugates.
//! Neither direction is normalised (a forward and inverse transform scale by `z·y·x`), as
//! FFTW's aren't.

use std::sync::Arc;

use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use rustfft::{Fft, FftPlannerScalar};

/// Forward and inverse FFTs over a tile of fixed shape.
#[derive(Clone)]
pub struct TileFft {
    shape: [usize; 3],
    r2c: Arc<dyn RealToComplex<f64>>,
    c2r: Arc<dyn ComplexToReal<f64>>,
    y: [Arc<dyn Fft<f64>>; 2],
    z: [Arc<dyn Fft<f64>>; 2],
}

impl std::fmt::Debug for TileFft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TileFft")
            .field("shape", &self.shape)
            .finish()
    }
}

/// Working space for one thread's [`TileFft`] calls.
#[derive(Debug, Default, Clone)]
pub struct TileScratch {
    line: Vec<Complex<f64>>,
    fft: Vec<Complex<f64>>,
}

impl TileFft {
    /// A tile of `[z, y, x]` samples (`z = 1` for 2D). `x` must be even.
    pub fn new(shape: [usize; 3]) -> TileFft {
        let [z, y, x] = shape;
        assert!(z > 0 && y > 0 && x > 1 && x % 2 == 0, "a tile of {shape:?}");
        let mut real = RealFftPlanner::<f64>::new();
        let mut complex = FftPlannerScalar::<f64>::new();
        TileFft {
            shape,
            r2c: real.plan_fft_forward(x),
            c2r: real.plan_fft_inverse(x),
            y: [complex.plan_fft_forward(y), complex.plan_fft_inverse(y)],
            z: [complex.plan_fft_forward(z), complex.plan_fft_inverse(z)],
        }
    }

    /// The tile's shape, `[z, y, x]`.
    pub fn shape(&self) -> [usize; 3] {
        self.shape
    }

    /// Samples in a tile.
    pub fn len(&self) -> usize {
        self.shape.iter().product()
    }

    /// Always false (a tile has at least two samples).
    pub fn is_empty(&self) -> bool {
        false
    }

    /// Bins in a tile's spectrum: `z · y · (x/2 + 1)`.
    pub fn spectrum_len(&self) -> usize {
        self.shape[0] * self.shape[1] * self.x_bins()
    }

    /// Horizontal bins, `x/2 + 1`.
    pub fn x_bins(&self) -> usize {
        self.shape[2] / 2 + 1
    }

    /// Transforms `input` (`len()` samples; used as working space) into `spectrum`
    /// (`spectrum_len()` bins).
    pub fn forward(
        &self,
        input: &mut [f64],
        spectrum: &mut [Complex<f64>],
        scratch: &mut TileScratch,
    ) {
        let [_, _, x] = self.shape;
        let xb = self.x_bins();
        assert_eq!(input.len(), self.len());
        assert_eq!(spectrum.len(), self.spectrum_len());
        scratch.fft.resize(self.scratch_len(), Complex::default());
        for (row, out) in input.chunks_exact_mut(x).zip(spectrum.chunks_exact_mut(xb)) {
            self.r2c
                .process_with_scratch(row, out, &mut scratch.fft)
                .expect("slice lengths match the plan");
        }
        self.columns(spectrum, 0, scratch);
    }

    /// Transforms `spectrum` (used as working space) back into `output` (`len()` samples).
    /// The imaginary parts of the horizontal DC and Nyquist bins are taken as zero.
    pub fn inverse(
        &self,
        spectrum: &mut [Complex<f64>],
        output: &mut [f64],
        scratch: &mut TileScratch,
    ) {
        let [_, _, x] = self.shape;
        let xb = self.x_bins();
        assert_eq!(output.len(), self.len());
        assert_eq!(spectrum.len(), self.spectrum_len());
        scratch.fft.resize(self.scratch_len(), Complex::default());
        self.columns(spectrum, 1, scratch);
        for (row, out) in spectrum
            .chunks_exact_mut(xb)
            .zip(output.chunks_exact_mut(x))
        {
            row[0].im = 0.0;
            row[xb - 1].im = 0.0;
            self.c2r
                .process_with_scratch(row, out, &mut scratch.fft)
                .expect("slice lengths match the plan");
        }
    }

    fn scratch_len(&self) -> usize {
        self.r2c
            .get_scratch_len()
            .max(self.c2r.get_scratch_len())
            .max(self.y[0].get_inplace_scratch_len())
            .max(self.y[1].get_inplace_scratch_len())
            .max(self.z[0].get_inplace_scratch_len())
            .max(self.z[1].get_inplace_scratch_len())
    }

    /// The complex transforms along y and z (`direction` 0: forward, 1: inverse).
    fn columns(&self, spectrum: &mut [Complex<f64>], direction: usize, scratch: &mut TileScratch) {
        let [z, y, _] = self.shape;
        let xb = self.x_bins();
        // Along y: stride xb within each z plane.
        if y > 1 {
            scratch.line.resize(y, Complex::default());
            for plane in spectrum.chunks_exact_mut(y * xb) {
                for col in 0..xb {
                    for (k, v) in scratch.line.iter_mut().enumerate() {
                        *v = plane[k * xb + col];
                    }
                    self.y[direction].process_with_scratch(&mut scratch.line, &mut scratch.fft);
                    for (k, v) in scratch.line.iter().enumerate() {
                        plane[k * xb + col] = *v;
                    }
                }
            }
        }
        // Along z: stride y·xb.
        if z > 1 {
            let stride = y * xb;
            scratch.line.resize(z, Complex::default());
            for col in 0..stride {
                for (k, v) in scratch.line.iter_mut().enumerate() {
                    *v = spectrum[k * stride + col];
                }
                self.z[direction].process_with_scratch(&mut scratch.line, &mut scratch.fft);
                for (k, v) in scratch.line.iter().enumerate() {
                    spectrum[k * stride + col] = *v;
                }
            }
        }
    }
}

/// The `n`-point real impulse response (circular, sample `k` at time `k`, so negative times
/// wrap to the end) of the frequency response `response(k)` at bin `k` (frequency `k/n` of the
/// sample rate) for `k` in `0 ..= n/2`, given as `(re, im)`: a filter designed by frequency
/// sampling. The imaginary parts at DC and Nyquist are taken as zero. `n` must be even.
pub fn impulse_response(n: usize, response: impl Fn(usize) -> (f64, f64)) -> Vec<f64> {
    assert!(n > 1 && n.is_multiple_of(2), "an even length, not {n}");
    let c2r = RealFftPlanner::<f64>::new().plan_fft_inverse(n);
    let mut spectrum: Vec<Complex<f64>> = (0..=n / 2)
        .map(|k| {
            let (re, im) = response(k);
            Complex::new(re, im)
        })
        .collect();
    spectrum[0].im = 0.0;
    spectrum[n / 2].im = 0.0;
    let mut out = vec![0.0; n];
    c2r.process(&mut spectrum, &mut out)
        .expect("slice lengths match the plan");
    let scale = 1.0 / n as f64;
    for v in &mut out {
        *v *= scale;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn tile(shape: [usize; 3]) -> Vec<f64> {
        let n: usize = shape.iter().product();
        // A deterministic, irregular pattern.
        (0..n)
            .map(|i| libm::sin(i as f64 * 0.731) + 0.3 * libm::cos(i as f64 * 2.17) + 0.1)
            .collect()
    }

    /// The forward transform is the 3D DFT (non-negative horizontal frequencies).
    #[test]
    fn forward_matches_a_naive_dft() {
        for shape in [[1, 4, 6], [3, 4, 8], [2, 5, 4]] {
            let [z, y, x] = shape;
            let fft = TileFft::new(shape);
            let input = tile(shape);
            let mut work = input.clone();
            let mut spectrum = vec![Complex::default(); fft.spectrum_len()];
            fft.forward(&mut work, &mut spectrum, &mut TileScratch::default());
            let xb = fft.x_bins();
            for (kz, ky, kx) in (0..z)
                .flat_map(|a| (0..y).map(move |b| (a, b)))
                .flat_map(|(a, b)| (0..xb).map(move |c| (a, b, c)))
            {
                let mut want = Complex::new(0.0, 0.0);
                for (i, v) in input.iter().enumerate() {
                    let (iz, iy, ix) = (i / (y * x), i / x % y, i % x);
                    let turns = (kz * iz) as f64 / z as f64
                        + (ky * iy) as f64 / y as f64
                        + (kx * ix) as f64 / x as f64;
                    let (s, c) = libm::sincos(-TAU * turns);
                    want += Complex::new(v * c, v * s);
                }
                let got = spectrum[(kz * y + ky) * xb + kx];
                assert!((got - want).norm() < 1e-9, "{shape:?} {kz},{ky},{kx}");
            }
        }
    }

    /// A delay of 2.5 samples in a flat band gives the sampled sinc centred on 2.5.
    #[test]
    fn impulse_response_of_a_delay() {
        let n = 64;
        let h = impulse_response(n, |k| {
            let (s, c) = libm::sincos(-TAU * k as f64 / n as f64 * 2.5);
            (c, s)
        });
        for (i, v) in h.iter().enumerate() {
            // Periodic sinc (Dirichlet kernel) with the Nyquist bin's real part only.
            let t = i as f64 - 2.5;
            let want: f64 = (0..=n / 2)
                .map(|k| {
                    let w = if k == 0 || k == n / 2 { 1.0 } else { 2.0 };
                    let phase = TAU * k as f64 / n as f64 * t;
                    w * libm::cos(phase) / n as f64
                })
                .sum();
            assert!((v - want).abs() < 1e-12, "{i}: {v} {want}");
        }
        assert!((h.iter().sum::<f64>() - 1.0).abs() < 1e-12);
    }

    /// Forward then inverse gives the input times the tile size.
    #[test]
    fn round_trip() {
        for shape in [[1, 16, 32], [8, 32, 16]] {
            let fft = TileFft::new(shape);
            let input = tile(shape);
            let mut work = input.clone();
            let mut spectrum = vec![Complex::default(); fft.spectrum_len()];
            let mut scratch = TileScratch::default();
            fft.forward(&mut work, &mut spectrum, &mut scratch);
            let mut out = vec![0.0; fft.len()];
            fft.inverse(&mut spectrum, &mut out, &mut scratch);
            let n = fft.len() as f64;
            for (a, b) in input.iter().zip(&out) {
                assert!((a - b / n).abs() < 1e-12);
            }
        }
    }
}
