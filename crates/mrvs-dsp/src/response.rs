//! Frequency responses: designed (analytic) and measured.

use std::f64::consts::PI;

pub use realfft::num_complex::Complex;

/// A filter whose frequency response can be evaluated.
pub trait FrequencyResponse {
    /// The complex response at `f_hz` for sample rate `fs`, as the filter is applied (for FIRs in
    /// "same" mode, with the group delay removed).
    fn response(&self, f_hz: f64, fs: f64) -> Complex<f64>;

    /// The magnitude response in dB.
    fn magnitude_db(&self, f_hz: f64, fs: f64) -> f64 {
        crate::math::db(self.response(f_hz, fs).norm())
    }
}

/// e^{-jω}
pub(crate) fn unit(f_hz: f64, fs: f64, k: f64) -> Complex<f64> {
    let w = 2.0 * PI * f_hz / fs * k;
    Complex::new(libm::cos(w), -libm::sin(w))
}

/// Measures the complex gain of `process` at `freq_hz` by driving it with a cosine of `len`
/// samples and fitting a sinusoid to the middle half of the output. Works for any linear,
/// time-invariant process, whatever its delay; `freq_hz` must be away from 0 and fs/2.
pub fn measure(
    fs: f64,
    freq_hz: f64,
    len: usize,
    mut process: impl FnMut(&[f32], &mut [f32]),
) -> Complex<f64> {
    let w = 2.0 * PI * freq_hz / fs;
    let input: Vec<f32> = (0..len).map(|n| libm::cos(w * n as f64) as f32).collect();
    let mut output = vec![0.0f32; len];
    process(&input, &mut output);
    // Least squares: y[n] ≈ a cos(ωn) + b sin(ωn).
    let (mut cc, mut ss, mut cs, mut yc, mut ys) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (n, y) in output.iter().enumerate().take(3 * len / 4).skip(len / 4) {
        let (c, s) = (libm::cos(w * n as f64), libm::sin(w * n as f64));
        let y = f64::from(*y);
        cc += c * c;
        ss += s * s;
        cs += c * s;
        yc += y * c;
        ys += y * s;
    }
    let det = cc * ss - cs * cs;
    let a = (yc * ss - ys * cs) / det;
    let b = (ys * cc - yc * cs) / det;
    // a cos + b sin = Re((a − jb) e^{jωn})
    Complex::new(a, -b)
}

/// Signal-to-noise ratio in dB of `test` against `reference` over `range`.
pub fn snr_db(reference: &[f32], test: &[f32], range: std::ops::Range<usize>) -> f64 {
    let (mut sig, mut err) = (0.0f64, 0.0f64);
    for i in range {
        let (r, t) = (f64::from(reference[i]), f64::from(test[i]));
        sig += r * r;
        err += (t - r) * (t - r);
    }
    10.0 * libm::log10(sig / err.max(1e-300))
}
