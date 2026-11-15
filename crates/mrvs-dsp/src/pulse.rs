//! Pulse-shaping filters: Gaussian, raised cosine, and the sine-squared (2T/T) pulses used to
//! band-limit video. All have unity DC gain.

use std::f64::consts::PI;

use crate::fir::Fir;
use crate::math::sinc;

/// The video "T" step for a system bandwidth: T = 1 / (2·bandwidth), e.g. 125 ns for 4 MHz
/// (525/60) and 100 ns for 5 MHz (625/50).
pub fn t_step(bandwidth_hz: f64) -> f64 {
    0.5 / bandwidth_hz
}

/// A raised-cosine transition of unit width centred on 0, for shaping frequency responses: 0 up
/// to x = −½, (1 + sin πx)/2 between, 1 from x = ½.
pub fn cosine_edge(x: f64) -> f64 {
    if x <= -0.5 {
        0.0
    } else if x >= 0.5 {
        1.0
    } else {
        0.5 * (1.0 + libm::sin(PI * x))
    }
}

/// A Gaussian low-pass, −3.01 dB (half power) at `f_3db_hz`.
pub fn gaussian(fs: f64, f_3db_hz: f64) -> Fir {
    let sigma_f = f_3db_hz / libm::sqrt(core::f64::consts::LN_2);
    let sigma_t = fs / (2.0 * PI * sigma_f); // in samples
    let half = libm::ceil(5.0 * sigma_t) as usize;
    let taps: Vec<f64> = (0..=2 * half)
        .map(|n| {
            let t = n as f64 - half as f64;
            libm::exp(-t * t / (2.0 * sigma_t * sigma_t))
        })
        .collect();
    normalised(taps)
}

/// A raised-cosine (Nyquist) low-pass: −6 dB at `f_nyquist_hz`, flat to
/// `(1 − rolloff)·f_nyquist_hz` and zero from `(1 + rolloff)·f_nyquist_hz`. `rolloff` in (0, 1].
pub fn raised_cosine(fs: f64, f_nyquist_hz: f64, rolloff: f64) -> Fir {
    assert!(rolloff > 0.0 && rolloff <= 1.0, "rolloff must be in (0, 1]");
    let t = fs / (2.0 * f_nyquist_hz); // symbol period in samples
    let half = libm::ceil(12.0 * t) as usize;
    let taps: Vec<f64> = (0..=2 * half)
        .map(|n| {
            let x = (n as f64 - half as f64) / t;
            let d = 2.0 * rolloff * x;
            let shape = if (1.0 - d * d).abs() < 1e-9 {
                PI / 4.0 * sinc(1.0 / (2.0 * rolloff)) / sinc(x)
            } else {
                libm::cos(PI * rolloff * x) / (1.0 - d * d)
            };
            sinc(x) * shape
        })
        .collect();
    normalised(taps)
}

/// A sine-squared pulse shaper with half-amplitude duration `had_s` (T or 2T): the impulse
/// response is cos²(πt / 2·HAD) for |t| < HAD. A T pulse is −6 dB at 1/(2T).
pub fn sine_squared(fs: f64, had_s: f64) -> Fir {
    let had = had_s * fs; // in samples
    let half = libm::floor(had) as usize;
    let taps: Vec<f64> = (0..=2 * half)
        .map(|n| {
            let t = n as f64 - half as f64;
            let c = libm::cos(PI * t / (2.0 * had));
            c * c
        })
        .collect();
    normalised(taps)
}

fn normalised(mut taps: Vec<f64>) -> Fir {
    let sum: f64 = taps.iter().sum();
    taps.iter_mut().for_each(|t| *t /= sum);
    Fir::from_taps_f64(&taps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::response::FrequencyResponse;

    const FS: f64 = 54.0e6;

    #[test]
    fn cosine_edges() {
        assert_eq!(
            (cosine_edge(-0.6), cosine_edge(0.0), cosine_edge(0.7)),
            (0.0, 0.5, 1.0)
        );
        assert!((cosine_edge(0.25) + cosine_edge(-0.25) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn gaussian_corner() {
        let g = gaussian(FS, 2.0e6);
        assert!((g.magnitude_db(2.0e6, FS) + 3.0103).abs() < 0.01);
        assert!(g.magnitude_db(1.0, FS).abs() < 1e-6);
    }

    #[test]
    fn raised_cosine_shape() {
        let rc = raised_cosine(FS, 4.0e6, 0.5);
        assert!((rc.magnitude_db(4.0e6, FS) + 6.0206).abs() < 0.1);
        for f in [0.5e6, 1.0e6, 1.9e6] {
            assert!(rc.magnitude_db(f, FS).abs() < 0.1, "{f}");
        }
        assert!(rc.magnitude_db(6.5e6, FS) < -40.0);
    }

    #[test]
    fn t_pulse_is_half_amplitude_at_its_bandwidth() {
        let t = t_step(4.0e6);
        assert!((t - 125e-9).abs() < 1e-15);
        let p = sine_squared(FS * 4.0, t); // fine sampling for an accurate shape
        assert!((p.magnitude_db(4.0e6, FS * 4.0) + 6.0206).abs() < 0.2);
        let p2 = sine_squared(FS * 4.0, 2.0 * t);
        assert!((p2.magnitude_db(2.0e6, FS * 4.0) + 6.0206).abs() < 0.2);
    }
}
