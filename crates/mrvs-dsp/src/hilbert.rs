//! The Hilbert transformer and the analytic signal.

use std::f64::consts::PI;

use crate::fir::{Fir, FirScratch};
use crate::window::{kaiser, kaiser_beta, kaiser_len};

/// A FIR Hilbert transformer (type III: odd length, zero even taps): H(f) = −j for
/// `transition_hz` < f < fs/2 − `transition_hz`, so cos becomes sin.
#[derive(Debug, Clone)]
pub struct Hilbert {
    fir: Fir,
}

impl Hilbert {
    pub fn new(fs: f64, transition_hz: f64, atten_db: f64) -> Self {
        // The transition band runs from −transition to +transition around DC (and Nyquist).
        let len = kaiser_len(atten_db, 2.0 * transition_hz, fs);
        // Length 2M + 1 with M odd, so the outermost taps are non-zero.
        let m = {
            let m = (len - 1) / 2;
            if m.is_multiple_of(2) { m + 1 } else { m }
        };
        let w = kaiser(2 * m + 1, kaiser_beta(atten_db));
        let taps: Vec<f64> = (0..=2 * m)
            .map(|i| {
                let n = i as i64 - m as i64;
                if n % 2 == 0 {
                    0.0
                } else {
                    2.0 / (PI * n as f64) * w[i]
                }
            })
            .collect();
        Hilbert {
            fir: Fir::from_taps_f64(&taps),
        }
    }

    pub fn fir(&self) -> &Fir {
        &self.fir
    }

    /// The Hilbert transform of `input`, aligned with it.
    pub fn apply(&self, input: &[f32], output: &mut [f32], scratch: &mut FirScratch) {
        self.fir.apply(input, output, scratch);
    }

    /// The analytic signal re + j·im of `input` (re is the input itself).
    pub fn analytic(
        &self,
        input: &[f32],
        re: &mut [f32],
        im: &mut [f32],
        scratch: &mut FirScratch,
    ) {
        re.copy_from_slice(input);
        self.fir.apply(input, im, scratch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::response::{FrequencyResponse, measure};

    const FS: f64 = 54.0e6;

    #[test]
    fn quarter_turn_in_band() {
        let h = Hilbert::new(FS, 1.0e6, 80.0);
        for f in [2.0e6, 3.58e6, 8.0e6, 20.0e6] {
            let r = h.fir().response(f, FS);
            assert!((r.norm() - 1.0).abs() < 1e-3, "{f}: {}", r.norm());
            let phase = libm::atan2(r.im, r.re).to_degrees();
            assert!((phase + 90.0).abs() < 0.1, "{f}: {phase}");
            let m = measure(FS, f, 20_000, |i, o| {
                h.apply(i, o, &mut FirScratch::default())
            });
            assert!((m - r).norm() < 1e-4, "{f}");
        }
    }

    #[test]
    fn analytic_signal_of_a_cosine() {
        let h = Hilbert::new(FS, 1.0e6, 80.0);
        let w = 2.0 * PI * 3.0e6 / FS;
        let x: Vec<f32> = (0..5000).map(|n| libm::cos(w * n as f64) as f32).collect();
        let (mut re, mut im) = (vec![0.0; 5000], vec![0.0; 5000]);
        h.analytic(&x, &mut re, &mut im, &mut FirScratch::default());
        for n in 500..4500 {
            assert!((im[n] - libm::sin(w * n as f64) as f32).abs() < 1e-3);
            let mag = (re[n] * re[n] + im[n] * im[n]).sqrt();
            assert!((mag - 1.0).abs() < 1e-3);
        }
    }
}
