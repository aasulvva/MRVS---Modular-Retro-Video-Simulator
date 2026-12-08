//! Tape and heads: what the playing head reads off its track.

use mrvs_core::module::Seeder;
use mrvs_dsp::fir::{Fir, FirScratch};
use mrvs_dsp::math::sinc;
use mrvs_dsp::noise::white_gaussian;
use rayon::prelude::*;

use super::impair::FieldImpairments;
use super::{ColourUnderFormat, DeckSettings, HeadModel, Lines, Speed};

/// The seeder stream of the RF noise ("TN").
pub(super) const NOISE_STREAM: u32 = 0x544E;

/// Taps of the head-response filters (at 54 MS/s, 4.7 µs).
const HEAD_TAPS: usize = 255;
const HEAD_ATTEN_DB: f64 = 70.0;

/// The bandwidth the CNR is quoted in, Hz.
const CNR_BANDWIDTH_HZ: f64 = 1.0e6;

/// The playback response of a head with `gap_um` and `spacing_um` at writing speed `v` (m/s),
/// at `f` Hz: gap loss × spacing loss.
pub(super) fn head_response(head: &HeadModel, v: f64, f: f64) -> f64 {
    let wavelength_um = v / f.max(1.0) * 1e6;
    let gap = sinc(head.gap_um / wavelength_um);
    let spacing = libm::exp(-2.0 * core::f64::consts::PI * head.spacing_um / wavelength_um);
    gap * spacing
}

/// The azimuth loss of a strip `width_um` wide read with the azimuth error 2θ.
fn azimuth_loss(head: &HeadModel, width_um: f64, v: f64, f: f64) -> f64 {
    let wavelength_um = v / f.max(1.0) * 1e6;
    let tan = libm::tan(2.0 * head.azimuth_deg.to_radians());
    sinc(width_um * tan / wavelength_um)
}

pub(super) struct Channel {
    head: Fir,
    crosstalk: Fir,
    /// The neighbouring track read off-track: the head's response and the azimuth loss of half
    /// a track's width.
    off_track: Fir,
    crosstalk_level: f32,
    noise_sigma: f32,
    /// Or'ed into the seeder streams: the generation.
    generation_tag: u32,
}

impl Channel {
    pub fn new(
        fs: f64,
        format: &ColourUnderFormat,
        speed: &Speed,
        settings: &DeckSettings,
        generation_tag: u32,
    ) -> Channel {
        let v = format.writing_speed_m_s;
        let h = &settings.condition.worn(&format.head);
        let head = Fir::from_response(fs, HEAD_TAPS, HEAD_ATTEN_DB, |f| head_response(h, v, f));
        let crosstalk = Fir::from_response(fs, HEAD_TAPS, HEAD_ATTEN_DB, |f| {
            head_response(h, v, f) * azimuth_loss(h, speed.overlap_um, v, f)
        });
        let off_track = Fir::from_response(fs, HEAD_TAPS, HEAD_ATTEN_DB, |f| {
            head_response(h, v, f) * azimuth_loss(h, speed.track_um / 2.0, v, f)
        });
        // The carrier has unit amplitude (r.m.s. 1/√2); the noise over the whole sampled band
        // (fs/2) has the CNR's density.
        let carrier_rms = core::f64::consts::FRAC_1_SQRT_2;
        let sigma = carrier_rms
            * libm::pow(10.0, -speed.cnr_db / 20.0)
            * libm::sqrt(fs / 2.0 / CNR_BANDWIDTH_HZ);
        Channel {
            head,
            crosstalk,
            off_track,
            generation_tag,
            crosstalk_level: (settings.crosstalk * speed.overlap_um / speed.track_um) as f32,
            noise_sigma: (sigma * settings.noise) as f32,
        }
    }

    /// What the head reads: the track through the head's response, the neighbouring track's
    /// crosstalk (`neighbour`, which may be a line longer or shorter) and what mistracking
    /// reads of it, all through the field's dropouts, clogging and tracking (`imp`), and noise.
    pub fn play(
        &self,
        lines: &Lines,
        rf: &[f32],
        neighbour: Option<&[f32]>,
        imp: &FieldImpairments,
        seeder: &Seeder,
    ) -> Vec<f32> {
        let mut scratch = FirScratch::default();
        let mut out = vec![0.0; rf.len()];
        self.head.apply(rf, &mut out, &mut scratch);
        if let Some(main) = &imp.main {
            out.iter_mut().zip(main).for_each(|(o, g)| *o *= g);
        }
        if let Some(n) = neighbour {
            let mut x = vec![0.0; rf.len()];
            let len = n.len().min(rf.len());
            x[..len].copy_from_slice(&n[..len]);
            let mut y = vec![0.0; rf.len()];
            if self.crosstalk_level > 0.0 {
                // The overlap is a sliver of the neighbour's track: the dropouts, clogs and
                // tracking of this one don't touch it.
                self.crosstalk.apply(&x, &mut y, &mut scratch);
                out.iter_mut()
                    .zip(&y)
                    .for_each(|(o, c)| *o += self.crosstalk_level * c);
            }
            if let Some(off) = &imp.off_track {
                self.off_track.apply(&x, &mut y, &mut scratch);
                out.iter_mut()
                    .zip(&y)
                    .zip(off)
                    .for_each(|((o, c), g)| *o += g * c);
            }
        }
        if self.noise_sigma > 0.0 {
            let seeder = seeder.stream(NOISE_STREAM | self.generation_tag);
            let field = lines.field.field_index();
            let sigma = self.noise_sigma;
            out.par_chunks_mut(lines.spl).enumerate().for_each_init(
                || vec![0.0; lines.spl],
                |noise, (n, line)| {
                    let mut rng = seeder.rng(field, n as u32);
                    white_gaussian(&mut rng, sigma, noise);
                    line.iter_mut().zip(noise.iter()).for_each(|(o, w)| *o += w);
                },
            );
        }
        out
    }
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
