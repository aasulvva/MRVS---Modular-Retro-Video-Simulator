//! Tape and heads: what the playing head reads off its track.

use mrvs_core::module::Seeder;
use mrvs_dsp::fir::{Fir, FirScratch};
use mrvs_dsp::noise::white_gaussian;
use rayon::prelude::*;

use super::Lines;
use super::head::{HeadModel, Speed, azimuth_loss, head_response};
use super::impair::{Condition, FieldImpairments};

/// The seeder stream of the RF noise ("TN").
pub(crate) const NOISE_STREAM: u32 = 0x544E;

/// Taps of the head-response filters (at 54 MS/s, 4.7 µs).
const HEAD_TAPS: usize = 255;
const HEAD_ATTEN_DB: f64 = 70.0;

/// The bandwidth the CNR is quoted in, Hz.
const CNR_BANDWIDTH_HZ: f64 = 1.0e6;

/// What the channel needs of the deck: the tape's condition and how much noise and crosstalk.
pub(crate) struct ChannelSettings<'a> {
    pub condition: &'a Condition,
    /// Scales the RF noise (0: none).
    pub noise: f64,
    /// Scales the neighbouring track's crosstalk (0: none).
    pub crosstalk: f64,
}

pub(crate) struct Channel {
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

/// The head's response (`head` already worn) as a filter.
pub(crate) fn head_fir(fs: f64, head: &HeadModel, writing_speed_m_s: f64) -> Fir {
    Fir::from_response(fs, HEAD_TAPS, HEAD_ATTEN_DB, |f| {
        head_response(head, writing_speed_m_s, f)
    })
}

/// `rf` through a head's response.
pub(crate) fn read(head: &Fir, rf: &[f32]) -> Vec<f32> {
    let mut out = vec![0.0; rf.len()];
    head.apply(rf, &mut out, &mut FirScratch::default());
    out
}

impl Channel {
    pub fn new(
        fs: f64,
        head: &HeadModel,
        writing_speed_m_s: f64,
        speed: &Speed,
        settings: ChannelSettings,
        generation_tag: u32,
    ) -> Channel {
        let v = writing_speed_m_s;
        let h = &settings.condition.worn(head);
        let head = head_fir(fs, h, v);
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
        let out = read(&self.head, rf);
        self.finish(lines, out, neighbour, imp, seeder)
    }

    /// [`Channel::play`] after the head's response: `out` is what the head read of its own
    /// track.
    pub fn finish(
        &self,
        lines: &Lines,
        mut out: Vec<f32>,
        neighbour: Option<&[f32]>,
        imp: &FieldImpairments,
        seeder: &Seeder,
    ) -> Vec<f32> {
        let mut scratch = FirScratch::default();
        if let Some(main) = &imp.main {
            out.iter_mut().zip(main).for_each(|(o, g)| *o *= g);
        }
        if let Some(n) = neighbour {
            let mut x = vec![0.0; out.len()];
            let len = n.len().min(out.len());
            x[..len].copy_from_slice(&n[..len]);
            let mut y = vec![0.0; out.len()];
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
