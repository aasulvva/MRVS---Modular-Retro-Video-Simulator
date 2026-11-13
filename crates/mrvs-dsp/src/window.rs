//! The Kaiser window and Kaiser's design formulas.

use std::f64::consts::PI;

use crate::math::bessel_i0;

/// A Kaiser window of `len` points with shape `beta`.
pub fn kaiser(len: usize, beta: f64) -> Vec<f64> {
    if len == 1 {
        return vec![1.0];
    }
    let norm = bessel_i0(beta);
    (0..len)
        .map(|i| {
            let x = 2.0 * i as f64 / (len - 1) as f64 - 1.0;
            bessel_i0(beta * libm::sqrt((1.0 - x * x).max(0.0))) / norm
        })
        .collect()
}

/// The Kaiser `beta` for a stopband attenuation (and passband ripple) of `atten_db`.
pub fn kaiser_beta(atten_db: f64) -> f64 {
    if atten_db > 50.0 {
        0.1102 * (atten_db - 8.7)
    } else if atten_db >= 21.0 {
        0.5842 * libm::pow(atten_db - 21.0, 0.4) + 0.07886 * (atten_db - 21.0)
    } else {
        0.0
    }
}

/// The odd filter length that reaches `atten_db` with a transition band `transition_hz` wide.
pub fn kaiser_len(atten_db: f64, transition_hz: f64, fs: f64) -> usize {
    let dw = 2.0 * PI * transition_hz / fs;
    let n = libm::ceil((atten_db - 7.95) / (2.285 * dw)).max(1.0) as usize + 1;
    n | 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_shape() {
        let w = kaiser(9, 6.0);
        assert!((w[4] - 1.0).abs() < 1e-15);
        assert!((w[0] - w[8]).abs() < 1e-15);
        assert!(w[0] < 0.02);
        assert_eq!(kaiser_len(60.0, 1.0e6, 54.0e6) % 2, 1);
    }
}
