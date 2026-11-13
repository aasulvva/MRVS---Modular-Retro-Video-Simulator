//! Deterministic maths.
//!
//! The standard library's `sin`, `exp`, `atan2` and friends call the platform's maths library,
//! whose last-bit results differ between, for example, glibc and MSVC. MRVS promises the same
//! output on every machine, so:
//! - filter design uses `f64` and the pure-Rust `libm` crate;
//! - per-sample code uses the polynomial approximations here, which only use `+`, `−`, `×` and
//!   exact rounding operations, and so give the same result everywhere (and vectorise).

use std::f64::consts::PI;

/// sin(2πt) and cos(2πt) for `t` in turns. Absolute error below 1.5e-7 for any `t`.
#[inline]
pub fn sin_cos_turns(t: f32) -> (f32, f32) {
    // Reduce to the nearest quarter turn: t = q/4 + r with |r| <= 1/8.
    let q = (t * 4.0).round_ties_even();
    let r = t - q * 0.25;
    let (s, c) = sin_cos_octant(r);
    match (q as i64).rem_euclid(4) {
        0 => (s, c),
        1 => (c, -s),
        2 => (-s, -c),
        _ => (-c, s),
    }
}

/// sin(2πr) and cos(2πr) for |r| <= 1/8 turn (|angle| <= π/4).
#[inline]
fn sin_cos_octant(r: f32) -> (f32, f32) {
    let a = r * std::f32::consts::TAU;
    let a2 = a * a;
    // Taylor series to a^9 / a^10: truncation error < 3e-9 on |a| <= π/4.
    let s = a
        * (1.0
            + a2 * (-1.0 / 6.0
                + a2 * (1.0 / 120.0 + a2 * (-1.0 / 5040.0 + a2 * (1.0 / 362_880.0)))));
    let c = 1.0
        + a2 * (-0.5
            + a2 * (1.0 / 24.0
                + a2 * (-1.0 / 720.0 + a2 * (1.0 / 40_320.0 + a2 * (-1.0 / 3_628_800.0)))));
    (s, c)
}

/// The angle of (x, y) in radians, in (−π, π]. Absolute error below 3e-7 (about one `f32` ulp of
/// π). `atan2(0, 0)` is 0.
#[inline]
pub fn atan2(y: f32, x: f32) -> f32 {
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};
    let (ax, ay) = (x.abs(), y.abs());
    let (num, den) = if ay > ax { (ax, ay) } else { (ay, ax) };
    if den == 0.0 {
        return 0.0;
    }
    let z = num / den; // in [0, 1]
    // atan(z) = π/4 + atan((z − 1)/(z + 1)) moves z > tan(π/8) into |u| <= tan(π/8).
    const TAN_PI_8: f32 = 0.414_213_57;
    let (base, u) = if z > TAN_PI_8 {
        (FRAC_PI_4, (z - 1.0) / (z + 1.0))
    } else {
        (0.0, z)
    };
    let u2 = u * u;
    // Taylor series to u^17: truncation error < 2e-8 for |u| <= tan(π/8).
    let p = u
        * (1.0
            + u2 * (-1.0 / 3.0
                + u2 * (1.0 / 5.0
                    + u2 * (-1.0 / 7.0
                        + u2 * (1.0 / 9.0
                            + u2 * (-1.0 / 11.0
                                + u2 * (1.0 / 13.0 + u2 * (-1.0 / 15.0 + u2 * (1.0 / 17.0)))))))));
    let mut a = base + p;
    if ay > ax {
        a = FRAC_PI_2 - a;
    }
    if x < 0.0 {
        a = PI - a;
    }
    if y < 0.0 { -a } else { a }
}

/// Amplitude ratio to decibels.
pub fn db(ratio: f64) -> f64 {
    20.0 * libm::log10(ratio)
}

/// Decibels to amplitude ratio.
pub fn from_db(db: f64) -> f64 {
    libm::pow(10.0, db / 20.0)
}

/// sin(πx)/(πx), with sinc(0) = 1.
pub fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        1.0
    } else {
        libm::sin(PI * x) / (PI * x)
    }
}

/// The modified Bessel function of the first kind, order 0 (for the Kaiser window).
pub fn bessel_i0(x: f64) -> f64 {
    let half = x / 2.0;
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    loop {
        term *= (half / k) * (half / k);
        sum += term;
        if term < sum * 1e-17 {
            return sum;
        }
        k += 1.0;
    }
}

/// FNV-1a over the bits of `samples` (for golden-output tests).
pub fn checksum(samples: &[f32]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for v in samples {
        for b in v.to_bits().to_le_bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sin_cos_error_is_tiny() {
        let mut worst: f64 = 0.0;
        for i in -40_000..=40_000 {
            let t = i as f32 / 10_000.0 + 0.000_037;
            let (s, c) = sin_cos_turns(t);
            let a = 2.0 * PI * f64::from(t);
            worst = worst
                .max((f64::from(s) - libm::sin(a)).abs())
                .max((f64::from(c) - libm::cos(a)).abs());
        }
        assert!(worst < 1.5e-7, "{worst}");
    }

    #[test]
    fn atan2_error_is_tiny() {
        let mut worst: f64 = 0.0;
        for i in 0..20_000 {
            let a = -PI + 2.0 * PI * (i as f64 + 0.5) / 20_000.0;
            for r in [1e-3, 1.0, 7.5e4] {
                let (y, x) = ((r * libm::sin(a)) as f32, (r * libm::cos(a)) as f32);
                let want = libm::atan2(f64::from(y), f64::from(x));
                worst = worst.max((f64::from(atan2(y, x)) - want).abs());
            }
        }
        assert!(worst < 3e-7, "{worst}");
        assert_eq!(atan2(0.0, 0.0), 0.0);
        assert_eq!(atan2(0.0, -1.0), std::f32::consts::PI);
    }

    #[test]
    fn bessel_and_db() {
        assert!((bessel_i0(0.0) - 1.0).abs() < 1e-15);
        // I0(5) = 27.239871823604442
        assert!((bessel_i0(5.0) - 27.239_871_823_604_442).abs() < 1e-12);
        assert!((db(from_db(-6.0)) + 6.0).abs() < 1e-12);
    }
}
