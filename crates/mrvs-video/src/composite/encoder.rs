//! Component to composite or S-Video.

use mrvs_core::signal::{AnalogField, SignalForm};
use mrvs_dsp::fir::{Fir, FirScratch};
use mrvs_dsp::math::sin_cos_turns;
use rayon::prelude::*;

use super::{Axes, Encoder};
use crate::colour::{Matrix, iq_to_uv, pbpr_to_uv, uv_to_iq};
use crate::encode::{modulate, v_switch};
use crate::raster::ActiveLine;

impl Encoder {
    /// Y′, Pb and Pr (normalised) at each sample of line `n`'s active window, from the
    /// component input (matrixed from RGB).
    pub(super) fn picture(
        &self,
        input: &AnalogField,
        n: u32,
        active: &ActiveLine,
    ) -> Vec<(usize, [f64; 3])> {
        let levels = self.input.levels;
        let in_span = levels.white_v - levels.black_v;
        let rgb = self.input.form == SignalForm::Rgb;
        let read = |ch: usize, i: usize| f64::from(input.line(ch, n)[i]);
        self.raster
            .gate_samples(active)
            .map(|i| {
                // A pedestal (setup) rises and falls with the blanking gate.
                let black = if levels.black_v == 0.0 {
                    0.0
                } else {
                    levels.black_v * self.raster.gate(active, self.raster.time_us(i))
                };
                let i = i as usize;
                let ypbpr = if rgb {
                    let c = |ch| (read(ch, i) - black) / in_span;
                    Matrix::BT601.to_ypbpr([c(0), c(1), c(2)])
                } else {
                    [
                        (read(0, i) - black) / in_span,
                        levels.volts_to_colour_difference(read(1, i)),
                        levels.volts_to_colour_difference(read(2, i)),
                    ]
                };
                (i, ypbpr)
            })
            .collect()
    }

    /// Encodes component `input` into `out` (which is blank): picture, burst and sync. With no
    /// `chroma` filters (B/W) there is luma only.
    pub(super) fn encode(
        &self,
        input: &AnalogField,
        out: &mut AnalogField,
        chroma: Option<&[Fir; 2]>,
        luma: Option<&Fir>,
        notch: Option<&Fir>,
    ) {
        let system = self.output.color_system.expect("an encoded output");
        let fim = input.field_in_frame();
        let spl = input.samples_per_line() as usize;
        let iq = self.spec.axes == Axes::Iq;
        let e = self.spec.errors;
        let hue = e.hue_deg / 360.0;
        let pedestal = self.pedestal_v + e.black_level_ire * self.output.levels.ire_v;
        let span = self.span_v;

        let rendered: Vec<Option<(Vec<f32>, Vec<f32>)>> = (0..input.line_count())
            .into_par_iter()
            .map_init(FirScratch::default, |scratch, n| {
                let line = self.raster.frame_line(fim, n);
                let gate = self.gate(line)?;
                let active = self.raster.active(line)?;
                // The picture, from the input's active window (which has no sync).
                let (mut y, mut a, mut b) = (vec![0.0f32; spl], vec![0.0f32; spl], vec![0.0; spl]);
                for (i, ypbpr) in self.picture(input, n, &active) {
                    let (u, v) = pbpr_to_uv(ypbpr[1], ypbpr[2]);
                    let (p, q) = if iq { uv_to_iq(u, v) } else { (u, v) };
                    y[i] = ypbpr[0] as f32;
                    a[i] = p as f32;
                    b[i] = q as f32;
                }
                let mut tmp = vec![0.0f32; spl];
                let mut filter = |fir: &Fir, x: &mut Vec<f32>| {
                    fir.apply(x, &mut tmp, scratch);
                    std::mem::swap(x, &mut tmp);
                };
                if let Some(chroma) = chroma {
                    filter(&chroma[0], &mut a);
                    filter(&chroma[1], &mut b);
                }
                if let Some(fir) = luma {
                    filter(fir, &mut y);
                }
                if let Some(fir) = notch {
                    filter(fir, &mut y);
                }
                // Modulation, blanking, setup and levels.
                let abs = input.absolute_line(n);
                let switch = v_switch(system, abs);
                // The subcarrier is the encoder's own, steady in absolute time: a line moved
                // by a time-base error takes its chroma phase with it, as its burst does.
                let steady = self
                    .raster
                    .subcarrier_turns(system, input.timing_offsets()[n as usize]);
                let (mut lum, mut chr) = (vec![0.0f32; spl], vec![0.0f32; spl]);
                for i in 0..spl {
                    let g = f64::from(gate[i]);
                    if g == 0.0 {
                        continue;
                    }
                    lum[i] = (g * (e.video_level * span * f64::from(y[i]) + pedestal)) as f32;
                    if chroma.is_none() {
                        continue;
                    }
                    let (p, q) = (f64::from(a[i]), f64::from(b[i]));
                    let (u, v) = if iq { iq_to_uv(p, q) } else { (p, q) };
                    let turns = system
                        .subcarrier_phase_at(abs, i as u32, spl as u32)
                        .expect("a QAM system")
                        + hue
                        + steady;
                    let (s, c) = sin_cos_turns((turns - libm::floor(turns)) as f32);
                    let c_v = span
                        * e.chroma_level
                        * modulate(u, v, (f64::from(s), f64::from(c)), switch);
                    chr[i] = (g * e.video_level * c_v) as f32;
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
        self.raster
            .write_steady_burst(out, self.chroma_channel(), e.burst_level);
        self.raster.write_sync_scaled(out, e.sync_level);
    }
}
