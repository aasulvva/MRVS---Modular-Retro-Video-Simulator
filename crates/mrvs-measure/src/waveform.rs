//! One line of a signal on the time axis the patterns are defined on: µs from the start of active
//! video. Measurements find a pattern's parts (packets, pulses, treads) from its layout on this
//! axis, whatever the sample rate or domain.

use std::ops::Range;

use mrvs_core::signal::{AnalogField, Frame, SignalForm, SyncType};
use mrvs_video::raster::Raster;

/// Samples on the pattern time axis. Picture samples are normalised: black 0 and white 1 for
/// luma (and R'G'B'), and the same scale for colour-difference and chroma signals (so Pb, Pr and
/// the U/V of a subcarrier read in luma units).
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub samples: Vec<f32>,
    pub fs_mhz: f64,
    /// Time of sample 0, in µs from the start of active video.
    pub t0_us: f64,
}

impl Line {
    pub fn new(samples: Vec<f32>, fs_mhz: f64, t0_us: f64) -> Self {
        Line {
            samples,
            fs_mhz,
            t0_us,
        }
    }

    /// Row `row` of plane `plane` of a frame whose active line lasts `width_us` (pixel centres
    /// at `(x + ½) / fs`).
    pub fn from_frame(frame: &Frame, plane: usize, row: usize, width_us: f64) -> Line {
        let p = frame.plane(plane);
        let fs = f64::from(p.width()) / width_us;
        Line::new(p.row(row).to_vec(), fs, 0.5 / fs)
    }

    /// Line `n` of channel `ch` of a field, normalised by its levels. The line's timing offset
    /// is applied to the time axis, so a time-base error not yet resampled is still seen.
    pub fn from_field(field: &AnalogField, ch: usize, n: u32) -> Line {
        let raster = Raster::new(*field.format()).expect("a field's format is valid");
        Line::from_field_with(&raster, field, ch, n)
    }

    /// [`Line::from_field`] with the field's raster already made.
    pub fn from_field_with(raster: &Raster, field: &AnalogField, ch: usize, n: u32) -> Line {
        let fmt = field.format();
        let levels = fmt.levels;
        let colour_difference = fmt.form == SignalForm::YPbPr && (ch == 1 || ch == 2);
        let span = if colour_difference {
            2.0 * levels.chroma_peak_v
        } else {
            levels.white_v - levels.black_v
        };
        let offset = if carries_luma(fmt.form, fmt.sync, ch) {
            levels.black_v
        } else {
            0.0
        };
        let samples = field
            .line(ch, n)
            .iter()
            .map(|v| ((f64::from(*v) - offset) / span) as f32)
            .collect();
        let fs = raster.fs_mhz();
        let delta = f64::from(field.timing_offsets()[n as usize]);
        Line::new(samples, fs, delta / fs - raster.active_start_us())
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// The time of sample `i`.
    pub fn time_us(&self, i: usize) -> f64 {
        self.t0_us + i as f64 / self.fs_mhz
    }

    /// The (fractional) sample index at `t_us`.
    pub fn position(&self, t_us: f64) -> f64 {
        (t_us - self.t0_us) * self.fs_mhz
    }

    /// The samples whose times are in `[from_us, to_us)`.
    pub fn range(&self, from_us: f64, to_us: f64) -> Range<usize> {
        let clamp = |p: f64| p.ceil().clamp(0.0, self.len() as f64) as usize;
        let (a, b) = (clamp(self.position(from_us)), clamp(self.position(to_us)));
        a..b.max(a)
    }

    /// The mean over `[from_us, to_us)`.
    pub fn mean(&self, from_us: f64, to_us: f64) -> f64 {
        let r = self.range(from_us, to_us);
        let n = r.len().max(1) as f64;
        self.samples[r].iter().map(|v| f64::from(*v)).sum::<f64>() / n
    }

    /// The samples as `(time, value)` over `[from_us, to_us)`.
    pub fn points(&self, from_us: f64, to_us: f64) -> impl Iterator<Item = (f64, f64)> + '_ {
        self.range(from_us, to_us)
            .map(|i| (self.time_us(i), f64::from(self.samples[i])))
    }
}

/// Whether channel `ch` of a signal carries luma (or R'G'B'), with black above blanking.
fn carries_luma(form: SignalForm, sync: SyncType, ch: usize) -> bool {
    if ch >= form.channel_count() && sync.extra_channels() > 0 {
        return false;
    }
    match form {
        SignalForm::Rgb => true,
        _ => ch == 0,
    }
}
