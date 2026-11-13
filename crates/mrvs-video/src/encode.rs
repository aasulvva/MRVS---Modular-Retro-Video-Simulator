//! The ideal composite encoder: exact quadrature modulation of U and V on the subcarrier, with
//! no filtering. Test signals use it directly; the realistic encoder (bandwidths, errors) builds
//! on it and is measured against it.
//!
//! `C = U·sin(2πφ) + s·V·cos(2πφ)`, where φ is the subcarrier phase in turns from
//! [`ColorSystem::subcarrier_phase_at`] and `s` is ±1: PAL inverts V on alternate lines, NTSC
//! never does. A vector at angle θ (from +U towards +V) is `A·sin(2πφ + θ)`.

use mrvs_core::standards::{BurstPhase, ColorSystem};

/// The PAL V-switch for a line counted from the start of the stream: +1 on even lines, −1 on
/// odd ones. Always +1 for NTSC.
pub fn v_switch(system: ColorSystem, absolute_line: u64) -> f64 {
    match system {
        ColorSystem::Pal | ColorSystem::PalM | ColorSystem::PalN => {
            if absolute_line % 2 == 0 {
                1.0
            } else {
                -1.0
            }
        }
        _ => 1.0,
    }
}

/// The burst's angle in degrees on a line (180° for NTSC; 135° on PAL lines with +V, 225° with
/// −V). `None` for SECAM.
pub fn burst_angle_deg(system: ColorSystem, absolute_line: u64) -> Option<f64> {
    Some(match system.burst()?.phase {
        BurstPhase::Fixed(angle) => angle,
        BurstPhase::Swinging { base, swing } => base - v_switch(system, absolute_line) * swing,
    })
}

/// The modulated chroma for `u`, `v` at subcarrier phase `phase` (turns), given
/// `(sin 2πφ, cos 2πφ)`.
#[inline]
pub fn modulate(u: f64, v: f64, sin_cos: (f64, f64), switch: f64) -> f64 {
    u * sin_cos.0 + switch * v * sin_cos.1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pal_burst_swings() {
        assert_eq!(burst_angle_deg(ColorSystem::Pal, 0), Some(135.0));
        assert_eq!(burst_angle_deg(ColorSystem::Pal, 1), Some(225.0));
        assert_eq!(burst_angle_deg(ColorSystem::NtscM, 1), Some(180.0));
        assert_eq!(burst_angle_deg(ColorSystem::Secam, 0), None);
        assert_eq!(v_switch(ColorSystem::NtscJ, 3), 1.0);
    }

    #[test]
    fn vector_angle() {
        // A vector at θ is U = cos θ, V = sin θ: A sin(φ + θ).
        let theta = 1.0_f64;
        for phi in [0.0, 0.3, 2.0] {
            let (s, c) = (libm::sin(phi), libm::cos(phi));
            let c_out = modulate(libm::cos(theta), libm::sin(theta), (s, c), 1.0);
            assert!((c_out - libm::sin(phi + theta)).abs() < 1e-12);
        }
    }
}
