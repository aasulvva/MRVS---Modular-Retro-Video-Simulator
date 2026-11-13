//! Exact rational numbers for frame rates, field rates and pixel aspect ratios.

use std::fmt;

/// A reduced fraction with a positive denominator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rational {
    num: i64,
    den: i64,
}

impl Rational {
    /// 30000/1001 (≈29.97).
    pub const NTSC_FRAME: Rational = Rational {
        num: 30000,
        den: 1001,
    };
    /// 60000/1001 (≈59.94).
    pub const NTSC_FIELD: Rational = Rational {
        num: 60000,
        den: 1001,
    };
    /// 24000/1001 (≈23.976).
    pub const NTSC_FILM: Rational = Rational {
        num: 24000,
        den: 1001,
    };
    /// 1/1.
    pub const ONE: Rational = Rational { num: 1, den: 1 };

    /// Creates `num/den`, reduced. Panics if `den` is zero.
    pub const fn new(num: i64, den: i64) -> Self {
        assert!(den != 0, "Rational denominator must not be zero");
        let g = gcd(num.unsigned_abs(), den.unsigned_abs()) as i64;
        let g = if g == 0 { 1 } else { g };
        let sign = if den < 0 { -1 } else { 1 };
        Rational {
            num: sign * num / g,
            den: sign * den / g,
        }
    }

    /// A whole number.
    pub const fn integer(n: i64) -> Self {
        Rational { num: n, den: 1 }
    }

    pub const fn num(self) -> i64 {
        self.num
    }

    pub const fn den(self) -> i64 {
        self.den
    }

    pub fn to_f64(self) -> f64 {
        self.num as f64 / self.den as f64
    }

    /// The reciprocal. Panics if the value is zero.
    pub const fn recip(self) -> Self {
        Rational::new(self.den, self.num)
    }

    pub const fn mul(self, other: Rational) -> Self {
        Rational::new(self.num * other.num, self.den * other.den)
    }

    pub const fn div(self, other: Rational) -> Self {
        Rational::new(self.num * other.den, self.den * other.num)
    }
}

const fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

impl fmt::Display for Rational {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.den == 1 {
            write!(f, "{}", self.num)
        } else {
            write!(f, "{}/{}", self.num, self.den)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduces_and_normalises_sign() {
        assert_eq!(Rational::new(60000, 2002), Rational::new(30000, 1001));
        assert_eq!(Rational::new(4, -6), Rational::new(-2, 3));
        assert_eq!(Rational::new(0, 5), Rational::new(0, 1));
    }

    #[test]
    fn arithmetic_and_display() {
        assert_eq!(
            Rational::NTSC_FRAME.mul(Rational::integer(2)),
            Rational::NTSC_FIELD
        );
        assert_eq!(
            Rational::NTSC_FIELD.div(Rational::integer(2)),
            Rational::NTSC_FRAME
        );
        assert_eq!(Rational::new(10, 11).recip(), Rational::new(11, 10));
        assert_eq!(Rational::NTSC_FRAME.to_string(), "30000/1001");
        assert_eq!(Rational::integer(25).to_string(), "25");
        assert!((Rational::NTSC_FIELD.to_f64() - 59.94006).abs() < 1e-5);
    }
}
