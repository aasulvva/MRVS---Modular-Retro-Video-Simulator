//! Errors on an encoded (composite or S-Video) signal.

use mrvs_core::signal::{AnalogField, SignalForm};
use mrvs_dsp::fir::{Fir, FirScratch};
use mrvs_dsp::hilbert::Hilbert;
use mrvs_dsp::math::sin_cos_turns;
use mrvs_dsp::resample::Interpolator;
use rayon::prelude::*;

use super::Encoder;

impl Encoder {
    /// Applies the errors to encoded `input`, into `out` (which is blank).
    pub(super) fn link(
        &self,
        input: &AnalogField,
        out: &mut AnalogField,
        band: Option<&Fir>,
        tools: (&Hilbert, &Interpolator),
        luma: Option<&Fir>,
    ) {
        let fim = input.field_in_frame();
        let spl = input.samples_per_line() as usize;
        let e = self.spec.errors;
        let svideo_in = self.input.form == SignalForm::SVideo;
        let offset = (e.black_level_ire * self.output.levels.ire_v) as f32;
        let gain = (e.video_level - 1.0) as f32;
        let burst = self.raster.burst_samples();

        let processed: Vec<(Vec<f32>, Option<Vec<f32>>)> = (0..input.line_count())
            .into_par_iter()
            .map_init(FirScratch::default, |scratch, n| {
                let line = self.raster.frame_line(fim, n);
                let mut y = input.line(0, n).to_vec();
                let mut c = svideo_in.then(|| input.line(1, n).to_vec());
                if let Some(gate) = self.gate(line) {
                    if e.chroma_changes() {
                        let target = c.as_mut().unwrap_or(&mut y);
                        let chroma = match band {
                            Some(bp) => {
                                let mut x = vec![0.0f32; spl];
                                bp.apply(target, &mut x, scratch);
                                x
                            }
                            None => target.clone(),
                        };
                        let abs = input.absolute_line(n);
                        self.change_chroma(target, &chroma, &gate, abs, tools, scratch);
                    }
                    for (i, g) in gate.iter().enumerate() {
                        if *g == 0.0 {
                            continue;
                        }
                        y[i] += g * (gain * y[i] + offset);
                        if let Some(c) = c.as_mut() {
                            c[i] += g * gain * c[i];
                        }
                    }
                }
                if e.burst_level != 1.0 && self.raster.has_hsync(line) {
                    let target = c.as_mut().unwrap_or(&mut y);
                    for i in burst.clone() {
                        target[i as usize] *= e.burst_level as f32;
                    }
                }
                if let Some(fir) = luma {
                    let mut x = vec![0.0f32; spl];
                    fir.apply(&y, &mut x, scratch);
                    y = x;
                }
                (y, c)
            })
            .collect();

        let svideo_out = self.output.form == SignalForm::SVideo;
        for (n, (y, c)) in processed.into_iter().enumerate() {
            let n = n as u32;
            match (svideo_out, c) {
                (true, Some(c)) => {
                    out.line_mut(0, n).copy_from_slice(&y);
                    out.line_mut(1, n).copy_from_slice(&c);
                }
                (false, Some(c)) => {
                    for ((o, a), b) in out.line_mut(0, n).iter_mut().zip(&y).zip(&c) {
                        *o = a + b;
                    }
                }
                (_, None) => out.line_mut(0, n).copy_from_slice(&y),
            }
        }
        if e.sync_level != 1.0 {
            self.raster.write_sync_scaled(out, e.sync_level - 1.0);
        }
    }
}

impl Encoder {
    /// Changes the chroma (`chroma`: the chroma part of `target`) in the active window, where
    /// `gate` is open: its level, phase and delay. `target` gets the difference.
    ///
    /// With the analytic signal a = x + j·H{x}, a phase change θ is Re{a·e^{jθ}}. A delay moves
    /// the envelope only: a is brought to baseband with the exact subcarrier phase, delayed
    /// there, and put back, so the phase against the burst (the hue) doesn't change.
    fn change_chroma(
        &self,
        target: &mut [f32],
        chroma: &[f32],
        gate: &[f32],
        abs: u64,
        (hilbert, interpolator): (&Hilbert, &Interpolator),
        scratch: &mut FirScratch,
    ) {
        let e = self.spec.errors;
        let spl = chroma.len();
        let (sin, cos) = libm::sincos(e.hue_deg.to_radians());
        if e.chroma_delay_ns == 0.0 {
            let mut h = vec![0.0f32; spl];
            hilbert.apply(chroma, &mut h, scratch);
            for i in 0..spl {
                let g = f64::from(gate[i]);
                if g == 0.0 {
                    continue;
                }
                let (x, hx) = (f64::from(chroma[i]), f64::from(h[i]));
                // x = A sin(ωt + φ), H{x} = −A cos(ωt + φ):
                // A sin(ωt + φ + θ) = x cos θ − H{x} sin θ.
                let rotated = e.chroma_level * (x * cos - hx * sin);
                target[i] += (g * (rotated - x)) as f32;
            }
            return;
        }
        // The active window's chroma, its analytic signal, and that at baseband.
        let system = self.output.color_system.expect("an encoded signal");
        let spl_u = spl as u32;
        let carrier: Vec<(f32, f32)> = (0..spl)
            .map(|i| {
                let turns = system
                    .subcarrier_phase_at(abs, i as u32, spl_u)
                    .expect("a QAM system");
                sin_cos_turns(turns as f32)
            })
            .collect();
        let x: Vec<f32> = chroma.iter().zip(gate).map(|(c, g)| c * g).collect();
        let mut h = vec![0.0f32; spl];
        hilbert.apply(&x, &mut h, scratch);
        let (mut re, mut im) = (vec![0.0f32; spl], vec![0.0f32; spl]);
        for i in 0..spl {
            let (s, c) = carrier[i];
            // a · e^{−jωt}
            re[i] = x[i] * c + h[i] * s;
            im[i] = h[i] * c - x[i] * s;
        }
        let delay = e.chroma_delay_ns / 1000.0 * self.raster.fs_mhz();
        let (mut dre, mut dim) = (vec![0.0f32; spl], vec![0.0f32; spl]);
        interpolator.fractional_delay(&re, delay, &mut dre);
        interpolator.fractional_delay(&im, delay, &mut dim);
        for i in 0..spl {
            let (s, c) = carrier[i];
            // Back on the subcarrier, then the level and phase.
            let (a_re, a_im) = (
                f64::from(dre[i] * c - dim[i] * s),
                f64::from(dre[i] * s + dim[i] * c),
            );
            let changed = e.chroma_level * (a_re * cos - a_im * sin);
            target[i] += changed as f32 - x[i];
        }
    }
}
