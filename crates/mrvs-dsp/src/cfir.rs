//! Complex FIR filters for complex baseband (I/Q) signals, whose responses needn't be symmetric
//! about 0 Hz: a vestigial-sideband filter, a receiver's Nyquist slope.
//!
//! The complex taps are held as two real [`Fir`]s, so filtering is four real convolutions (two
//! for a real input) on the FFT path, in "same" mode like [`Fir::apply`].

use rustfft::FftPlannerScalar;

use crate::fir::{Fir, FirScratch};
use crate::response::{Complex, FrequencyResponse};
use crate::window::{kaiser, kaiser_beta};

/// A FIR filter with complex taps.
#[derive(Debug, Clone)]
pub struct ComplexFir {
    re: Fir,
    im: Fir,
}

/// Reusable buffers for [`ComplexFir::apply`]. Keep one per thread.
#[derive(Default)]
pub struct ComplexFirScratch {
    fir: FirScratch,
    a: Vec<f32>,
    b: Vec<f32>,
}

impl ComplexFir {
    /// A filter of `len` taps (odd) designed by frequency sampling: `response(f_hz)` is the
    /// wanted complex response at each frequency from −fs/2 to fs/2, as applied (with the group
    /// delay removed). The impulse response is cut to `len` taps with a Kaiser window for
    /// `atten_db` of sidelobe level, which smooths the response over about
    /// `fs · (atten_db − 8) / (14.4 · len)` Hz.
    pub fn from_response(
        fs: f64,
        len: usize,
        atten_db: f64,
        response: impl Fn(f64) -> Complex<f64>,
    ) -> Self {
        assert!(len % 2 == 1, "an odd length, not {len}");
        let n = (8 * len).next_power_of_two().max(1024);
        let mut spectrum: Vec<Complex<f64>> = (0..n)
            .map(|k| {
                let k = if k < n / 2 {
                    k as f64
                } else {
                    k as f64 - n as f64
                };
                response(k * fs / n as f64)
            })
            .collect();
        FftPlannerScalar::<f64>::new()
            .plan_fft_inverse(n)
            .process(&mut spectrum);
        let m = (len - 1) / 2;
        let w = kaiser(len, kaiser_beta(atten_db));
        let scale = 1.0 / n as f64;
        let tap = |i: usize| spectrum[(i + n - m) % n] * (w[i] * scale);
        let (re, im): (Vec<f64>, Vec<f64>) = (0..len).map(|i| (tap(i).re, tap(i).im)).unzip();
        ComplexFir {
            re: Fir::from_taps_f64(&re),
            im: Fir::from_taps_f64(&im),
        }
    }

    /// The real and imaginary parts of the taps.
    pub fn parts(&self) -> (&Fir, &Fir) {
        (&self.re, &self.im)
    }

    pub fn len(&self) -> usize {
        self.re.taps().len()
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    /// The delay removed in "same" mode, in samples.
    pub fn delay(&self) -> usize {
        self.re.delay()
    }

    /// Filters the complex signal `(i, q)` into `(out_i, out_q)` (all the same length) in "same"
    /// mode.
    pub fn apply(
        &self,
        (i, q): (&[f32], &[f32]),
        (out_i, out_q): (&mut [f32], &mut [f32]),
        scratch: &mut ComplexFirScratch,
    ) {
        assert_eq!(i.len(), q.len(), "I and Q lengths differ");
        let s = scratch;
        s.a.resize(i.len(), 0.0);
        s.b.resize(i.len(), 0.0);
        // (hr + j·hi)(i + j·q) = (hr·i − hi·q) + j(hr·q + hi·i)
        self.re.apply(i, &mut s.a, &mut s.fir);
        self.im.apply(q, &mut s.b, &mut s.fir);
        for ((o, a), b) in out_i.iter_mut().zip(&s.a).zip(&s.b) {
            *o = a - b;
        }
        self.re.apply(q, &mut s.a, &mut s.fir);
        self.im.apply(i, &mut s.b, &mut s.fir);
        for ((o, a), b) in out_q.iter_mut().zip(&s.a).zip(&s.b) {
            *o = a + b;
        }
    }

    /// Filters a real signal (Q = 0): two convolutions.
    pub fn apply_real(
        &self,
        x: &[f32],
        (out_i, out_q): (&mut [f32], &mut [f32]),
        scratch: &mut ComplexFirScratch,
    ) {
        self.re.apply(x, out_i, &mut scratch.fir);
        self.im.apply(x, out_q, &mut scratch.fir);
    }
}

impl FrequencyResponse for ComplexFir {
    fn response(&self, f_hz: f64, fs: f64) -> Complex<f64> {
        self.re.response(f_hz, fs) + Complex::new(0.0, 1.0) * self.im.response(f_hz, fs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{db, sin_cos_turns};
    use crate::pulse::cosine_edge;

    const FS: f64 = 27.0e6;

    /// A vestigial-sideband shape: −0.75 to 4.2 MHz with 0.5 MHz raised-cosine edges outside.
    fn vsb(f: f64) -> f64 {
        let lower = cosine_edge((f + 1.0e6) / 0.5e6);
        let upper = cosine_edge((4.45e6 - f) / 0.5e6);
        lower * upper
    }

    fn design() -> ComplexFir {
        ComplexFir::from_response(FS, 401, 60.0, |f| Complex::new(vsb(f), 0.0))
    }

    #[test]
    fn matches_an_asymmetric_response() {
        let fir = design();
        for f in [-0.7e6, -0.3e6, 0.0, 1.0e6, 3.0e6, 4.15e6] {
            let got = fir.response(f, FS);
            assert!(db(got.norm()).abs() < 0.1, "{f}: {got}");
            assert!(got.im.abs() < 0.01, "{f}: {got}");
        }
        for f in [-6.0e6, -3.0e6, -1.35e6, 4.85e6, 6.0e6, 10.0e6] {
            assert!(fir.magnitude_db(f, FS) < -40.0, "{f}");
        }
        // Half way down the edges.
        assert!((fir.response(-1.0e6, FS).norm() - 0.5).abs() < 0.01);
        assert!((fir.response(4.45e6, FS).norm() - 0.5).abs() < 0.01);
    }

    #[test]
    fn filters_complex_tones_by_their_sign() {
        let fir = design();
        let mut scratch = ComplexFirScratch::default();
        let len = 4000;
        for (f, want) in [(2.0e6, 1.0), (-2.0e6, 0.0), (-0.5e6, 1.0), (5.5e6, 0.0)] {
            let (s, c): (Vec<f32>, Vec<f32>) = (0..len)
                .map(|n| sin_cos_turns((f / FS * n as f64).rem_euclid(1.0) as f32))
                .unzip();
            let (mut oi, mut oq) = (vec![0.0; len], vec![0.0; len]);
            fir.apply((&c, &s), (&mut oi, &mut oq), &mut scratch);
            for n in 1000..3000 {
                let mag = (oi[n].powi(2) + oq[n].powi(2)).sqrt();
                assert!((f64::from(mag) - want).abs() < 0.01, "{f} {n}: {mag}");
            }
        }
    }

    #[test]
    fn real_input_and_symmetric_responses() {
        let fir = design();
        let mut scratch = ComplexFirScratch::default();
        let x: Vec<f32> = (0..3000)
            .map(|i| ((i * 7919) % 101) as f32 / 101.0)
            .collect();
        let zero = vec![0.0; x.len()];
        let (mut ai, mut aq) = (vec![0.0; x.len()], vec![0.0; x.len()]);
        let (mut bi, mut bq) = (ai.clone(), aq.clone());
        fir.apply((&x, &zero), (&mut ai, &mut aq), &mut scratch);
        fir.apply_real(&x, (&mut bi, &mut bq), &mut scratch);
        assert_eq!((ai, aq), (bi, bq));
        // A Hermitian response (a real filter's) has no imaginary taps.
        let sym = ComplexFir::from_response(FS, 201, 60.0, |f| {
            Complex::new(cosine_edge((3.0e6 - f.abs()) / 1.0e6), 0.0)
        });
        assert!(sym.parts().1.taps().iter().all(|t| t.abs() < 1e-7));
        assert_eq!(sym.delay(), 100);
    }
}
