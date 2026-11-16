//! Resampling kernels and the weight tables built from them.
//!
//! Every conversion in this module (scaling, chroma up- and downsampling, vertical anti-flicker)
//! is a 1-D resampling: output sample `j` sits at a continuous position in the input's sample
//! grid, and its value is a weighted sum of nearby input samples. [`Weights`] precomputes those
//! sums once per geometry. Weights are normalised to sum to one, so a flat input stays exactly
//! flat, and positions outside the input read its edge samples.

use std::f64::consts::PI;

use mrvs_dsp::math::bessel_i0;
use mrvs_dsp::window::kaiser_beta;

/// Scaling kernels offered to users.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Scaling {
    /// Point sampling: the nearest input sample, no filtering.
    Nearest,
    /// Linear interpolation (a triangle kernel), widened when downscaling.
    Bilinear,
    /// Catmull-Rom cubic (a = −0.5), widened when downscaling.
    #[default]
    Bicubic,
    /// Lanczos, three lobes (a windowed sinc), widened when downscaling. Sharper than bicubic,
    /// with a little ringing on edges.
    Lanczos,
}

/// Lobes of the Lanczos kernel.
const LANCZOS_A: f64 = 3.0;

/// `sin(πx) / (πx)`, exactly 0 at the other integers (so Lanczos weights at whole-sample
/// positions are exactly one tap).
fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        1.0
    } else if x == libm::trunc(x) {
        0.0
    } else {
        libm::sin(PI * x) / (PI * x)
    }
}

/// A resampling kernel, in input-sample units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kernel {
    Scaling(Scaling),
    /// A Kaiser-windowed sinc lowpass: `cutoff` (cycles per input sample) is the −6 dB point,
    /// `half_width` the reach either side in input samples. Never widened.
    Sinc {
        cutoff: f64,
        half_width: f64,
        beta: f64,
    },
}

impl Kernel {
    /// A lowpass with its −6 dB point at `cutoff` (cycles per input sample) and a transition
    /// band `transition` wide (cycles per sample), at `atten_db` stopband attenuation.
    pub fn lowpass(cutoff: f64, transition: f64, atten_db: f64) -> Kernel {
        // Kaiser's estimate of the length: (A − 8) / (2.285 · Δω).
        let len = (atten_db - 8.0) / (2.285 * 2.0 * PI * transition);
        Kernel::Sinc {
            cutoff,
            half_width: (len / 2.0).ceil().max(1.0),
            beta: kaiser_beta(atten_db),
        }
    }

    /// How far the kernel reaches either side, before widening.
    fn support(self) -> f64 {
        match self {
            Kernel::Scaling(Scaling::Nearest) => 0.5,
            Kernel::Scaling(Scaling::Bilinear) => 1.0,
            Kernel::Scaling(Scaling::Bicubic) => 2.0,
            Kernel::Scaling(Scaling::Lanczos) => LANCZOS_A,
            Kernel::Sinc { half_width, .. } => half_width,
        }
    }

    fn eval(self, x: f64) -> f64 {
        let a = x.abs();
        match self {
            Kernel::Scaling(Scaling::Nearest) => f64::from(u8::from(a <= 0.5)),
            Kernel::Scaling(Scaling::Bilinear) => (1.0 - a).max(0.0),
            Kernel::Scaling(Scaling::Bicubic) => {
                // Catmull-Rom (Keys, a = −0.5).
                if a < 1.0 {
                    1.5 * a * a * a - 2.5 * a * a + 1.0
                } else if a < 2.0 {
                    -0.5 * a * a * a + 2.5 * a * a - 4.0 * a + 2.0
                } else {
                    0.0
                }
            }
            Kernel::Scaling(Scaling::Lanczos) => {
                if a < LANCZOS_A {
                    sinc(x) * sinc(x / LANCZOS_A)
                } else {
                    0.0
                }
            }
            Kernel::Sinc {
                cutoff,
                half_width,
                beta,
            } => {
                if a >= half_width {
                    return 0.0;
                }
                let r = a / half_width;
                let window = bessel_i0(beta * libm::sqrt(1.0 - r * r)) / bessel_i0(beta);
                let arg = 2.0 * cutoff * x;
                let sinc = if arg == 0.0 {
                    1.0
                } else {
                    libm::sin(PI * arg) / (PI * arg)
                };
                2.0 * cutoff * sinc * window
            }
        }
    }
}

/// Precomputed resampling weights: for each output sample, a list of (input index, weight).
#[derive(Debug, Clone, PartialEq)]
pub struct Weights {
    taps: Vec<(u32, f32)>,
    /// Range of `taps` per output sample.
    spans: Vec<(u32, u32)>,
}

impl Weights {
    /// Weights for `n_out` outputs from `n_in` inputs. Output `j` sits at input position
    /// `pos(j)` (input sample `i` is at position `i`). `spacing` is the distance between
    /// neighbouring outputs in input samples: the scaling kernels widen by it when it exceeds 1,
    /// so downscaling doesn't alias.
    pub fn new(
        n_in: usize,
        n_out: usize,
        pos: impl Fn(usize) -> f64,
        kernel: Kernel,
        spacing: f64,
    ) -> Weights {
        assert!(n_in > 0, "resampling needs at least one input sample");
        let last = n_in as i64 - 1;
        let mut taps = Vec::new();
        let mut spans = Vec::with_capacity(n_out);
        for j in 0..n_out {
            let p = pos(j);
            let start = taps.len() as u32;
            if kernel == Kernel::Scaling(Scaling::Nearest) {
                let i = (libm::floor(p + 0.5) as i64).clamp(0, last);
                taps.push((i as u32, 1.0));
            } else {
                let widen = match kernel {
                    Kernel::Scaling(_) => spacing.max(1.0),
                    Kernel::Sinc { .. } => 1.0,
                };
                let reach = kernel.support() * widen;
                let lo = libm::ceil(p - reach) as i64;
                let hi = libm::floor(p + reach) as i64;
                let mut row: Vec<(u32, f64)> = Vec::new();
                for i in lo..=hi {
                    let w = kernel.eval((i as f64 - p) / widen);
                    if w == 0.0 {
                        continue;
                    }
                    let idx = i.clamp(0, last) as u32;
                    // Edge extension: clamped taps fold onto the edge sample.
                    match row.last_mut() {
                        Some(last) if last.0 == idx => last.1 += w,
                        _ => row.push((idx, w)),
                    }
                }
                let sum: f64 = row.iter().map(|t| t.1).sum();
                if row.is_empty() || sum.abs() < 1e-12 {
                    let i = (libm::floor(p + 0.5) as i64).clamp(0, last);
                    taps.push((i as u32, 1.0));
                } else {
                    taps.extend(row.iter().map(|&(i, w)| (i, (w / sum) as f32)));
                }
            }
            spans.push((start, taps.len() as u32));
        }
        Weights { taps, spans }
    }

    /// Combines weight tables output by output: `Σ factor · table`. All tables must have the
    /// same number of outputs. Used for the anti-flicker filter, which mixes the weights of
    /// neighbouring output rows.
    pub fn mix(parts: &[(f64, &Weights)]) -> Weights {
        let n = parts[0].1.len();
        let mut taps = Vec::new();
        let mut spans = Vec::with_capacity(n);
        let mut row: Vec<(u32, f64)> = Vec::new();
        for j in 0..n {
            row.clear();
            for &(factor, w) in parts {
                for &(i, t) in w.taps(j) {
                    row.push((i, factor * f64::from(t)));
                }
            }
            row.sort_by_key(|t| t.0);
            let start = taps.len() as u32;
            let mut k = 0;
            while k < row.len() {
                let i = row[k].0;
                let mut w = 0.0;
                while k < row.len() && row[k].0 == i {
                    w += row[k].1;
                    k += 1;
                }
                taps.push((i, w as f32));
            }
            spans.push((start, taps.len() as u32));
        }
        Weights { taps, spans }
    }

    /// Number of outputs.
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// The (input index, weight) pairs of output `j`.
    pub fn taps(&self, j: usize) -> &[(u32, f32)] {
        let (a, b) = self.spans[j];
        &self.taps[a as usize..b as usize]
    }

    /// Resamples `input` into `output` (`output.len()` must equal [`Weights::len`]).
    pub fn apply(&self, input: &[f32], output: &mut [f32]) {
        debug_assert_eq!(output.len(), self.len());
        for (j, out) in output.iter_mut().enumerate() {
            let mut acc = 0.0f32;
            for &(i, w) in self.taps(j) {
                acc += input[i as usize] * w;
            }
            *out = acc;
        }
    }

    /// Output `j` of a vertical resampling: `out = Σ w · row(i)`, where `row(i)` is input row
    /// `i`.
    pub fn apply_rows<'a>(&self, j: usize, row: impl Fn(usize) -> &'a [f32], out: &mut [f32]) {
        out.fill(0.0);
        for &(i, w) in self.taps(j) {
            for (o, &s) in out.iter_mut().zip(row(i as usize)) {
                *o += s * w;
            }
        }
    }

    /// Whether every output is a copy of one input sample (`taps(j) == [(j, 1)]`).
    pub fn is_identity(&self) -> bool {
        (0..self.len()).all(|j| self.taps(j) == [(j as u32, 1.0)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kernels() -> [Kernel; 5] {
        [
            Kernel::Scaling(Scaling::Nearest),
            Kernel::Scaling(Scaling::Bilinear),
            Kernel::Scaling(Scaling::Bicubic),
            Kernel::Scaling(Scaling::Lanczos),
            Kernel::lowpass(0.25, 0.1, 60.0),
        ]
    }

    #[test]
    fn flat_stays_flat() {
        let input = vec![0.7f32; 50];
        for kernel in kernels() {
            for (n_out, spacing) in [(50, 1.0), (23, 50.0 / 23.0), (130, 50.0 / 130.0)] {
                let w = Weights::new(
                    50,
                    n_out,
                    |j| (j as f64 + 0.5) * spacing - 0.5,
                    kernel,
                    spacing,
                );
                let mut out = vec![0.0; n_out];
                w.apply(&input, &mut out);
                assert!(
                    out.iter().all(|v| (v - 0.7).abs() < 1e-6),
                    "{kernel:?} {out:?}"
                );
            }
        }
    }

    #[test]
    fn interpolating_kernels_reproduce_samples_at_integer_positions() {
        let input: Vec<f32> = (0..20).map(|i| (i as f32 * 0.37).sin()).collect();
        for kernel in &kernels()[..4] {
            let w = Weights::new(20, 20, |j| j as f64, *kernel, 1.0);
            assert!(w.is_identity(), "{kernel:?}");
            let mut out = vec![0.0; 20];
            w.apply(&input, &mut out);
            assert_eq!(out, input);
        }
    }

    #[test]
    fn bicubic_is_catmull_rom() {
        let k = Kernel::Scaling(Scaling::Bicubic);
        assert_eq!(k.eval(0.0), 1.0);
        assert_eq!(k.eval(1.0), 0.0);
        assert_eq!(k.eval(2.0), 0.0);
        assert!((k.eval(0.5) - 0.5625).abs() < 1e-12);
        assert!((k.eval(1.5) + 0.0625).abs() < 1e-12);
    }

    #[test]
    fn lanczos_is_a_windowed_sinc() {
        let k = Kernel::Scaling(Scaling::Lanczos);
        assert_eq!(k.eval(0.0), 1.0);
        for x in [1.0, 2.0, 3.0, 3.5] {
            assert!(k.eval(x).abs() < 1e-12, "{x}");
        }
        // sinc(½)·sinc(⅙) = (2/π)·(3/π) ≈ 0.608.
        let want = (2.0 / PI) * (libm::sin(PI / 6.0) * 6.0 / PI);
        assert!((k.eval(0.5) - want).abs() < 1e-12);
        // The first negative lobe.
        assert!(k.eval(1.5) < 0.0);
    }

    #[test]
    fn edges_fold_onto_the_edge_sample() {
        let w = Weights::new(10, 1, |_| -0.4, Kernel::Scaling(Scaling::Bicubic), 1.0);
        assert!(w.taps(0).iter().all(|t| t.0 <= 2));
        assert_eq!(w.taps(0)[0].0, 0);
    }

    #[test]
    fn mixing_combines_weights() {
        let a = Weights::new(
            10,
            10,
            |j| j as f64,
            Kernel::Scaling(Scaling::Bilinear),
            1.0,
        );
        let b = Weights::new(
            10,
            10,
            |j| (j + 1) as f64,
            Kernel::Scaling(Scaling::Bilinear),
            1.0,
        );
        let m = Weights::mix(&[(0.5, &a), (0.5, &b)]);
        assert_eq!(m.taps(3), &[(3, 0.5), (4, 0.5)]);
        assert_eq!(m.taps(9), &[(9, 1.0)]);
    }
}
