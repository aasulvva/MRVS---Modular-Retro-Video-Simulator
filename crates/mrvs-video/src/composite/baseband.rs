//! Chroma at baseband: modulated chroma and its Hilbert transform to U and V against the exact
//! subcarrier phase, and back. The link errors and the decoder share it.
//!
//! With C = U·sin φ + s·V·cos φ (see [`crate::encode`]), H{C} = −U·cos φ + s·V·sin φ, so
//! U = C·sin φ − H{C}·cos φ and s·V = C·cos φ + H{C}·sin φ, with no low-pass: the analytic
//! signal has no component at 2fsc.

use mrvs_core::standards::ColorSystem;
use mrvs_dsp::math::sin_cos_turns;

/// The subcarrier's (sin φ, cos φ) at every sample of one line.
#[derive(Debug, Clone)]
pub(crate) struct Carrier(Vec<(f32, f32)>);

impl Carrier {
    /// The carrier of absolute line `abs` of a line-locked signal with `spl` samples per line.
    pub(crate) fn for_line(system: ColorSystem, abs: u64, spl: u32) -> Carrier {
        Carrier(
            (0..spl)
                .map(|i| {
                    let turns = system
                        .subcarrier_phase_at(abs, i, spl)
                        .expect("a QAM system");
                    sin_cos_turns(turns as f32)
                })
                .collect(),
        )
    }

    /// The (sin, cos) at each sample.
    pub(crate) fn sin_cos(&self) -> &[(f32, f32)] {
        &self.0
    }
}

/// Modulated chroma `x` and its Hilbert transform `h` to U and `switch`·V (V before the PAL
/// switch is taken out: pass `switch` = 1 to keep it in).
pub(crate) fn to_uv(
    x: &[f32],
    h: &[f32],
    carrier: &Carrier,
    switch: f32,
    u: &mut [f32],
    v: &mut [f32],
) {
    for (i, (s, c)) in carrier.sin_cos().iter().enumerate() {
        u[i] = x[i] * s - h[i] * c;
        v[i] = switch * (x[i] * c + h[i] * s);
    }
}

/// U and V back onto the subcarrier: U·sin φ + `switch`·V·cos φ, into `out`.
pub(crate) fn modulate_uv(u: &[f32], v: &[f32], carrier: &Carrier, switch: f32, out: &mut [f32]) {
    for (i, (s, c)) in carrier.sin_cos().iter().enumerate() {
        out[i] = u[i] * s + switch * v[i] * c;
    }
}

/// Turns the vectors (U, V) by `deg` (from +U towards +V) and scales them by `gain`, in place.
pub(crate) fn rotate(u: &mut [f32], v: &mut [f32], deg: f64, gain: f64) {
    if deg == 0.0 && gain == 1.0 {
        return;
    }
    let (s, c) = libm::sincos(deg.to_radians());
    let (s, c) = ((gain * s) as f32, (gain * c) as f32);
    for (a, b) in u.iter_mut().zip(v.iter_mut()) {
        let (x, y) = (*a, *b);
        *a = x * c - y * s;
        *b = x * s + y * c;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::{modulate, v_switch};
    use mrvs_dsp::fir::FirScratch;
    use mrvs_dsp::hilbert::Hilbert;

    #[test]
    fn round_trip_through_baseband() {
        let fs = 54e6;
        let hilbert = Hilbert::new(fs, 0.5e6, 60.0);
        for system in [ColorSystem::NtscM, ColorSystem::Pal] {
            let spl = 3456;
            let abs = 7;
            let carrier = Carrier::for_line(system, abs, spl);
            let switch = v_switch(system, abs) as f32;
            let (u0, v0) = (0.3f64, -0.2f64);
            let x: Vec<f32> = carrier
                .sin_cos()
                .iter()
                .map(|(s, c)| {
                    modulate(u0, v0, (f64::from(*s), f64::from(*c)), f64::from(switch)) as f32
                })
                .collect();
            let mut h = vec![0.0; x.len()];
            hilbert.apply(&x, &mut h, &mut FirScratch::default());
            let (mut u, mut v) = (vec![0.0; x.len()], vec![0.0; x.len()]);
            to_uv(&x, &h, &carrier, switch, &mut u, &mut v);
            // Away from the ends, U and V come back.
            for i in 500..3000 {
                assert!(
                    (f64::from(u[i]) - u0).abs() < 2e-3,
                    "{system:?} u[{i}] {}",
                    u[i]
                );
                assert!(
                    (f64::from(v[i]) - v0).abs() < 2e-3,
                    "{system:?} v[{i}] {}",
                    v[i]
                );
            }
            let mut back = vec![0.0; x.len()];
            modulate_uv(&u, &v, &carrier, switch, &mut back);
            for i in 500..3000 {
                assert!((back[i] - x[i]).abs() < 3e-3);
            }
            rotate(&mut u, &mut v, 90.0, 2.0);
            assert!((f64::from(u[1000]) - 2.0 * -v0).abs() < 5e-3);
            assert!((f64::from(v[1000]) - 2.0 * u0).abs() < 5e-3);
        }
    }
}
