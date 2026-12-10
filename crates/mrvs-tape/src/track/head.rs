//! The video heads and the tape speeds: the losses a head reads a track through, and the
//! playback equaliser that undoes them.

use mrvs_dsp::fir::Fir;
use mrvs_dsp::math::{from_db, sinc};

/// The equaliser's taps, and its stopband, dB.
const EQ_TAPS: usize = 255;
const EQ_ATTEN_DB: f64 = 60.0;

/// The video heads.
#[derive(Debug, Clone, PartialEq)]
pub struct HeadModel {
    /// Gap length, µm (gap loss sinc(g·f/v)).
    pub gap_um: f64,
    /// Head-to-tape spacing, µm (spacing loss e^(−2π·d·f/v), 54.6·d/λ dB).
    pub spacing_um: f64,
    /// Azimuth either side of the track's normal, degrees.
    pub azimuth_deg: f64,
    /// The playback equaliser's largest boost, dB.
    pub eq_max_db: f64,
    /// How much worn-out heads (`head_wear` 1) lengthen the gap and the spacing, against VHS's
    /// 0.15 and 0.25 µm: formats with shorter wavelengths scale it down so wear looks alike.
    pub wear_scale: f64,
}

/// A tape speed.
#[derive(Debug, Clone, PartialEq)]
pub struct Speed {
    pub id: &'static str,
    pub name: &'static str,
    /// Linear tape speed, mm/s.
    pub tape_mm_s: f64,
    /// Video track width, µm (the pitch, with no guard band).
    pub track_um: f64,
    /// The unrecorded guard band between neighbouring tracks, µm (U-matic's; 0 on the
    /// azimuth formats, whose tracks touch).
    pub guard_um: f64,
    /// How far the playing head reaches over the neighbouring track, µm: the crosstalk's
    /// width, and its level as a fraction of the track.
    pub overlap_um: f64,
    /// RF carrier-to-noise in a 1 MHz band, dB.
    pub cnr_db: f64,
    /// Whether the real format had this speed on this standard (others need "hypothetical").
    pub real: bool,
}

/// The playback response of a head with `gap_um` and `spacing_um` at writing speed `v` (m/s),
/// at `f` Hz: gap loss × spacing loss.
pub(crate) fn head_response(head: &HeadModel, v: f64, f: f64) -> f64 {
    let wavelength_um = v / f.max(1.0) * 1e6;
    let gap = sinc(head.gap_um / wavelength_um);
    let spacing = libm::exp(-2.0 * core::f64::consts::PI * head.spacing_um / wavelength_um);
    gap * spacing
}

/// The azimuth loss of a strip `width_um` wide read with the azimuth error 2θ.
pub(crate) fn azimuth_loss(head: &HeadModel, width_um: f64, v: f64, f: f64) -> f64 {
    let wavelength_um = v / f.max(1.0) * 1e6;
    let tan = libm::tan(2.0 * head.azimuth_deg.to_radians());
    sinc(width_um * tan / wavelength_um)
}

/// The playback equaliser: the inverse of the nominal head's losses at writing speed `v`, up to
/// its largest boost, rolled off above `top_hz` (raised cosine to 1.5×).
pub(crate) fn equaliser(fs: f64, head: &HeadModel, v: f64, top_hz: f64) -> Fir {
    let max = from_db(head.eq_max_db);
    Fir::from_response(fs, EQ_TAPS, EQ_ATTEN_DB, |f| {
        let taper = if f <= top_hz {
            1.0
        } else if f >= 1.5 * top_hz {
            0.0
        } else {
            let x = (f - top_hz) / (0.5 * top_hz);
            0.5 * (1.0 + libm::cos(core::f64::consts::PI * x))
        };
        (1.0 / head_response(head, v, f).max(1e-6)).min(max) * taper
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_losses() {
        let head = HeadModel {
            gap_um: 0.3,
            spacing_um: 0.1,
            azimuth_deg: 6.0,
            eq_max_db: 12.0,
            wear_scale: 1.0,
        };
        // 5 MHz at 5.8 m/s: λ = 1.16 µm. Spacing loss is 54.6·d/λ dB.
        let r = head_response(&head, 5.8, 5.0e6);
        let spacing_db = 54.6 * 0.1 / 1.16;
        let gap = sinc(0.3 / 1.16);
        assert!(
            (mrvs_dsp::math::db(r) - (mrvs_dsp::math::db(gap) - spacing_db)).abs() < 0.05,
            "{r}"
        );
        // The azimuth loss's first null: w·tan 2θ = λ.
        let w = 10.0;
        let f_null = 5.8 / (w * libm::tan(12f64.to_radians()) * 1e-6);
        assert!(azimuth_loss(&head, w, 5.8, f_null).abs() < 1e-9);
        assert!(azimuth_loss(&head, w, 5.8, 0.63e6) > 0.9);
    }
}
