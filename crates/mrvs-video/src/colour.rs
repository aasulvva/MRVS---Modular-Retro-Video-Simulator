//! Colour maths: R'G'B' ↔ Y'PbPr (BT.601 / BT.709) and the U/V and I/Q colour-difference
//! signals that composite systems modulate (BT.470, BT.1700, SMPTE 170M).
//!
//! Values are signal-normalised: Y' and R'G'B' run from 0 (black) to 1 (white), Pb and Pr from
//! −0.5 to +0.5. U, V, I and Q are in the same units as Y', so a composite signal is
//! `Y' + U·sin(ωt) + V·cos(ωt)` scaled by the white-minus-black voltage.

use mrvs_core::signal::Colorimetry;

/// A Y'PbPr matrix, from its luma coefficients.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matrix {
    pub kr: f64,
    pub kb: f64,
}

impl Matrix {
    /// BT.601: the matrix of every composite system.
    pub const BT601: Matrix = Matrix {
        kr: 0.299,
        kb: 0.114,
    };
    pub const BT709: Matrix = Matrix {
        kr: 0.2126,
        kb: 0.0722,
    };

    pub const fn of(colorimetry: Colorimetry) -> Matrix {
        let (kr, kb) = colorimetry.luma_coefficients();
        Matrix { kr, kb }
    }

    /// R'G'B' → Y'PbPr.
    pub fn to_ypbpr(self, [r, g, b]: [f64; 3]) -> [f64; 3] {
        let y = self.kr * r + (1.0 - self.kr - self.kb) * g + self.kb * b;
        [
            y,
            (b - y) / (2.0 * (1.0 - self.kb)),
            (r - y) / (2.0 * (1.0 - self.kr)),
        ]
    }

    /// Y'PbPr → R'G'B'.
    pub fn to_rgb(self, [y, pb, pr]: [f64; 3]) -> [f64; 3] {
        let r = y + 2.0 * (1.0 - self.kr) * pr;
        let b = y + 2.0 * (1.0 - self.kb) * pb;
        let g = (y - self.kr * r - self.kb * b) / (1.0 - self.kr - self.kb);
        [r, g, b]
    }
}

/// The BT.709 (and BT.601) opto-electronic transfer function: scene light (0–1) to signal
/// (0–1). Odd about 0, so out-of-range values pass through.
pub fn oetf(l: f64) -> f64 {
    let a = l.abs();
    let v = if a < 0.018 {
        4.5 * a
    } else {
        1.099 * libm::pow(a, 0.45) - 0.099
    };
    v.copysign(l)
}

/// The inverse of [`oetf`]: signal back to scene light.
pub fn inverse_oetf(v: f64) -> f64 {
    let a = v.abs();
    let l = if a < 0.081 {
        a / 4.5
    } else {
        libm::pow((a + 0.099) / 1.099, 1.0 / 0.45)
    };
    l.copysign(v)
}

/// How a black-and-white picture is made from a colour one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Monochrome {
    /// Y' from R'G'B' with the raster's luma coefficients: a colour signal with its chroma taken
    /// away.
    Luma,
    /// A spectral response: weights on the scene's linear-light R, G and B (summing to 1), as a
    /// pickup tube or a film emulsion saw it, then gamma-corrected again.
    Spectral([f64; 3]),
}

impl Monochrome {
    /// Orthochromatic: blind to red, as early tubes and film were (approximate).
    pub const ORTHOCHROMATIC: [f64; 3] = [0.0, 0.5, 0.5];
    /// Panchromatic: all colours, with more blue and less green than the eye (approximate).
    pub const PANCHROMATIC: [f64; 3] = [0.30, 0.45, 0.25];

    /// A spectral response from weights on R, G and B, scaled to sum to 1 so white stays white.
    pub fn spectral(weights: [f64; 3]) -> Result<Monochrome, String> {
        let sum: f64 = weights.iter().sum();
        if weights.iter().any(|w| !w.is_finite() || *w < 0.0) || sum <= 0.0 {
            return Err(format!(
                "B/W weights must be zero or more, and not all zero (got {weights:?})"
            ));
        }
        Ok(Monochrome::Spectral(weights.map(|w| w / sum)))
    }

    /// The B/W signal (0 black, 1 white) of R'G'B' `rgb`, with luma coefficients `matrix`.
    pub fn luma(self, rgb: [f64; 3], matrix: Matrix) -> f64 {
        match self {
            Monochrome::Luma => matrix.to_ypbpr(rgb)[0],
            Monochrome::Spectral(w) => oetf(
                w[0] * inverse_oetf(rgb[0])
                    + w[1] * inverse_oetf(rgb[1])
                    + w[2] * inverse_oetf(rgb[2]),
            ),
        }
    }
}

/// U = 0.492111 (B' − Y') (SMPTE 170M; BT.470 rounds it to 0.493).
pub const U_SCALE: f64 = 0.492_111;
/// V = 0.877283 (R' − Y').
pub const V_SCALE: f64 = 0.877_283;
/// The I axis is 33° beyond +V from +U (123°), and Q is at 33°.
pub const IQ_ROTATION_DEG: f64 = 33.0;

/// BT.601 Pb/Pr → U/V.
pub fn pbpr_to_uv(pb: f64, pr: f64) -> (f64, f64) {
    let m = Matrix::BT601;
    (
        U_SCALE * 2.0 * (1.0 - m.kb) * pb,
        V_SCALE * 2.0 * (1.0 - m.kr) * pr,
    )
}

/// U/V → BT.601 Pb/Pr.
pub fn uv_to_pbpr(u: f64, v: f64) -> (f64, f64) {
    let m = Matrix::BT601;
    (
        u / (U_SCALE * 2.0 * (1.0 - m.kb)),
        v / (V_SCALE * 2.0 * (1.0 - m.kr)),
    )
}

/// I/Q → U/V.
pub fn iq_to_uv(i: f64, q: f64) -> (f64, f64) {
    let a = IQ_ROTATION_DEG.to_radians();
    let (s, c) = (libm::sin(a), libm::cos(a));
    (q * c - i * s, q * s + i * c)
}

/// U/V → I/Q (the inverse of [`iq_to_uv`]).
pub fn uv_to_iq(u: f64, v: f64) -> (f64, f64) {
    let a = IQ_ROTATION_DEG.to_radians();
    let (s, c) = (libm::sin(a), libm::cos(a));
    (v * c - u * s, u * c + v * s)
}

/// A colour vector of amplitude `amplitude` at `angle_deg` on the U/V plane (0° = +U, 90° = +V),
/// as BT.601 R'G'B' with luma `y`.
pub fn uv_vector_rgb(y: f64, amplitude: f64, angle_deg: f64) -> [f64; 3] {
    let a = angle_deg.to_radians();
    let (pb, pr) = uv_to_pbpr(amplitude * libm::cos(a), amplitude * libm::sin(a));
    Matrix::BT601.to_rgb([y, pb, pr])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() < tol
    }

    #[test]
    fn matrices_round_trip_and_hit_known_values() {
        for m in [Matrix::BT601, Matrix::BT709] {
            for rgb in [[1.0, 0.0, 0.0], [0.2, 0.7, 0.4], [0.75, 0.75, 0.0]] {
                let back = m.to_rgb(m.to_ypbpr(rgb));
                assert!(rgb.iter().zip(back).all(|(a, b)| close(*a, b, 1e-12)));
            }
            let [y, pb, pr] = m.to_ypbpr([1.0, 1.0, 1.0]);
            assert!(close(y, 1.0, 1e-12) && close(pb, 0.0, 1e-12) && close(pr, 0.0, 1e-12));
            let [_, pb, _] = m.to_ypbpr([0.0, 0.0, 1.0]);
            assert!(close(pb, 0.5, 1e-12));
        }
    }

    #[test]
    fn composite_bar_amplitudes() {
        // 75% yellow: Y' = 0.6645 and chroma 0.3355 of white − black, which is 62 IRE p-p of
        // NTSC's 92.5 IRE (SMPTE 170M).
        let [y, pb, pr] = Matrix::BT601.to_ypbpr([0.75, 0.75, 0.0]);
        let (u, v) = pbpr_to_uv(pb, pr);
        assert!(close(y, 0.6645, 1e-9));
        assert!(close((u * u + v * v).sqrt(), 0.3355, 5e-4));
        assert!(close(2.0 * (u * u + v * v).sqrt() * 92.5, 62.0, 0.2));
        // Its phase is 167.1° (SMPTE 170M).
        assert!(close(libm::atan2(v, u).to_degrees(), 167.1, 0.1));
        // I/Q axes, both ways.
        let (i, q) = uv_to_iq(0.3, -0.2);
        let (u, v) = iq_to_uv(i, q);
        assert!(close(u, 0.3, 1e-12) && close(v, -0.2, 1e-12));
        let (u, v) = iq_to_uv(1.0, 0.0);
        assert!(close(libm::atan2(v, u).to_degrees(), 123.0, 1e-9));
        let rgb = uv_vector_rgb(0.0, 0.2, 303.0);
        let [y, pb, pr] = Matrix::BT601.to_ypbpr(rgb);
        let (u, v) = pbpr_to_uv(pb, pr);
        assert!(close(y, 0.0, 1e-12) && close(libm::atan2(v, u).to_degrees(), -57.0, 1e-9));
    }

    #[test]
    fn oetf_round_trip() {
        for l in [-0.2, 0.0, 0.01, 0.018, 0.1, 0.5, 1.0, 1.1] {
            assert!(close(inverse_oetf(oetf(l)), l, 1e-12), "{l}");
        }
        assert!(close(oetf(1.0), 1.0, 1e-12));
        // The two pieces meet (to the standard's rounding).
        assert!(close(
            4.5 * 0.018,
            1.099 * libm::pow(0.018, 0.45) - 0.099,
            1e-3
        ));
    }

    #[test]
    fn monochrome() {
        let m = Matrix::BT601;
        let red = [1.0, 0.0, 0.0];
        let blue = [0.0, 0.0, 1.0];
        // Luma is Y' itself.
        assert!(close(Monochrome::Luma.luma(red, m), 0.299, 1e-12));
        let ortho = Monochrome::spectral(Monochrome::ORTHOCHROMATIC).unwrap();
        let pan = Monochrome::spectral(Monochrome::PANCHROMATIC).unwrap();
        for mono in [Monochrome::Luma, ortho, pan] {
            assert!(
                close(mono.luma([1.0; 3], m), 1.0, 1e-12),
                "white stays white"
            );
            assert!(
                close(mono.luma([0.0; 3], m), 0.0, 1e-12),
                "black stays black"
            );
            assert!(close(mono.luma([0.4; 3], m), 0.4, 1e-12), "greys stay");
        }
        // Orthochromatic: red goes black, blue is lighter than on luma.
        assert_eq!(ortho.luma(red, m), 0.0);
        assert!(ortho.luma(blue, m) > Monochrome::Luma.luma(blue, m));
        // Weights are normalised; negative or all-zero ones are refused.
        assert_eq!(
            Monochrome::spectral([2.0, 1.0, 1.0]),
            Ok(Monochrome::Spectral([0.5, 0.25, 0.25]))
        );
        assert!(Monochrome::spectral([0.0; 3]).is_err());
        assert!(Monochrome::spectral([1.0, -0.1, 0.0]).is_err());
    }
}
