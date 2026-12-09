//! The playback path: equaliser, then luma FM demodulation and de-emphasis, and chroma
//! heterodyned back up through the comb.

use std::borrow::Cow;

use mrvs_dsp::emphasis::{LinearEmphasis, NonLinearEmphasis};
use mrvs_dsp::fir::{Fir, FirScratch};
use mrvs_dsp::fm::{DemodScratch, QuadratureDemod};
use mrvs_dsp::math::{from_db, sin_cos_turns};
use mrvs_video::encode::v_switch;
use mrvs_video::raster::Raster;

use super::channel::head_response;
use super::record::{
    ATTEN_DB, CHROMA_TRANSITION_HZ, FM_TRANSITION_HZ, LUMA_TRANSITION_HZ, Qam, SecamPath, emphasis,
    fm_map, rotate,
};
use super::{ColourUnderFormat, DeckSettings, Lines, PhaseScheme, under_turns};

/// The equaliser's taps.
const EQ_TAPS: usize = 255;
/// The chroma noise reduction: how much of the (limited) difference from the line before it
/// takes out, and the limit, V (at baseband, U/V).
const CNR_SHARE: f32 = 0.5;
const CNR_LIMIT_V: f32 = 0.02;
/// The sync-tip clamp (on a deck playing another parameter set's tape): where it measures the
/// tip, as shares of the sync pulse from 0H (inside equalising pulses too), and the one-pole
/// smoothing of its reading from line to line.
const CLAMP_WINDOW: (f64, f64) = (0.2, 0.4);
const CLAMP_SMOOTHING: f32 = 0.25;
/// The playback chroma band-pass's lower skirt (`ChromaUnder::rf_highpass_hz`): its transition
/// and how far down it takes what's below it, dB (modest, as an LC filter's skirt).
const RF_HIGHPASS_TRANSITION_HZ: f64 = 0.08e6;
const RF_HIGHPASS_ATTEN_DB: f64 = 30.0;

pub(super) struct Playback {
    raster: Raster,
    eq: Fir,
    fm_highpass: Fir,
    demod: QuadratureDemod,
    luma_lowpass: Fir,
    emphasis: NonLinearEmphasis,
    sub_emphasis: Option<LinearEmphasis>,
    tip_v: f64,
    white_v: f64,
    chroma: Option<(Qam, Fir)>,
    secam: Option<SecamPath>,
    /// The playback chroma band-pass's lower skirt on the RF, if the format has one.
    rf_highpass: Option<Fir>,
    cycles_per_line: (u64, u64),
    scheme: PhaseScheme,
    burst_level: f64,
    /// The comb's distance in lines (0: none).
    comb_lines: usize,
    cnr: bool,
    /// The chroma's delay against the luma, samples.
    chroma_delay: f64,
    /// The sync-tip clamp's window, samples from 0H (see [`Playback::reading`]).
    clamp: Option<std::ops::Range<usize>>,
    /// The colour killer has turned the colour off (see [`Playback::reading`]).
    killed: bool,
}

impl Playback {
    pub fn new(
        fs: f64,
        raster: &Raster,
        format: &ColourUnderFormat,
        settings: &DeckSettings,
    ) -> Playback {
        let l = &format.luma;
        let v = format.writing_speed_m_s;
        let max = from_db(format.head.eq_max_db);
        let top = l.eq_top_hz;
        let eq = Fir::from_response(fs, EQ_TAPS, ATTEN_DB, |f| {
            let taper = if f <= top {
                1.0
            } else if f >= 1.5 * top {
                0.0
            } else {
                let x = (f - top) / (0.5 * top);
                0.5 * (1.0 + libm::cos(core::f64::consts::PI * x))
            };
            (1.0 / head_response(&format.head, v, f).max(1e-6)).min(max) * taper
        });
        let centre = (l.sync_tip_hz + l.white_hz) / 2.0;
        let levels = raster.format().levels;
        let chroma = Qam::new(raster).map(|q| {
            let lpf = Fir::lowpass(
                fs,
                format.chroma.bandwidth_hz,
                CHROMA_TRANSITION_HZ,
                ATTEN_DB,
            );
            (q, lpf)
        });
        Playback {
            raster: raster.clone(),
            eq,
            fm_highpass: Fir::highpass(fs, l.fm_highpass_hz, FM_TRANSITION_HZ, ATTEN_DB),
            demod: QuadratureDemod::new(fs, fm_map(format), centre, l.demod_half_band_hz),
            luma_lowpass: Fir::lowpass(fs, l.playback_lowpass_hz, LUMA_TRANSITION_HZ, ATTEN_DB),
            emphasis: emphasis(fs, format),
            sub_emphasis: l
                .sub_emphasis
                .map(|(tau, db)| LinearEmphasis::de(fs, tau, db)),
            tip_v: levels.sync_tip_v,
            white_v: levels.white_v,
            chroma,
            secam: SecamPath::new(fs, raster, format),
            rf_highpass: format
                .chroma
                .rf_highpass_hz
                .map(|hz| Fir::highpass(fs, hz, RF_HIGHPASS_TRANSITION_HZ, RF_HIGHPASS_ATTEN_DB)),
            cycles_per_line: format.chroma.cycles_per_line,
            scheme: format.chroma.scheme,
            burst_level: format.chroma.burst_level,
            comb_lines: if settings.comb {
                format.chroma.comb_lines as usize
            } else {
                0
            },
            cnr: settings.cnr,
            chroma_delay: settings.chroma_delay_s * fs,
            clamp: None,
            killed: false,
        }
    }

    /// The deck plays a tape `recorded` on another parameter set (U-matic: a deck of one band
    /// playing another's tape). It clamps the demodulated luma to the sync tip, line by line
    /// (the carriers sit elsewhere, so the demodulator's levels are off); and if the
    /// colour-under isn't at its own frequency, its colour killer finds no burst and turns the
    /// colour off.
    pub fn reading(mut self, recorded: &ColourUnderFormat) -> Playback {
        let fs_mhz = self.raster.fs_mhz();
        let sync_us = self.raster.timing().sync_us;
        let at = |share: f64| (share * sync_us * fs_mhz).round() as usize;
        let (start, end) = (at(CLAMP_WINDOW.0), at(CLAMP_WINDOW.1));
        self.clamp = Some(start..end.max(start + 1));
        self.killed = recorded.chroma.cycles_per_line != self.cycles_per_line;
        self
    }

    /// Y and C (volts, RF rate) from what the head read. `offsets` are the lines' timing
    /// offsets at the RF rate: the chroma is put back on the subcarrier at each sample's actual
    /// time.
    ///
    /// `hue_turns` is each line's hue error (what the APC leaves of the deck's timing error).
    pub fn process(
        &self,
        lines: &Lines,
        rf: &[f32],
        offsets: &[f64],
        hue_turns: &[f64],
    ) -> (Vec<f32>, Vec<f32>) {
        let mut scratch = FirScratch::default();
        let mut eq = vec![0.0; rf.len()];
        self.eq.apply(rf, &mut eq, &mut scratch);
        let (y, c) = rayon::join(
            || self.luma(&eq),
            || self.chroma(lines, &eq, offsets, hue_turns),
        );
        (y, c.unwrap_or_else(|| vec![0.0; rf.len()]))
    }

    /// The dub pair (U-matic's Y/688 output) from what the head read: the luma as
    /// [`Playback::process`] gives it, and the colour-under band as heterodyned off the tape,
    /// at its tape level: no rotation undone, comb, CNR, ACC or APC (the next deck records it
    /// as it is, so the timing error it carries stays in step with the luma's sync).
    pub fn dub(&self, lines: &Lines, rf: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let mut scratch = FirScratch::default();
        let mut eq = vec![0.0; rf.len()];
        self.eq.apply(rf, &mut eq, &mut scratch);
        rayon::join(|| self.luma(&eq), || self.under(lines, &eq))
    }

    /// `rf` through the playback chroma band-pass's lower skirt (as it is on formats without one).
    fn chroma_rf<'a>(&self, rf: &'a [f32]) -> Cow<'a, [f32]> {
        match &self.rf_highpass {
            Some(hp) => {
                let mut out = vec![0.0; rf.len()];
                hp.apply(rf, &mut out, &mut FirScratch::default());
                Cow::Owned(out)
            }
            None => Cow::Borrowed(rf),
        }
    }

    /// The colour-under band of `rf`: down to baseband against the carrier, through the
    /// chroma low-pass and back up (SECAM's through its band-pass; nothing on B/W).
    fn under(&self, lines: &Lines, rf: &[f32]) -> Vec<f32> {
        let mut scratch = FirScratch::default();
        let rf = &*self.chroma_rf(rf);
        if let Some(s) = &self.secam {
            return s.under_band(rf);
        }
        let Some((_, lpf)) = &self.chroma else {
            return vec![0.0; rf.len()];
        };
        let spl = lines.spl;
        let mut u0 = vec![0.0; rf.len()];
        let mut v0 = vec![0.0; rf.len()];
        for n in 0..lines.count() {
            let abs = lines.abs(n);
            let base = n * spl;
            for i in 0..spl {
                let (s, c) = sin_cos_turns(under_turns(self.cycles_per_line, abs, i, spl) as f32);
                let x = 2.0 * rf[base + i];
                u0[base + i] = x * s;
                v0[base + i] = x * c;
            }
        }
        let mut u = vec![0.0; rf.len()];
        let mut v = vec![0.0; rf.len()];
        lpf.apply(&u0, &mut u, &mut scratch);
        lpf.apply(&v0, &mut v, &mut scratch);
        for n in 0..lines.count() {
            let abs = lines.abs(n);
            let base = n * spl;
            for i in 0..spl {
                let (s, c) = sin_cos_turns(under_turns(self.cycles_per_line, abs, i, spl) as f32);
                u0[base + i] = u[base + i] * s + v[base + i] * c;
            }
        }
        u0
    }

    fn luma(&self, rf: &[f32]) -> Vec<f32> {
        let mut scratch = FirScratch::default();
        let mut a = vec![0.0; rf.len()];
        self.fm_highpass.apply(rf, &mut a, &mut scratch);
        let mut b = vec![0.0; rf.len()];
        self.demod.demod(&a, &mut b, &mut DemodScratch::default());
        self.luma_lowpass.apply(&b, &mut a, &mut scratch);
        if let Some(sub) = &self.sub_emphasis {
            sub.apply(&a, &mut b);
            core::mem::swap(&mut a, &mut b);
        }
        self.emphasis.de(&a, &mut b);
        if let Some(window) = &self.clamp {
            clamp_to_tip(&mut b, self.raster.samples_per_line() as usize, window);
        }
        let span = self.white_v - self.tip_v;
        for v in &mut b {
            *v = (self.tip_v + f64::from(*v) * span) as f32;
        }
        b
    }

    fn chroma(
        &self,
        lines: &Lines,
        rf: &[f32],
        offsets: &[f64],
        hue_turns: &[f64],
    ) -> Option<Vec<f32>> {
        if self.killed {
            return None;
        }
        let rf = &*self.chroma_rf(rf);
        if let Some(s) = &self.secam {
            // FM chroma: no phase scheme, comb, CNR or APC (its hue doesn't hang on its phase).
            return Some(s.play(lines, rf, offsets, |x| {
                if self.chroma_delay == 0.0 {
                    x.to_vec()
                } else {
                    delay(x, self.chroma_delay)
                }
            }));
        }
        let (q, lpf) = self.chroma.as_ref()?;
        let spl = lines.spl;
        // Heterodyne the colour-under band to baseband, ×2 so the low-pass leaves U' and V'.
        let mut u0 = vec![0.0; rf.len()];
        let mut v0 = vec![0.0; rf.len()];
        for n in 0..lines.count() {
            let abs = lines.abs(n);
            let base = n * spl;
            for i in 0..spl {
                let (s, c) = sin_cos_turns(under_turns(self.cycles_per_line, abs, i, spl) as f32);
                let x = 2.0 * rf[base + i];
                u0[base + i] = x * s;
                v0[base + i] = x * c;
            }
        }
        let mut scratch = FirScratch::default();
        let mut u = vec![0.0; rf.len()];
        let mut v = vec![0.0; rf.len()];
        lpf.apply(&u0, &mut u, &mut scratch);
        lpf.apply(&v0, &mut v, &mut scratch);
        // Undo the playing head's rotation and the PAL switch, so every line holds U and V.
        let k = (q.burst_v / self.burst_level) as f32;
        for n in 0..lines.count() {
            let abs = lines.abs(n);
            let back = sin_cos_turns(-self.scheme.turns(lines.head, n as u64) as f32);
            let switch = v_switch(q.system, abs) as f32;
            let base = n * spl;
            for i in base..base + spl {
                let (a, b) = rotate(u[i], v[i], back);
                u[i] = k * a;
                v[i] = k * b * switch;
            }
        }
        // The comb: each line with the one `d` before (the first lines as they are).
        let d = self.comb_lines;
        if d > 0 {
            for n in (d..lines.count()).rev() {
                let (before, line) = ((n - d) * spl, n * spl);
                for i in 0..spl {
                    u[line + i] = 0.5 * (u[line + i] + u[before + i]);
                    v[line + i] = 0.5 * (v[line + i] + v[before + i]);
                }
            }
        }
        if self.cnr {
            cnr(&mut u, spl);
            cnr(&mut v, spl);
        }
        if self.chroma_delay != 0.0 {
            u = delay(&u, self.chroma_delay);
            v = delay(&v, self.chroma_delay);
        }
        let gain = q.acc_gain(q.burst_level(&self.raster, lines, &u, &v)) as f32;
        // Back onto a crystal-stable subcarrier, at each sample's actual time.
        let cycles = q.system.cycles_per_line().expect("a QAM system");
        let mut out = u0;
        for (n, offset) in offsets.iter().enumerate().take(lines.count()) {
            let abs = lines.abs(n);
            let switch = v_switch(q.system, abs) as f32;
            let shift = cycles * offset / spl as f64 + hue_turns.get(n).copied().unwrap_or(0.0);
            let base = n * spl;
            for i in 0..spl {
                let turns = q
                    .system
                    .subcarrier_phase_at(abs, i as u32, spl as u32)
                    .expect("a QAM system")
                    + shift;
                let (s, c) = sin_cos_turns(turns.rem_euclid(1.0) as f32);
                out[base + i] = gain * (u[base + i] * s + switch * v[base + i] * c);
            }
        }
        Some(out)
    }
}

/// The sync-tip clamp on the demodulated luma (0 at the tip, 1 at white): each line moved so
/// its tip, the mean over `window` (samples from 0H), smoothed from line to line, sits at 0.
fn clamp_to_tip(x: &mut [f32], spl: usize, window: &std::ops::Range<usize>) {
    let mut tip: Option<f32> = None;
    for line in x.chunks_exact_mut(spl) {
        let w = &line[window.clone()];
        let level = w.iter().sum::<f32>() / w.len() as f32;
        let t = match tip {
            Some(t) => t + CLAMP_SMOOTHING * (level - t),
            None => level,
        };
        tip = Some(t);
        line.iter_mut().for_each(|v| *v -= t);
    }
}

/// The chroma noise reduction on one baseband component: each line less a share of its
/// difference from the line before it (as already reduced), the difference limited so real
/// vertical changes pass.
fn cnr(x: &mut [f32], spl: usize) {
    for line in spl..x.len() {
        let d = (x[line] - x[line - spl]).clamp(-CNR_LIMIT_V, CNR_LIMIT_V);
        x[line] -= CNR_SHARE * d;
    }
}

/// `x` (a whole field, at baseband) delayed by `samples` (either way), linearly interpolated:
/// the chroma's band is far below the RF rate.
fn delay(x: &[f32], samples: f64) -> Vec<f32> {
    let whole = libm::floor(samples);
    let frac = (samples - whole) as f32;
    let whole = whole as isize;
    let at = |i: isize| {
        usize::try_from(i)
            .ok()
            .and_then(|i| x.get(i))
            .copied()
            .unwrap_or(0.0)
    };
    (0..x.len() as isize)
        .map(|i| (1.0 - frac) * at(i - whole) + frac * at(i - whole - 1))
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn delay_shifts_by_the_samples() {
        let x: Vec<f32> = (0..100).map(|i| i as f32).collect();
        let y = super::delay(&x, 5.4);
        assert!((y[50] - 44.6).abs() < 1e-4, "{}", y[50]);
        let y = super::delay(&x, -2.25);
        assert!((y[50] - 52.25).abs() < 1e-4, "{}", y[50]);
    }
}
