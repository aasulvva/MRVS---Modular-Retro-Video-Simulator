//! SECAM decoding (ITU-R BT.470-6 / BT.1700) and the SECAM Y/C split.
//!
//! The chroma band is band-passed, its bell pre-emphasis undone by the cloche, and its
//! frequency measured by a quadrature demodulator, which ignores amplitude (the limiter) and
//! constant phase (so a hue error does nothing). Each line's frequency becomes D'R or D'B by
//! the line identification, then goes through the low-frequency de-emphasis and the chroma
//! low-pass. A 1H delay line gives every line the other colour difference from the line
//! before. Luma is the input through a trap around the subcarrier (composite) or Y (S-Video).
//!
//! Noise near the FM threshold makes phase clicks in the demodulator (sparkles), and composite
//! luma detail inside the chroma band reaches it as coloured streaks ("fire").

use std::f64::consts::PI;
use std::ops::Range;

use mrvs_core::CoreError;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm};
use mrvs_dsp::emphasis::LinearEmphasis;
use mrvs_dsp::fir::{Fir, FirScratch};
use mrvs_dsp::fm::{DemodScratch, FmMap, QuadratureDemod};
use mrvs_dsp::iir::Cascade;
use rayon::prelude::*;

use super::sync::{self, SyncSeparator};
use super::{DecoderSpec, assemble};
use crate::analog_out::{Lowpass, Shape};
use crate::composite::secam::{
    DB_PER_PB, DR_PER_PR, F_MAX_MHZ, F_MIN_MHZ, LF_GAIN, LF_ZERO_HZ, M0, SUBCARRIER_START_US,
    bell_filter, carrier, is_bottle_line, is_dr_line,
};
use crate::raster::Raster;
use crate::shapes::bar;

/// How a SECAM decoder tells D'R lines from D'B lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SecamIdent {
    /// From the rest frequency on each line's back porch, as later sets did.
    #[default]
    Horizontal,
    /// From the identification ("bottle") lines in the vertical interval, as early sets did:
    /// without them, no colour.
    Vertical,
    /// A free-running line switch that locked the wrong way: D'R and D'B trade places.
    Swapped,
}

/// A SECAM decoder's own settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SecamDecode {
    pub ident: SecamIdent,
    /// The quality factor of the cloche that undoes the bell pre-emphasis: 16 in the standard.
    pub cloche_q: f64,
}

impl Default for SecamDecode {
    fn default() -> Self {
        SecamDecode {
            ident: SecamIdent::default(),
            cloche_q: 16.0,
        }
    }
}

/// The chroma band the decoder and the splitter take, MHz.
pub(super) const BAND_MHZ: (f64, f64) = (3.3, 5.4);
/// Halfway between the rest frequencies: above it a porch is D'R, below it D'B, MHz.
const MID_MHZ: f64 = 4.328;
/// The demodulator keeps this much either side of [`MID_MHZ`], MHz.
const DEMOD_HALF_MHZ: f64 = 0.9;
/// A porch only votes when its frequency is at least this far from [`MID_MHZ`], MHz.
const VOTE_MARGIN_MHZ: f64 = 0.04;
/// A porch only votes when its subcarrier is at least this fraction of nominal (there is one).
const VOTE_LEVEL: f64 = 0.05;
/// Where the bottle lines are measured, µs from 0H.
const BOTTLE_WINDOW_US: (f64, f64) = (35.0, 55.0);
/// The vertical identification needs this many bottle lines in a field.
const MIN_BOTTLES: usize = 3;
/// The splitter's C starts here (before the subcarrier keys on), µs from 0H.
const SPLIT_START_US: f64 = 5.0;

/// The band-pass for SECAM's chroma at `fs_hz`.
pub(super) fn band(fs_hz: f64) -> Fir {
    Fir::bandpass(fs_hz, BAND_MHZ.0 * 1e6, BAND_MHZ.1 * 1e6, 0.6e6, 50.0)
}

/// One line's demodulated chroma.
struct Front {
    /// The instantaneous frequency, MHz.
    mhz: Vec<f32>,
    /// The mean frequency over the porch window, MHz.
    porch_mhz: f64,
    /// The subcarrier amplitude over the porch window after the cloche, volts.
    porch_v: f64,
    /// On a bottle line, the mean frequency (MHz) and the amplitude (volts) over
    /// [`BOTTLE_WINDOW_US`].
    bottle: Option<(f64, f64)>,
}

/// A SECAM decoder (composite or S-Video to YPbPr).
pub(super) struct SecamDecoder {
    in_raster: Raster,
    out_raster: Raster,
    output: AnalogFormat,
    sync: SyncSeparator,
    band: Fir,
    cloche: Cascade,
    demod: QuadratureDemod,
    de: LinearEmphasis,
    lowpass: Fir,
    /// The luma trap, on composite.
    trap: Option<Fir>,
    ident: SecamIdent,
    /// Whether the line switch is the other way from [`is_dr_line`].
    swap: bool,
    killer: f64,
    /// The killer turns colour back on above `killer × hysteresis`.
    hysteresis: f64,
    killed: bool,
    /// The subcarrier's amplitude after the cloche on a standard signal, volts.
    nominal_v: f64,
    span_v: f64,
    /// Where luma is clamped (samples).
    porch: Range<usize>,
    /// Where the porch's subcarrier is measured (samples).
    sc_porch: Range<usize>,
    bottle: Range<usize>,
}

impl SecamDecoder {
    pub fn new(
        raster: Raster,
        output: AnalogFormat,
        spec: &DecoderSpec,
    ) -> Result<Self, CoreError> {
        let q = spec.secam.cloche_q;
        if q.is_nan() || q <= 1.26 {
            return Err(CoreError::InvalidFormat(format!(
                "the SECAM cloche Q {q} must be above 1.26"
            )));
        }
        let input = *raster.format();
        let fs_mhz = raster.fs_mhz();
        let fs = fs_mhz * 1e6;
        let lp = Lowpass::new(Shape::Gaussian, spec.chroma_bandwidth_mhz);
        lp.check(fs_mhz)?;
        let levels = input.levels;
        let span_v = levels.white_v - levels.black_v;
        let samples = |(a, b): (f64, f64)| {
            (libm::ceil(a * fs_mhz) as usize)..(libm::floor(b * fs_mhz) as usize)
        };
        let active = raster.active_start_us();
        Ok(SecamDecoder {
            out_raster: Raster::new(output)?,
            output,
            sync: SyncSeparator::new(raster.clone(), spec.h_pll_lines, spec.v_integrator_us),
            band: band(fs),
            cloche: bell_filter(q, true, fs),
            demod: QuadratureDemod::new(
                fs,
                FmMap::new((0.0, 0.0), (1.0, 1e6)),
                MID_MHZ * 1e6,
                DEMOD_HALF_MHZ * 1e6,
            ),
            de: LinearEmphasis::de(
                fs,
                1.0 / (2.0 * PI * LF_ZERO_HZ),
                20.0 * libm::log10(LF_GAIN),
            ),
            lowpass: lp.fir(fs_mhz),
            trap: (input.form == SignalForm::Composite)
                .then(|| Fir::notch(fs, MID_MHZ * 1e6, 1.2e6, 1.0e6, 40.0)),
            ident: spec.secam.ident,
            swap: spec.secam.ident == SecamIdent::Swapped,
            killer: spec.killer_percent / 100.0,
            hysteresis: 1.0 + spec.killer_hysteresis_percent / 100.0,
            killed: false,
            nominal_v: M0 * span_v,
            span_v,
            porch: samples(sync::porch_window(&raster)),
            sc_porch: samples((SUBCARRIER_START_US + 1.0, active - 0.3)),
            bottle: samples(BOTTLE_WINDOW_US),
            in_raster: raster,
        })
    }

    pub fn format(&self) -> AnalogFormat {
        self.output
    }

    /// Band-pass, cloche and demodulator on every line with picture or a bottle.
    fn front(&self, field: &AnalogField) -> Vec<Option<Front>> {
        let fim = field.field_in_frame();
        let ch = usize::from(field.format().form == SignalForm::SVideo);
        let mean = |x: &[f32], r: &Range<usize>| {
            x[r.clone()].iter().map(|v| f64::from(*v)).sum::<f64>() / r.len().max(1) as f64
        };
        (0..field.line_count())
            .into_par_iter()
            .map_init(
                || (FirScratch::default(), DemodScratch::default()),
                |(fir, demod), n| {
                    let line = self.in_raster.frame_line(fim, n);
                    let bottle = is_bottle_line(line);
                    if self.in_raster.active(line).is_none() && !bottle {
                        return None;
                    }
                    let x = field.line(ch, n);
                    let mut c = vec![0.0f32; x.len()];
                    self.band.apply(x, &mut c, fir);
                    let mut flat = vec![0.0f32; x.len()];
                    self.cloche.apply(&c, &mut flat);
                    let mut mhz = vec![0.0f32; x.len()];
                    self.demod.demod(&flat, &mut mhz, demod);
                    let amplitude = |r: &Range<usize>| {
                        let power = flat[r.clone()]
                            .iter()
                            .map(|v| f64::from(*v).powi(2))
                            .sum::<f64>()
                            / r.len().max(1) as f64;
                        libm::sqrt(2.0 * power)
                    };
                    Some(Front {
                        porch_mhz: mean(&mhz, &self.sc_porch),
                        porch_v: amplitude(&self.sc_porch),
                        bottle: bottle.then(|| (mean(&mhz, &self.bottle), amplitude(&self.bottle))),
                        mhz,
                    })
                },
            )
            .collect()
    }

    /// Sets the line switch from this field's identification; returns whether it was found.
    fn identify(&mut self, field: &AnalogField, fronts: &[Option<Front>]) -> bool {
        let fim = field.field_in_frame();
        let (mut agree, mut disagree) = (0usize, 0usize);
        for (n, front) in fronts.iter().enumerate() {
            let Some(front) = front else { continue };
            let line = self.in_raster.frame_line(fim, n as u32);
            let dr = match self.ident {
                SecamIdent::Swapped => return true,
                SecamIdent::Horizontal => {
                    if self.in_raster.active(line).is_none()
                        || front.porch_v < VOTE_LEVEL * self.nominal_v
                        || (front.porch_mhz - MID_MHZ).abs() < VOTE_MARGIN_MHZ
                    {
                        continue;
                    }
                    front.porch_mhz > MID_MHZ
                }
                SecamIdent::Vertical => match front.bottle {
                    Some((f, v)) if v >= VOTE_LEVEL * self.nominal_v => {
                        if f > F_MAX_MHZ - 0.15 {
                            true
                        } else if f < F_MIN_MHZ + 0.15 {
                            false
                        } else {
                            continue;
                        }
                    }
                    _ => continue,
                },
            };
            let expected = is_dr_line(field.absolute_line(n as u32)) != self.swap;
            if dr == expected {
                agree += 1;
            } else {
                disagree += 1;
            }
        }
        if disagree > agree {
            self.swap = !self.swap;
        }
        let votes = agree + disagree;
        match self.ident {
            SecamIdent::Vertical => votes >= MIN_BOTTLES,
            _ => votes > 0,
        }
    }

    pub fn decode(&mut self, field: &AnalogField) -> AnalogField {
        let sync = self.sync.process(field);
        let fronts = self.front(field);
        let identified = self.identify(field, &fronts);
        // The killer, on the porch's subcarrier, with hysteresis.
        let (sum, count) = fronts
            .iter()
            .flatten()
            .fold((0.0, 0usize), |(s, c), f| (s + f.porch_v, c + 1));
        let level = if count == 0 { 0.0 } else { sum / count as f64 };
        if self.killer > 0.0 {
            if level < self.killer * self.nominal_v {
                self.killed = true;
            } else if level > self.hysteresis * self.killer * self.nominal_v {
                self.killed = false;
            }
        }
        let colour = identified && !self.killed;
        let fim = field.field_in_frame();
        let spl = field.samples_per_line() as usize;
        let start = self.sc_porch.start.min(spl);
        let swap = self.swap;
        // Each picture line's colour difference, normalised (±0.5): (is D'R, Pr or Pb).
        let differences: Vec<Option<(bool, Vec<f32>)>> = fronts
            .par_iter()
            .enumerate()
            .map_init(FirScratch::default, |scratch, (n, front)| {
                let front = front.as_ref()?;
                let line = self.in_raster.frame_line(fim, n as u32);
                self.in_raster.active(line)?;
                let dr = is_dr_line(field.absolute_line(n as u32)) != swap;
                if !colour {
                    return Some((dr, vec![0.0; spl]));
                }
                let (f0, df) = carrier(dr);
                let per = if dr { DR_PER_PR } else { DB_PER_PB };
                let mut d = vec![0.0f32; spl];
                for i in start..spl {
                    d[i] = ((f64::from(front.mhz[i]) - f0) / df) as f32;
                }
                let mut tmp = vec![0.0f32; spl];
                self.de.apply(&d, &mut tmp);
                self.lowpass.apply(&tmp, &mut d, scratch);
                d.iter_mut().for_each(|v| *v = (f64::from(*v) / per) as f32);
                Some((dr, d))
            })
            .collect();
        let out_levels = self.output.levels;
        let scale = (out_levels.white_v - out_levels.black_v) / self.span_v;
        let decoded: Vec<Option<[Vec<f32>; 3]>> = (0..field.line_count() as usize)
            .into_par_iter()
            .map_init(FirScratch::default, |scratch, n| {
                let (dr, own) = differences[n].as_ref()?;
                let line = self.in_raster.frame_line(fim, n as u32);
                let active = self.out_raster.active(line)?;
                // The 1H delay line: the other colour difference from the line before.
                let other = n
                    .checked_sub(1)
                    .and_then(|m| differences[m].as_ref())
                    .filter(|(d, _)| d != dr)
                    .map(|(_, v)| v.as_slice());
                let (pr, pb) = if *dr {
                    (Some(own.as_slice()), other)
                } else {
                    (other, Some(own.as_slice()))
                };
                let x = field.line(0, n as u32);
                let y = match &self.trap {
                    Some(trap) => {
                        let mut y = vec![0.0f32; spl];
                        trap.apply(x, &mut y, scratch);
                        y
                    }
                    None => x.to_vec(),
                };
                let porch = self.porch.start.min(spl)..self.porch.end.min(spl);
                let clamp = if porch.is_empty() {
                    0.0
                } else {
                    y[porch.clone()].iter().map(|v| f64::from(*v)).sum::<f64>() / porch.len() as f64
                };
                let (mut y_out, mut pb_out, mut pr_out) =
                    (vec![0.0f32; spl], vec![0.0f32; spl], vec![0.0f32; spl]);
                let volts = |c: Option<&[f32]>, i: usize| {
                    c.map_or(0.0, |c| {
                        out_levels.colour_difference_to_volts(f64::from(c[i]))
                    })
                };
                for i in self.out_raster.gate_samples(&active) {
                    let i = i as usize;
                    let g = self
                        .out_raster
                        .gate(&active, self.out_raster.time_us(i as u32));
                    y_out[i] = (g * (f64::from(y[i]) - clamp) * scale) as f32;
                    pb_out[i] = (g * volts(pb, i)) as f32;
                    pr_out[i] = (g * volts(pr, i)) as f32;
                }
                Some([y_out, pb_out, pr_out])
            })
            .collect();
        assemble(&self.out_raster, self.output, field, &decoded, &sync)
    }
}

/// The SECAM Y/C split: C is the chroma band from just before the subcarrier keys on to the
/// end of each line with sync (the porch's subcarrier and the bottles included); Y the rest.
pub(super) fn split(
    raster: &Raster,
    band: &Fir,
    output: AnalogFormat,
    field: &AnalogField,
) -> AnalogField {
    let fim = field.field_in_frame();
    let line_end = raster.line_us() - 0.2;
    let lines: Vec<(Vec<f32>, Vec<f32>)> = (0..field.line_count())
        .into_par_iter()
        .map_init(FirScratch::default, |scratch, n| {
            let x = field.line(0, n);
            let mut c = vec![0.0f32; x.len()];
            if raster.has_hsync(raster.frame_line(fim, n)) {
                band.apply(x, &mut c, scratch);
                for (i, v) in c.iter_mut().enumerate() {
                    *v *= bar(raster.time_us(i as u32), SPLIT_START_US, line_end, 0.3) as f32;
                }
            }
            let y = x.iter().zip(&c).map(|(a, b)| a - b).collect();
            (y, c)
        })
        .collect();
    let mut out =
        AnalogField::new(output, field.field_index()).expect("the output format is valid");
    for (n, (y, c)) in lines.into_iter().enumerate() {
        out.line_mut(0, n as u32).copy_from_slice(&y);
        out.line_mut(1, n as u32).copy_from_slice(&c);
    }
    out.copy_playback_from(field);
    out
}
