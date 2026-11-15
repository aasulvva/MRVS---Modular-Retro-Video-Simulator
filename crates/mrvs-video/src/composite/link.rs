//! Errors on an encoded (composite or S-Video) signal.

use mrvs_core::signal::{AnalogField, SignalForm};
use mrvs_dsp::fir::{Fir, FirScratch};
use mrvs_dsp::hilbert::Hilbert;
use rayon::prelude::*;

use super::Encoder;

impl Encoder {
    /// Applies the errors to encoded `input`, into `out` (which is blank).
    pub(super) fn link(
        &self,
        input: &AnalogField,
        out: &mut AnalogField,
        band: Option<&Fir>,
        hilbert: &Hilbert,
        luma: Option<&Fir>,
    ) {
        let fim = input.field_in_frame();
        let spl = input.samples_per_line() as usize;
        let e = self.spec.errors;
        let svideo_in = self.input.form == SignalForm::SVideo;
        let offset = (e.black_level_ire * self.output.levels.ire_v) as f32;
        let gain = (e.video_level - 1.0) as f32;
        let (sin, cos) = libm::sincos(e.hue_deg.to_radians());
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
                        let mut h = vec![0.0f32; spl];
                        hilbert.apply(&chroma, &mut h, scratch);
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
