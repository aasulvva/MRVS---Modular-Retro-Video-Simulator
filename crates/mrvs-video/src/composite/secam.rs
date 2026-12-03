//! SECAM encoding (ITU-R BT.470-6, BT.1700): the colour-difference signals D'R and D'B on
//! alternate lines, each frequency-modulated on its own subcarrier.
//!
//! Per line:
//! 1. D'R = −1.902·(R′−Y′) or D'B = 1.505·(B′−Y′), low-passed;
//! 2. low-frequency pre-emphasis A(f) = (1 + j f/85 kHz)/(1 + j f/255 kHz);
//! 3. FM: f = f0 + Δf·D* (f0R = 4.406 25 MHz, ΔfR = 280 kHz; f0B = 4.250 MHz, ΔfB = 230 kHz),
//!    clipped to 3.900–4.756 MHz, with the phase at 0H set to 0° or 180° (inverted on every
//!    third line, and the whole pattern on every other field) to make the subcarrier less
//!    visible;
//! 4. high-frequency "anti-cloche" (bell) pre-emphasis G(f) = M0·(1 + j16F)/(1 + j1.26F),
//!    F = f/f0 − f0/f with f0 = 4.286 MHz, and 2·M0 = 23% of black-to-white;
//! 5. keyed on from the back porch (where the unmodulated subcarrier identifies the line) to the
//!    end of the picture.
//!
//! The vertical identification ("bottle") signals on lines 7–15 and 320–328 ramp up to 4.756 MHz
//! on D'R lines and down to 3.900 MHz on D'B lines. D'R goes on the lines whose
//! [`AnalogField::absolute_line`] is even: 625 is odd, so a frame line alternates between D'R
//! and D'B from frame to frame, the system's four-field sequence.

use std::f64::consts::PI;

use mrvs_core::signal::{AnalogField, SignalForm};
use mrvs_dsp::emphasis::LinearEmphasis;
use mrvs_dsp::fir::{Fir, FirScratch};
use mrvs_dsp::fm::{FmMap, FmModulator};
use mrvs_dsp::iir::{Cascade, analog};
use rayon::prelude::*;

use super::{Encoder, Secam};
use crate::shapes::bar;

/// D'R's rest frequency (282 fH), MHz.
pub const F0R_MHZ: f64 = 4.406_25;
/// D'B's rest frequency (272 fH), MHz.
pub const F0B_MHZ: f64 = 4.25;
/// Nominal deviation per unit D'R, MHz.
pub const DFR_MHZ: f64 = 0.280;
/// Nominal deviation per unit D'B, MHz.
pub const DFB_MHZ: f64 = 0.230;
/// The lowest and highest instantaneous frequencies, MHz.
pub const F_MIN_MHZ: f64 = 3.900;
pub const F_MAX_MHZ: f64 = 4.756;
/// The centre of the bell (anti-cloche) filter, MHz.
pub const BELL_MHZ: f64 = 4.286;
/// The bell's denominator Q.
const BELL_DEN_Q: f64 = 1.26;
/// M0, the subcarrier amplitude at the bell's centre, as a fraction of black-to-white.
pub const M0: f64 = 0.115;
/// D'R per unit Pr and D'B per unit Pb (BT.601: Pr = 0.5/(1 − 0.299)·(R′−Y′),
/// Pb = 0.5/(1 − 0.114)·(B′−Y′)).
pub const DR_PER_PR: f64 = -1.902 * (1.0 - 0.299) / 0.5;
pub const DB_PER_PB: f64 = 1.505 * (1.0 - 0.114) / 0.5;
/// The low-frequency pre-emphasis: its zero (85 kHz) and its high-frequency gain (3).
pub(crate) const LF_ZERO_HZ: f64 = 85e3;
pub(crate) const LF_GAIN: f64 = 3.0;
/// Where the subcarrier is keyed on, µs after 0H, and its edges' rise time.
pub const SUBCARRIER_START_US: f64 = 5.6;
const SUBCARRIER_RISE_US: f64 = 0.3;
/// The bottles reach their full deviation this long after the start of the active line, µs.
const BOTTLE_RAMP_US: f64 = 15.0;

/// Whether the line `absolute_line` lines from the start of the stream carries D'R (or else
/// D'B).
pub fn is_dr_line(absolute_line: u64) -> bool {
    absolute_line.is_multiple_of(2)
}

/// The subcarrier's phase at 0H, in turns: 0, or ½ on every third line, inverted on every
/// other field.
pub fn start_phase(absolute_line: u64, field_index: u64) -> f64 {
    let third = absolute_line % 3 == 2;
    let odd_field = field_index % 2 == 1;
    if third != odd_field { 0.5 } else { 0.0 }
}

/// Whether frame line `line` (1-based, 625 lines) carries a bottle signal.
pub fn is_bottle_line(line: u32) -> bool {
    (7..=15).contains(&line) || (320..=328).contains(&line)
}

/// The rest frequency and the nominal deviation per unit of the line's colour difference, MHz.
pub fn carrier(dr: bool) -> (f64, f64) {
    if dr {
        (F0R_MHZ, DFR_MHZ)
    } else {
        (F0B_MHZ, DFB_MHZ)
    }
}

/// The bell filter (1 + jQF)/(1 + j1.26F) as an analog section (gain 1 at [`BELL_MHZ`]);
/// `inverse` gives the decoder's cloche.
pub fn bell_section(q: f64, inverse: bool) -> analog::Section {
    let w = 2.0 * PI * BELL_MHZ * 1e6;
    // 1 + jQF = (Q·s² + ω0·s + Q·ω0²) / (ω0·s) with s = jω.
    let poly = |q: f64| [q * w * w, w, q];
    let (num, den) = (poly(q), poly(BELL_DEN_Q));
    if inverse {
        analog::Section { b: den, a: num }
    } else {
        analog::Section { b: num, a: den }
    }
}

/// The bell (or, `inverse`, the cloche) as a digital filter at `fs_hz`. The bilinear transform
/// is matched at [`BELL_MHZ`]; away from it, it stretches F = f/f0 − f0/f (into the same
/// expression of tan(πf/fs)), by about 4% at 54 MHz and 17% at 27 MHz. The prototype's Qs are
/// scaled down by the mean stretch at the band's edges to compensate.
pub fn bell_filter(q: f64, inverse: bool, fs_hz: f64) -> Cascade {
    let t = |mhz: f64| libm::tan(PI * mhz * 1e6 / fs_hz);
    let stretch_at = |mhz: f64| {
        let warped = t(mhz) / t(BELL_MHZ) - t(BELL_MHZ) / t(mhz);
        warped / (mhz / BELL_MHZ - BELL_MHZ / mhz)
    };
    let stretch = 0.5 * (stretch_at(F_MIN_MHZ) + stretch_at(F_MAX_MHZ));
    let w = 2.0 * PI * BELL_MHZ * 1e6;
    let poly = |q: f64| [q / stretch * w * w, w, q / stretch];
    let (num, den) = (poly(q), poly(BELL_DEN_Q));
    let section = if inverse {
        analog::Section { b: den, a: num }
    } else {
        analog::Section { b: num, a: den }
    };
    Cascade::from_analog(&[section], fs_hz, Some(BELL_MHZ * 1e6))
}

/// |G(f)|/M0, the bell's gain at `f_mhz`.
pub fn bell_gain(q: f64, f_mhz: f64) -> f64 {
    let f = f_mhz / BELL_MHZ - BELL_MHZ / f_mhz;
    libm::sqrt((1.0 + (q * f).powi(2)) / (1.0 + (BELL_DEN_Q * f).powi(2)))
}

/// The filters a SECAM encoder needs.
#[derive(Debug, Clone)]
pub(crate) struct Tools {
    /// The colour-difference low-pass (with the chroma delay error).
    lowpass: Fir,
    pre: LinearEmphasis,
    bell: Cascade,
    spec: Secam,
}

impl Tools {
    pub(crate) fn new(fs_mhz: f64, lowpass: Fir, spec: &Secam) -> Tools {
        let fs = fs_mhz * 1e6;
        Tools {
            lowpass,
            pre: LinearEmphasis::pre(
                fs,
                1.0 / (2.0 * PI * LF_ZERO_HZ),
                20.0 * libm::log10(LF_GAIN),
            ),
            bell: bell_filter(spec.bell_q, false, fs),
            spec: *spec,
        }
    }
}

impl Encoder {
    /// Encodes component `input` into SECAM `out` (which is blank): picture, subcarrier and
    /// sync.
    pub(super) fn encode_secam(
        &self,
        input: &AnalogField,
        out: &mut AnalogField,
        tools: &Tools,
        luma: Option<&Fir>,
        notch: Option<&Fir>,
    ) {
        let fim = input.field_in_frame();
        let spl = input.samples_per_line() as usize;
        let fs = self.raster.fs_mhz();
        let e = self.spec.errors;
        let pedestal = self.pedestal_v + e.black_level_ire * self.output.levels.ire_v;
        let span = self.span_v;
        let amplitude = M0 * span * e.chroma_level * e.video_level;
        let hue = e.hue_deg / 360.0;
        let timing = *self.raster.timing();
        let line_end = self.raster.line_us() - timing.front_porch_us;
        let field_index = input.field_index();

        let rendered: Vec<Option<(Vec<f32>, Vec<f32>)>> = (0..input.line_count())
            .into_par_iter()
            .map_init(FirScratch::default, |scratch, n| {
                let line = self.raster.frame_line(fim, n);
                let active = self.raster.active(line);
                let bottle = tools.spec.bottles && is_bottle_line(line);
                if active.is_none() && !bottle {
                    return None;
                }
                let abs = input.absolute_line(n);
                let dr = is_dr_line(abs);
                let (f0, df) = carrier(dr);
                let df = df * tools.spec.deviation;
                let mut lum = vec![0.0f32; spl];
                let mut freq = vec![f0 as f32; spl];
                let mut tmp = vec![0.0f32; spl];
                let sc_end = match &active {
                    Some(active) => {
                        // Luma and the line's colour difference.
                        let (mut y, mut d) = (vec![0.0f32; spl], vec![0.0f32; spl]);
                        for (i, ypbpr) in self.picture(input, n, active) {
                            y[i] = ypbpr[0] as f32;
                            d[i] = if dr {
                                DR_PER_PR * ypbpr[2]
                            } else {
                                DB_PER_PB * ypbpr[1]
                            } as f32;
                        }
                        let mut filter = |fir: &Fir, x: &mut Vec<f32>| {
                            fir.apply(x, &mut tmp, scratch);
                            std::mem::swap(x, &mut tmp);
                        };
                        filter(&tools.lowpass, &mut d);
                        if let Some(fir) = luma {
                            filter(fir, &mut y);
                        }
                        if let Some(fir) = notch {
                            filter(fir, &mut y);
                        }
                        tools.pre.apply(&d, &mut tmp);
                        for (f, d) in freq.iter_mut().zip(&tmp) {
                            *f = (f0 + df * f64::from(*d)).clamp(F_MIN_MHZ, F_MAX_MHZ) as f32;
                        }
                        let gate = self.gate(line).expect("a picture line");
                        for i in 0..spl {
                            let g = f64::from(gate[i]);
                            if g != 0.0 {
                                lum[i] = (g * (e.video_level * span * f64::from(y[i]) + pedestal))
                                    as f32;
                            }
                        }
                        active.to_us
                    }
                    None => {
                        // A bottle: a ramp to the band's edge, away from the rest frequency.
                        let target = if dr { F_MAX_MHZ } else { F_MIN_MHZ };
                        let start = self.raster.active_start_us();
                        for (i, f) in freq.iter_mut().enumerate() {
                            let t = self.raster.time_us(i as u32);
                            let k = ((t - start) / BOTTLE_RAMP_US).clamp(0.0, 1.0);
                            *f = (f0 + k * (target - f0)) as f32;
                        }
                        line_end
                    }
                };
                // FM from 0H at the line's starting phase, then the bell, then the key.
                let mut fm = FmModulator::new(fs * 1e6, FmMap::new((0.0, 0.0), (1.0, 1e6)));
                let turns = start_phase(abs, field_index) + hue;
                fm.set_phase(((turns - libm::floor(turns)) * 2f64.powi(64)) as u64);
                let mut carrier = vec![0.0f32; spl];
                fm.modulate(&freq, &mut carrier);
                let mut state = tools.bell.state();
                tools.bell.process(&mut state, &carrier, &mut tmp);
                let mut chr = vec![0.0f32; spl];
                for (i, c) in chr.iter_mut().enumerate() {
                    let t = self.raster.time_us(i as u32);
                    let key = bar(t, SUBCARRIER_START_US, sc_end, SUBCARRIER_RISE_US);
                    if key != 0.0 {
                        *c = (key * amplitude * f64::from(tmp[i])) as f32;
                    }
                }
                Some((lum, chr))
            })
            .collect();

        let svideo = self.output.form == SignalForm::SVideo;
        for (n, lines) in rendered.into_iter().enumerate() {
            let Some((lum, chr)) = lines else { continue };
            let n = n as u32;
            if svideo {
                out.line_mut(0, n).copy_from_slice(&lum);
                out.line_mut(1, n).copy_from_slice(&chr);
            } else {
                for ((o, l), c) in out.line_mut(0, n).iter_mut().zip(&lum).zip(&chr) {
                    *o = l + c;
                }
            }
        }
        self.raster.write_sync_scaled(out, e.sync_level);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants() {
        assert!((DR_PER_PR + 2.6666).abs() < 1e-3);
        assert!((DB_PER_PB - 2.6669).abs() < 1e-3);
        assert!((bell_gain(16.0, BELL_MHZ) - 1.0).abs() < 1e-12);
        // About three times M0 at the band's lower edge.
        let edge = bell_gain(16.0, F_MIN_MHZ);
        assert!((2.8..3.3).contains(&edge), "{edge}");
        // The digital filter follows the formula across the band: within 1% at the default
        // 54 MHz, 2% at the slowest rate SECAM allows (27 MHz).
        use mrvs_dsp::response::FrequencyResponse;
        for (fs, tolerance) in [(27e6, 0.02), (54e6, 0.01), (108e6, 0.01)] {
            for inverse in [false, true] {
                let digital = bell_filter(16.0, inverse, fs);
                for f in [3.9, 4.0, 4.25, 4.406_25, 4.6, 4.756] {
                    let r = digital.response(f * 1e6, fs).norm();
                    let want = bell_gain(16.0, f);
                    let want = if inverse { 1.0 / want } else { want };
                    assert!((r / want - 1.0).abs() < tolerance, "{fs} {f}: {r}");
                }
            }
        }
        // The analog section is the formula.
        let s = bell_section(16.0, false);
        for f in [3.9, 4.25, 4.406_25, 4.756] {
            let r = s.response(f * 1e6).norm();
            assert!((r - bell_gain(16.0, f)).abs() < 1e-9, "{f}: {r}");
            let inv = bell_section(16.0, true).response(f * 1e6).norm();
            assert!((r * inv - 1.0).abs() < 1e-9);
        }
        // The phase pattern: 0, 0, ½ and inverted on the next field.
        let p: Vec<f64> = (0..6).map(|l| start_phase(l, 0)).collect();
        assert_eq!(p, [0.0, 0.0, 0.5, 0.0, 0.0, 0.5]);
        let q: Vec<f64> = (0..3).map(|l| start_phase(l, 1)).collect();
        assert_eq!(q, [0.5, 0.5, 0.0]);
    }
}
