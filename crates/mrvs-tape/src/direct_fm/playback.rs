//! The playback path: equaliser, FM demodulator, low-pass and de-emphasis.

use mrvs_dsp::emphasis::LinearEmphasis;
use mrvs_dsp::fir::{Fir, FirScratch};
use mrvs_dsp::fm::{DemodScratch, QuadratureDemod};
use mrvs_video::raster::Raster;

use super::record::{ATTEN_DB, VIDEO_TRANSITION_HZ};
use super::{DirectFmFormat, Medium};
use crate::track::head::equaliser;

pub(super) struct Playback {
    eq: Fir,
    demod: QuadratureDemod,
    lowpass: Fir,
    emphasis: Option<LinearEmphasis>,
    tip_v: f64,
    white_v: f64,
}

impl Playback {
    pub fn new(fs: f64, raster: &Raster, format: &DirectFmFormat) -> Playback {
        let eq = match &format.medium {
            Medium::Tape {
                head,
                writing_speed_m_s,
                ..
            } => equaliser(fs, head, *writing_speed_m_s, format.eq_top_hz),
        };
        let levels = raster.format().levels;
        Playback {
            eq,
            demod: QuadratureDemod::new(
                fs,
                format.fm_map(),
                format.centre_hz(),
                format.demod_half_band_hz,
            ),
            lowpass: Fir::lowpass(
                fs,
                format.playback_lowpass_hz,
                VIDEO_TRANSITION_HZ,
                ATTEN_DB,
            ),
            emphasis: format
                .emphasis
                .map(|(tau, db)| LinearEmphasis::de(fs, tau, db)),
            tip_v: levels.sync_tip_v,
            white_v: levels.white_v,
        }
    }

    /// The composite signal (volts, at the RF rate) from the RF the head read.
    pub fn process(&self, rf: &[f32]) -> Vec<f32> {
        let mut scratch = FirScratch::default();
        let mut a = vec![0.0; rf.len()];
        self.eq.apply(rf, &mut a, &mut scratch);
        let mut b = vec![0.0; rf.len()];
        self.demod.demod(&a, &mut b, &mut DemodScratch::default());
        self.lowpass.apply(&b, &mut a, &mut scratch);
        if let Some(e) = &self.emphasis {
            e.apply(&a, &mut b);
            core::mem::swap(&mut a, &mut b);
        }
        let span = self.white_v - self.tip_v;
        for v in &mut a {
            *v = (self.tip_v + f64::from(*v) * span) as f32;
        }
        a
    }
}
