//! The record path: the whole composite signal to FM.

use mrvs_dsp::emphasis::LinearEmphasis;
use mrvs_dsp::fir::{Fir, FirScratch};
use mrvs_dsp::fm::{FmMap, FmModulator};
use mrvs_video::raster::Raster;

use super::DirectFmFormat;
use crate::track::{Lines, agc_gain};

/// Transition widths of the filters, Hz, and their stopband, dB.
pub(super) const VIDEO_TRANSITION_HZ: f64 = 1.0e6;
pub(super) const FM_TRANSITION_HZ: f64 = 1.0e6;
pub(super) const ATTEN_DB: f64 = 60.0;

pub(super) struct Record {
    raster: Raster,
    lowpass: Fir,
    emphasis: Option<LinearEmphasis>,
    map: FmMap,
    fs: f64,
    clip: (f32, f32),
    highpass: Option<Fir>,
    /// Sync tip and peak white of the input, V.
    tip_v: f64,
    white_v: f64,
}

impl Record {
    pub fn new(fs: f64, raster: &Raster, format: &DirectFmFormat) -> Record {
        let levels = raster.format().levels;
        Record {
            raster: raster.clone(),
            lowpass: Fir::lowpass(fs, format.record_lowpass_hz, VIDEO_TRANSITION_HZ, ATTEN_DB),
            emphasis: format
                .emphasis
                .map(|(tau, db)| LinearEmphasis::pre(fs, tau, db)),
            map: format.fm_map(),
            fs,
            clip: (format.clip.0 as f32, format.clip.1 as f32),
            highpass: format
                .fm_highpass_hz
                .map(|hz| Fir::highpass(fs, hz, FM_TRANSITION_HZ, ATTEN_DB)),
            tip_v: levels.sync_tip_v,
            white_v: levels.white_v,
        }
    }

    /// The RF written to the track: the composite signal `x` (at the RF rate, whole field)
    /// low-passed, its sync tip brought to nominal (AGC), in deviation units, pre-emphasised,
    /// clipped and frequency-modulated.
    pub fn process(&self, lines: &Lines, x: &[f32]) -> Vec<f32> {
        let mut scratch = FirScratch::default();
        let gain = agc_gain(&self.raster, lines, x, self.tip_v);
        let mut a = vec![0.0; x.len()];
        self.lowpass.apply(x, &mut a, &mut scratch);
        let span = self.white_v - self.tip_v;
        for v in &mut a {
            *v = ((f64::from(*v) * gain - self.tip_v) / span) as f32;
        }
        let mut b = vec![0.0; x.len()];
        if let Some(e) = &self.emphasis {
            e.apply(&a, &mut b);
            core::mem::swap(&mut a, &mut b);
        }
        let (lo, hi) = self.clip;
        a.iter_mut().for_each(|v| *v = v.clamp(lo, hi));
        FmModulator::new(self.fs, self.map).modulate(&a, &mut b);
        if let Some(hp) = &self.highpass {
            hp.apply(&b, &mut a, &mut scratch);
            return a;
        }
        b
    }
}
