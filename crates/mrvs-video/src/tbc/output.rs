//! The TBC's output stage: sync regenerated from its reference, and its quantisation.

use mrvs_core::CoreError;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm};
use mrvs_core::standards::{ColorSystem, LineStandard};

use crate::raster::{Pulse, Raster};

/// How far the regenerated blanking stays from the picture, µs (clear of the blanking edges).
const PICTURE_MARGIN_US: f64 = 0.2;
/// How far before an equalising or broad pulse at mid-line the regenerated sync starts, µs.
const MIDLINE_LEAD_US: f64 = 0.25;
/// On SECAM the back porch carries the subcarrier's rest frequency (line identification): only
/// this much after the sync pulse is regenerated, µs.
const SECAM_PORCH_US: f64 = 0.5;

/// Replaces the input's sync and blanking with clean ones from the reference raster.
///
/// Equalising and broad-pulse half-lines are replaced whole. On lines with H sync, the sync and
/// back porch up to the picture, less the burst (kept: it carries the colour), and the front
/// porch. Anything in the picture's time on a line stays, VBI data included.
#[derive(Debug, Clone)]
pub(super) struct SyncRegenerator {
    format: AnalogFormat,
    raster: Raster,
    /// Clean sync on each field parity, and the sample ranges to take from it, per line.
    clean: Vec<(AnalogField, Vec<Vec<std::ops::Range<usize>>>)>,
}

impl SyncRegenerator {
    pub fn new(raster: &Raster) -> Result<SyncRegenerator, CoreError> {
        let format = *raster.format();
        let parities = if format.line_standard.is_interlaced() {
            2
        } else {
            1
        };
        let clean = (0..parities)
            .map(|index| {
                let mut field = AnalogField::new(format, index)?;
                raster.write_sync(&mut field);
                let fim = field.field_in_frame();
                let ranges = (0..field.line_count())
                    .map(|n| line_ranges(raster, raster.frame_line(fim, n)))
                    .collect();
                Ok((field, ranges))
            })
            .collect::<Result<_, CoreError>>()?;
        Ok(SyncRegenerator {
            format,
            raster: raster.clone(),
            clean,
        })
    }

    pub fn apply(&self, out: &mut AnalogField) {
        let (clean, ranges) = &self.clean[out.field_in_frame().min(self.clean.len() - 1)];
        for ch in 0..self.format.channel_count() {
            for (n, line) in ranges.iter().enumerate() {
                let n = n as u32;
                let src = clean.line(ch, n);
                let dst = out.line_mut(ch, n);
                for r in line {
                    dst[r.clone()].copy_from_slice(&src[r.clone()]);
                }
            }
        }
    }

    /// Black with clean sync (and burst) as field `index`: what a frame sync puts out with
    /// nothing to show.
    pub fn black(&self, index: u64) -> AnalogField {
        let mut out = AnalogField::new(self.format, index).expect("a valid format");
        self.raster.write_sync(&mut out);
        let burst_channel = match self.format.form {
            SignalForm::Composite => Some(0),
            SignalForm::SVideo => Some(1),
            _ => None,
        };
        if let Some(ch) = burst_channel {
            self.raster.write_burst(&mut out, ch, 1.0);
        }
        out
    }
}

/// The sample ranges of frame line `line` that are sync or blanking.
fn line_ranges(raster: &Raster, line: u32) -> Vec<std::ops::Range<usize>> {
    let spl = raster.samples_per_line() as usize;
    let fs = raster.fs_mhz();
    let at = |t_us: f64| (libm::round(t_us * fs).max(0.0) as usize).min(spl);
    let timing = *raster.timing();
    let half = raster.line_us() / 2.0;
    let h0 = 2 * (line - 1);
    let vertical = |p: Option<Pulse>| matches!(p, Some(Pulse::Equalising | Pulse::Broad));
    let (first, second) = (raster.pulse_at(h0), raster.pulse_at(h0 + 1));
    let mut ranges = Vec::new();
    if vertical(first) {
        ranges.push(0..at(half));
    } else if first == Some(Pulse::Hsync) {
        let secam = raster.format().color_system == Some(ColorSystem::Secam);
        if secam {
            ranges.push(0..at(timing.sync_us + SECAM_PORCH_US));
        } else {
            let end = at(raster.active_start_us() - PICTURE_MARGIN_US);
            let burst = raster.burst_samples();
            let (b0, b1) = (burst.start as usize, burst.end as usize);
            if b0 < b1 && b1 <= end {
                ranges.push(0..b0);
                ranges.push(b1..end);
            } else {
                ranges.push(0..end);
            }
        }
    }
    if vertical(second) {
        ranges.push(at(half - MIDLINE_LEAD_US)..spl);
    } else {
        ranges.push(at(raster.line_us() - timing.front_porch_us + PICTURE_MARGIN_US)..spl);
    }
    ranges.retain(|r| r.start < r.end);
    ranges
}

/// A TBC's quantisation, on the 4fsc composite codes: SMPTE 244M on 525 lines (sync tip 4,
/// blanking 60, white 200) and EBU Tech 3280 on 625 (sync tip 1, blanking 64, white 211), ×4 at
/// 10 bits. Other forms keep the step and the sync tip's code; colour-difference and chroma
/// channels are centred on the middle code.
#[derive(Debug, Clone)]
pub(super) struct Quantiser {
    /// Per channel: chroma (centred) or not.
    chroma: Vec<bool>,
    step: f64,
    blank_code: f64,
    mid_code: f64,
    range: (f64, f64),
}

impl Quantiser {
    pub fn new(format: &AnalogFormat, bits: u32) -> Quantiser {
        let scale = f64::from(1u32 << (bits - 8));
        let (tip_code, span) = match format.line_standard {
            LineStandard::Sd625 | LineStandard::P288 { .. } => (1.0, 147.0),
            _ => (4.0, 140.0),
        };
        let levels = format.levels;
        let step = (levels.white_v - levels.blanking_v) / (span * scale);
        let blank_code =
            tip_code * scale + libm::round((levels.blanking_v - levels.sync_tip_v) / step);
        let mut chroma = match format.form {
            SignalForm::SVideo => vec![false, true],
            SignalForm::YPbPr => vec![false, true, true],
            form => vec![false; form.channel_count()],
        };
        chroma.resize(format.channel_count(), false);
        Quantiser {
            chroma,
            step,
            blank_code,
            mid_code: 128.0 * scale,
            range: (scale, 254.0 * scale + scale - 1.0),
        }
    }

    /// The code blanking (or zero chroma) is on.
    fn base(&self, chroma: bool) -> f64 {
        if chroma {
            self.mid_code
        } else {
            self.blank_code
        }
    }

    /// The code `v` (volts from blanking) lands on, on a luma-like (`false`) or chroma (`true`)
    /// channel.
    pub fn code(&self, v: f64, chroma: bool) -> f64 {
        (libm::round(v / self.step) + self.base(chroma)).clamp(self.range.0, self.range.1)
    }

    pub fn apply(&self, out: &mut AnalogField) {
        for (ch, &chroma) in self.chroma.iter().enumerate() {
            let base = self.base(chroma);
            for v in out.channel_mut(ch) {
                *v = ((self.code(f64::from(*v), chroma) - base) * self.step) as f32;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composite_codes() {
        let ntsc = AnalogFormat::composite(ColorSystem::NtscM, 2);
        let q = Quantiser::new(&ntsc, 8);
        let l = ntsc.levels;
        assert_eq!(q.code(l.blanking_v, false), 60.0);
        assert_eq!(q.code(l.white_v, false), 200.0);
        assert_eq!(q.code(l.sync_tip_v, false), 4.0);
        assert_eq!(q.code(5.0, false), 254.0);
        let q = Quantiser::new(&ntsc, 10);
        assert_eq!(q.code(l.blanking_v, false), 240.0);
        assert_eq!(q.code(l.white_v, false), 800.0);
        assert_eq!(q.code(-5.0, false), 4.0);
        assert_eq!(q.code(5.0, false), 1019.0);
        let pal = AnalogFormat::composite(ColorSystem::Pal, 2);
        let q = Quantiser::new(&pal, 8);
        let l = pal.levels;
        assert_eq!(q.code(l.blanking_v, false), 64.0);
        assert_eq!(q.code(l.white_v, false), 211.0);
        assert_eq!(q.code(l.sync_tip_v, false), 1.0);
    }
}
