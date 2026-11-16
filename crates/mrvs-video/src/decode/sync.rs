//! Sync separation: the slicer, the horizontal PLL and the vertical integrator.
//!
//! The samples are on the line-locked grid and a line's real timing is its timing offset, so
//! the slicer's reading is the leading sync edge found in the samples (which noise moves) plus
//! the offset. The H-PLL follows those readings with its time constant; what it doesn't follow
//! is left in the output's timing offsets, where a display or the ADC sees it.

use mrvs_core::signal::AnalogField;
use mrvs_dsp::fir::Fir;
use mrvs_dsp::pll::TrackingLoop;

use crate::raster::Raster;

/// The sync slicer: where each line's leading sync edge is, on the signal low-passed as a sync
/// separator sees it, calibrated on clean sync. The decoder and the TBC share it.
#[derive(Debug, Clone)]
pub(crate) struct SyncSlicer {
    raster: Raster,
    /// The channel carrying (composite) sync.
    channel: usize,
    /// Where the slicer finds a clean edge, in samples from the nominal 0H (its interpolation
    /// bias).
    reference_edge: f64,
    /// The slicer's low-pass (a sync separator doesn't see the full video band).
    lowpass: Fir,
    /// The porch (clamp) and sync-tip windows, in samples.
    porch: std::ops::Range<usize>,
    tip: std::ops::Range<usize>,
}

impl SyncSlicer {
    pub fn new(raster: Raster) -> SyncSlicer {
        let fs = raster.fs_mhz();
        let timing = *raster.timing();
        let window = |a: f64, b: f64| (libm::ceil(a * fs) as usize)..(libm::floor(b * fs) as usize);
        let porch = porch_window(&raster);
        let mut s = SyncSlicer {
            channel: raster.sync_channels()[0],
            reference_edge: 0.0,
            lowpass: Fir::lowpass(fs * 1e6, 1.5e6, 1.0e6, 40.0),
            porch: window(porch.0, porch.1),
            tip: window(1.0, timing.sync_us - 1.0),
            raster,
        };
        let format = *s.raster.format();
        if let Ok(mut clean) = AnalogField::new(format, 0) {
            s.raster.write_sync(&mut clean);
            if let Some(edge) = s.edge(&clean, 100.min(clean.line_count() - 1)) {
                s.reference_edge = edge;
            }
        }
        s
    }

    /// Line `n`'s timing as the slicer reads it: its edge less a clean edge's, plus the line's
    /// timing offset, in samples. `None` where no edge is found.
    pub fn reading(&self, field: &AnalogField, n: u32) -> Option<f64> {
        self.edge(field, n)
            .map(|edge| edge - self.reference_edge + f64::from(field.timing_offsets()[n as usize]))
    }

    /// The sync tip and blanking (back porch) levels of line `n`.
    pub fn levels(&self, field: &AnalogField, n: u32) -> (f64, f64) {
        let x = field.line(self.channel, n);
        let mean = |r: &std::ops::Range<usize>| {
            let r = r.start.min(x.len())..r.end.min(x.len());
            if r.is_empty() {
                return 0.0;
            }
            x[r.clone()].iter().map(|v| f64::from(*v)).sum::<f64>() / r.len() as f64
        };
        (mean(&self.tip), mean(&self.porch))
    }

    /// The interpolated crossing of the leading sync edge of line `n` through the mid level of
    /// its sync tip and back porch, in samples from the line's nominal start, on the signal
    /// low-passed as a sync separator sees it.
    pub fn edge(&self, field: &AnalogField, n: u32) -> Option<f64> {
        let (tip, blank) = self.levels(field, n);
        let level = (tip + blank) / 2.0;
        let x = field.channel(self.channel);
        let spl = field.samples_per_line() as usize;
        // From half the front porch before 0H (not into the previous line's picture, whose
        // chroma can reach below the slice level) to a microsecond after it.
        let fs = self.raster.fs_mhz();
        let before = (0.5 * self.raster.timing().front_porch_us * fs) as usize;
        let after = fs as usize;
        let pad = self.lowpass.taps().len();
        let s = n as usize * spl;
        let (a, b) = (
            s.saturating_sub(before + pad),
            (s + after + pad).min(x.len()),
        );
        let y = self.lowpass.apply_vec(&x[a..b]);
        let from = s.saturating_sub(before) - a;
        let to = (s + after).min(b - 1) - a;
        (from..to).find_map(|k| {
            let (p, q) = (f64::from(y[k]), f64::from(y[k + 1]));
            (p > level && q <= level).then(|| (k + a) as f64 + (p - level) / (p - q) - s as f64)
        })
    }
}

/// The slicer, H-PLL and V integrator, run over the fields in order.
#[derive(Debug, Clone)]
pub(super) struct SyncSeparator {
    raster: Raster,
    slicer: SyncSlicer,
    h_pll: TrackingLoop,
    /// The V integrator's per-sample coefficient and its state.
    v_coeff: f64,
    v_state: f64,
    /// Where a clean field's vertical sync is detected, in samples from the field start, per
    /// field parity.
    v_nominal: [Option<f64>; 2],
}

/// What sync separation found in one field.
#[derive(Debug, Clone)]
pub(super) struct SyncResult {
    /// The output's timing offsets: what the H-PLL didn't follow, in samples.
    pub offsets: Vec<f32>,
    /// How many lines the picture moves up (the vertical sync was found late by this many).
    pub shift: i32,
}

impl SyncSeparator {
    pub fn new(raster: Raster, h_pll_lines: f64, v_integrator_us: f64) -> SyncSeparator {
        let fs = raster.fs_mhz();
        let mut s = SyncSeparator {
            slicer: SyncSlicer::new(raster.clone()),
            h_pll: TrackingLoop::with_time_constant(h_pll_lines),
            v_coeff: 1.0 - libm::exp(-1.0 / (v_integrator_us * fs)),
            v_state: 0.0,
            v_nominal: [None, None],
            raster,
        };
        // Calibrate each parity's vertical detection on clean sync.
        let format = *s.raster.format();
        for index in 0..2 {
            let Ok(mut clean) = AnalogField::new(format, index) else {
                continue;
            };
            s.raster.write_sync(&mut clean);
            let parity = clean.field_in_frame();
            let level = format.levels.sync_tip_v / 2.0;
            let (found, _) = s.integrate(&clean, level, 0.0);
            s.v_nominal[parity] = found;
            if !format.line_standard.is_interlaced() {
                s.v_nominal[1] = found;
            }
        }
        s
    }

    /// Runs sync separation over the next field.
    pub fn process(&mut self, field: &AnalogField) -> SyncResult {
        let fim = field.field_in_frame();
        let mut offsets = vec![0.0f32; field.line_count() as usize];
        let (mut tips, mut blanks) = (0.0, 0.0);
        let mut count = 0;
        for n in 0..field.line_count() {
            let tau = f64::from(field.timing_offsets()[n as usize]);
            let line = self.raster.frame_line(fim, n);
            let reading = if n > 0 && self.raster.has_hsync(line) {
                self.slicer.reading(field, n).inspect(|_| {
                    let (tip, blank) = self.slicer.levels(field, n);
                    tips += tip;
                    blanks += blank;
                    count += 1;
                })
            } else {
                None
            };
            let estimate = match reading {
                Some(t) => self.h_pll.update(t),
                None => self.h_pll.hold(),
            };
            offsets[n as usize] = (tau - estimate) as f32;
        }
        let level = if count > 0 {
            (tips + blanks) / (2.0 * f64::from(count))
        } else {
            self.raster.format().levels.sync_tip_v / 2.0
        };
        let (found, state) = self.integrate(field, level, self.v_state);
        self.v_state = state;
        let spl = f64::from(field.samples_per_line());
        let shift = match (found, self.v_nominal[fim]) {
            (Some(t), Some(nominal)) => {
                let lines = (t - nominal) / spl;
                if lines.abs() >= 0.5 {
                    libm::round(lines) as i32
                } else {
                    0
                }
            }
            _ => 0,
        };
        SyncResult { offsets, shift }
    }

    /// Runs the V integrator over `field` from `state`, slicing at `level`: returns where it
    /// first crossed half way up (in samples from the field start), and its final state.
    fn integrate(&self, field: &AnalogField, level: f64, mut state: f64) -> (Option<f64>, f64) {
        let mut found = None;
        let level = level as f32;
        let mut below_half = state < 0.5;
        for (i, v) in field.channel(0).iter().enumerate() {
            let sliced = if *v < level { 1.0 } else { 0.0 };
            state += self.v_coeff * (sliced - state);
            if below_half && state >= 0.5 {
                if found.is_none() {
                    found = Some(i as f64);
                }
                below_half = false;
            } else if state < 0.5 {
                below_half = true;
            }
        }
        (found, state)
    }
}

/// The back porch after the burst, in µs from 0H: where the decoder clamps.
pub(crate) fn porch_window(raster: &Raster) -> (f64, f64) {
    let active = raster.active_start_us();
    let burst_end = raster
        .format()
        .color_system
        .and_then(|s| {
            s.burst()
                .zip(s.fsc())
                .map(|(b, fsc)| b.start_us + b.cycles / (fsc.to_f64() / 1e6))
        })
        .unwrap_or(raster.timing().sync_us + 0.5);
    (burst_end + 0.3, active - 0.3)
}
