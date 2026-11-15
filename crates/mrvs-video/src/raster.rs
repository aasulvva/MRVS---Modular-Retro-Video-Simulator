//! The SD analog raster: where sync, blanking, burst and active video sit on every line, as
//! continuous functions of time (SMPTE 170M for 525/59.94, ITU-R BT.1700 / BT.470 for 625/50,
//! and the console 240p/288p variants).
//!
//! # Conventions
//! - Times are in µs from **0H**, the 50% point of the line's sync leading edge. Sample 0 of
//!   every `[ANALOG]` line is at 0H, which is also where [`ColorSystem::subcarrier_phase`]
//!   is defined.
//! - Frame lines are numbered from 1 as the standards do. The vertical interval is a sequence of
//!   half-line pulses (equalising, broad, normal sync) indexed from line 1's 0H.
//! - Active picture rows are numbered from the top of the picture: 525 has 486 rows (lines
//!   283½–525 and 21–263½, field 2 on top), 625 has 576 (lines 23½–310 and 336–623½, field 1
//!   on top), 240p and 288p have 240 and 288.
//!
//! Simplifications: burst is present on every line that starts with a normal sync pulse, so
//! PAL's four-field burst blanking (Bruch) is reduced to the vertical interval; 240p/288p use the
//! 525/625 field-1 vertical structure without the half-line offset.

use mrvs_core::CoreError;
use mrvs_core::signal::{AnalogFormat, SignalForm, SyncType};
use mrvs_core::standards::{AnalogLineTiming, ColorSystem, LineStandard, VerticalTiming};

use crate::shapes::{bar, step_extent};

/// A pulse in the vertical interval or a normal line sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pulse {
    Hsync,
    Equalising,
    Broad,
}

/// Which part of a line carries picture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActiveLine {
    /// Picture row from the top (0-based).
    pub row: u32,
    /// Picture rows in the frame.
    pub rows: u32,
    /// Where the picture is visible on this line, in µs from 0H (half lines show half).
    pub from_us: f64,
    pub to_us: f64,
}

/// Timing of one SD raster at a sample rate.
#[derive(Debug, Clone)]
pub struct Raster {
    format: AnalogFormat,
    standard: LineStandard,
    samples_per_line: u32,
    /// Samples per µs.
    fs_mhz: f64,
    line_us: f64,
    timing: AnalogLineTiming,
    vertical: VerticalTiming,
    half_lines: u32,
    sync_rise_us: f64,
    blank_rise_us: f64,
    burst_rise_us: f64,
}

impl Raster {
    /// The raster for `format`. SD and 240p/288p only; HD rasters come with the component
    /// modules.
    pub fn new(format: AnalogFormat) -> Result<Raster, CoreError> {
        format.validate()?;
        let standard = format.line_standard;
        let (timing, vertical) = match standard {
            LineStandard::Sd525 | LineStandard::P240 { .. } => (
                standard.analog_timing(),
                LineStandard::Sd525.vertical_timing(),
            ),
            LineStandard::Sd625 | LineStandard::P288 { .. } => (
                standard.analog_timing(),
                LineStandard::Sd625.vertical_timing(),
            ),
            _ => (None, None),
        };
        let (Some(timing), Some(vertical)) = (timing, vertical) else {
            return Err(CoreError::Incompatible(format!(
                "no analog raster for {standard:?} yet (HD analog comes with the component \
                 modules)"
            )));
        };
        match standard {
            LineStandard::P240 { lines } if lines < 262 => {
                return Err(CoreError::Incompatible(
                    "240p needs at least 262 lines".into(),
                ));
            }
            LineStandard::P288 { lines } if lines < 311 => {
                return Err(CoreError::Incompatible(
                    "288p needs at least 311 lines".into(),
                ));
            }
            _ => {}
        }
        let samples_per_line = format.samples_per_line()?;
        let is_525 = matches!(standard, LineStandard::Sd525 | LineStandard::P240 { .. });
        Ok(Raster {
            format,
            standard,
            samples_per_line,
            fs_mhz: format.sample_rate.hz().to_f64() / 1e6,
            line_us: timing.line_us,
            timing,
            vertical,
            half_lines: 2 * standard.total_lines(),
            // SMPTE 170M: 140 ns sync and blanking edges; BT.1700: 250 ns sync, 300 ns blanking.
            sync_rise_us: if is_525 { 0.14 } else { 0.25 },
            blank_rise_us: if is_525 { 0.14 } else { 0.3 },
            burst_rise_us: 0.3,
        })
    }

    pub fn format(&self) -> &AnalogFormat {
        &self.format
    }

    pub fn samples_per_line(&self) -> u32 {
        self.samples_per_line
    }

    /// Samples per µs.
    pub fn fs_mhz(&self) -> f64 {
        self.fs_mhz
    }

    pub fn line_us(&self) -> f64 {
        self.line_us
    }

    pub fn timing(&self) -> &AnalogLineTiming {
        &self.timing
    }

    /// The time of sample `i` of a line, in µs from 0H.
    pub fn time_us(&self, i: u32) -> f64 {
        f64::from(i) / self.fs_mhz
    }

    /// Start of active video (end of the back porch), in µs from 0H.
    pub fn active_start_us(&self) -> f64 {
        self.timing.sync_us + self.timing.back_porch_us
    }

    /// Duration of a full active line.
    pub fn active_width_us(&self) -> f64 {
        self.line_us - self.timing.h_blanking_us
    }

    /// Picture rows per frame.
    pub fn rows(&self) -> u32 {
        self.standard.active_lines()
    }

    /// The frame line (1-based) of line `n` of a field.
    pub fn frame_line(&self, field_in_frame: usize, n: u32) -> u32 {
        match field_in_frame {
            0 => 1 + n,
            _ => self.standard.lines_per_field()[0] + 1 + n,
        }
    }

    /// The pulse starting at half-line `h` (0 is line 1's 0H), if any.
    pub fn pulse_at(&self, h: u32) -> Option<Pulse> {
        let n = self.half_lines;
        let h = h % n;
        let v = &self.vertical;
        let (pre, broad, post) = (
            v.pre_equalising_half_lines,
            v.broad_half_lines,
            v.post_equalising_half_lines,
        );
        // Where each field's pre-equalising pulses start.
        let starts: &[u32] = match self.standard {
            LineStandard::Sd525 => &[0, 525],
            LineStandard::P240 { .. } => &[0],
            // 625: field 1's pre-equalising pulses end the previous frame (lines 623½–625½).
            LineStandard::Sd625 => &[n - pre, 620],
            LineStandard::P288 { .. } => &[n - pre],
            _ => &[],
        };
        for &s in starts {
            let rel = (h + n - s) % n;
            if rel < pre {
                return Some(Pulse::Equalising);
            }
            if rel < pre + broad {
                return Some(Pulse::Broad);
            }
            if rel < pre + broad + post {
                return Some(Pulse::Equalising);
            }
        }
        (h % 2 == 0).then_some(Pulse::Hsync)
    }

    /// Whether `line` starts with a normal sync pulse (and so carries burst).
    pub fn has_hsync(&self, line: u32) -> bool {
        self.pulse_at(2 * (line - 1)) == Some(Pulse::Hsync)
    }

    fn pulse_width_us(&self, pulse: Pulse) -> f64 {
        match pulse {
            Pulse::Hsync => self.timing.sync_us,
            Pulse::Equalising => self.vertical.equalising_pulse_us,
            Pulse::Broad => self.line_us / 2.0 - self.vertical.broad_serration_us,
        }
    }

    /// The sync waveform on `line` at `t_us`, from 0 (blanking) to 1 (sync tip). Edges that
    /// spill over from the neighbouring lines' pulses are included.
    pub fn sync(&self, line: u32, t_us: f64) -> f64 {
        let base = 2 * (line - 1) + self.half_lines;
        let mut s = 0.0;
        for d in 0..4u32 {
            // Half-lines base−1 … base+2, relative start −H/2 … +H.
            let h = base + d - 1;
            let Some(pulse) = self.pulse_at(h) else {
                continue;
            };
            let start = (f64::from(d) - 1.0) * self.line_us / 2.0;
            let end = start + self.pulse_width_us(pulse);
            if t_us > start - step_extent(self.sync_rise_us)
                && t_us < end + step_extent(self.sync_rise_us)
            {
                s += bar(t_us, start, end, self.sync_rise_us);
            }
        }
        s
    }

    /// The picture on `line`, if it carries any.
    pub fn active(&self, line: u32) -> Option<ActiveLine> {
        let rows = self.rows();
        let (row, first_half, second_half) = match self.standard {
            LineStandard::Sd525 => match line {
                21..=263 => (2 * (line - 21) + 1, true, line != 263),
                283..=525 => (2 * (line - 283), line != 283, true),
                _ => return None,
            },
            LineStandard::Sd625 => match line {
                23..=310 => (2 * (line - 23), line != 23, true),
                336..=623 => (2 * (line - 336) + 1, true, line != 623),
                _ => return None,
            },
            LineStandard::P240 { .. } => match line {
                22..=261 => (line - 22, true, true),
                _ => return None,
            },
            LineStandard::P288 { .. } => match line {
                23..=310 => (line - 23, true, true),
                _ => return None,
            },
            _ => return None,
        };
        let half = self.line_us / 2.0;
        let from_us = if first_half {
            self.active_start_us()
        } else {
            half
        };
        let to_us = if second_half {
            self.line_us - self.timing.front_porch_us
        } else {
            half - self.timing.front_porch_us
        };
        Some(ActiveLine {
            row,
            rows,
            from_us,
            to_us,
        })
    }

    /// The blanking gate: 1 where picture is shown, 0 in blanking, with sin² edges.
    pub fn gate(&self, active: &ActiveLine, t_us: f64) -> f64 {
        bar(t_us, active.from_us, active.to_us, self.blank_rise_us)
    }

    /// The sample range `active`'s gate is non-zero on.
    pub fn gate_samples(&self, active: &ActiveLine) -> std::ops::Range<u32> {
        let e = step_extent(self.blank_rise_us);
        let a = libm::floor((active.from_us - e) * self.fs_mhz).max(0.0) as u32;
        let b =
            (libm::ceil((active.to_us + e) * self.fs_mhz) as u32 + 1).min(self.samples_per_line);
        a..b
    }

    /// The burst envelope (0–1) at `t_us`, if this system has a burst.
    pub fn burst_envelope(&self, t_us: f64) -> f64 {
        let Some(system) = self.format.color_system else {
            return 0.0;
        };
        let Some(spec) = system.burst() else {
            return 0.0;
        };
        let start = spec.start_us;
        let end = start + spec.cycles / (system.fsc().to_f64() / 1e6);
        bar(t_us, start, end, self.burst_rise_us)
    }

    /// The sample range the burst occupies.
    pub fn burst_samples(&self) -> std::ops::Range<u32> {
        let Some(spec) = self.format.color_system.and_then(ColorSystem::burst) else {
            return 0..0;
        };
        let system = self.format.color_system.expect("checked above");
        let e = step_extent(self.burst_rise_us);
        let end = spec.start_us + spec.cycles / (system.fsc().to_f64() / 1e6);
        let a = libm::floor((spec.start_us - e) * self.fs_mhz).max(0.0) as u32;
        let b = (libm::ceil((end + e) * self.fs_mhz) as u32 + 1).min(self.samples_per_line);
        a..b
    }

    /// Which channels carry sync, for this format's signal form and sync type.
    pub fn sync_channels(&self) -> Vec<usize> {
        let f = &self.format;
        match (f.sync, f.form) {
            (SyncType::Separate, form) => vec![form.channel_count()],
            (SyncType::SyncOnGreen, _) => vec![1],
            (_, SignalForm::Rgb) => vec![0, 1, 2],
            // CVBS, Y of S-Video and YPbPr, the RF envelope.
            _ => vec![0],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::signal::AnalogFormat;
    use mrvs_core::standards::ColorSystem;

    fn raster(system: ColorSystem) -> Raster {
        Raster::new(AnalogFormat::composite(system, 4)).unwrap()
    }

    fn pulses(r: &Raster, from: u32, to: u32) -> String {
        (from..to)
            .map(|h| match r.pulse_at(h) {
                Some(Pulse::Hsync) => 'H',
                Some(Pulse::Equalising) => 'e',
                Some(Pulse::Broad) => 'B',
                None => '.',
            })
            .collect()
    }

    #[test]
    fn vertical_interval_525() {
        let r = raster(ColorSystem::NtscM);
        // Lines 1–9: six equalising, six broad, six equalising half-line pulses; then lines.
        assert_eq!(pulses(&r, 0, 22), "eeeeeeBBBBBBeeeeeeH.H.");
        // Field 2 starts half way through line 263 (half-line 525).
        assert_eq!(pulses(&r, 522, 546), "H.HeeeeeeBBBBBBeeeeee.H.");
        assert!(r.has_hsync(10) && !r.has_hsync(9) && r.has_hsync(263) && r.has_hsync(273));
        assert!(!r.has_hsync(272));
    }

    #[test]
    fn vertical_interval_625() {
        let r = raster(ColorSystem::Pal);
        // Lines 623½–625: five equalising; 1–3: five broad; 3½–5½: five equalising.
        assert_eq!(pulses(&r, 1242, 1250), "H.Heeeee");
        assert_eq!(pulses(&r, 0, 14), "BBBBBeeeeeH.H.");
        // Field 2: 311–313 equalising, 313½–315½ broad, 316–318½ equalising.
        assert_eq!(pulses(&r, 618, 638), "H.eeeeeBBBBBeeeee.H.");
    }

    #[test]
    fn active_rows_cover_the_picture_once() {
        for system in [ColorSystem::NtscM, ColorSystem::Pal] {
            let r = raster(system);
            let total = r.format().line_standard.total_lines();
            let mut seen = vec![0u32; r.rows() as usize];
            for line in 1..=total {
                if let Some(a) = r.active(line) {
                    seen[a.row as usize] += 1;
                    assert!(a.from_us < a.to_us);
                }
            }
            assert!(seen.iter().all(|&n| n == 1), "{system:?}");
        }
        let r = raster(ColorSystem::NtscM);
        // The top row is line 283's second half; the bottom is line 263's first half.
        let top = r.active(283).unwrap();
        assert_eq!((top.row, top.from_us), (0, r.line_us() / 2.0));
        let bottom = r.active(263).unwrap();
        assert_eq!(bottom.row, 485);
        assert!(bottom.to_us < r.line_us() / 2.0);
    }

    #[test]
    fn sync_is_centred_on_0h() {
        let r = raster(ColorSystem::NtscM);
        assert!((r.sync(30, 0.0) - 0.5).abs() < 1e-6);
        assert!((r.sync(30, 4.7) - 0.5).abs() < 1e-6);
        assert!((r.sync(30, 2.0) - 1.0).abs() < 1e-12);
        assert_eq!(r.sync(30, 20.0), 0.0);
        // The next line's leading edge starts before this line ends.
        assert!(r.sync(30, r.line_us() - 0.02) > 0.0);
        // Equalising pulses on line 1 at 0 and H/2; broad pulses on line 4.
        assert!((r.sync(1, 1.0) - 1.0).abs() < 1e-12 && r.sync(1, 3.0) == 0.0);
        assert!((r.sync(1, r.line_us() / 2.0 + 1.0) - 1.0).abs() < 1e-12);
        assert!((r.sync(4, 20.0) - 1.0).abs() < 1e-12);
        assert_eq!(r.sync(4, r.line_us() / 2.0 - 2.0), 0.0); // serration
    }

    #[test]
    fn progressive_rasters() {
        let fmt = AnalogFormat {
            line_standard: LineStandard::P240 { lines: 262 },
            sample_rate: mrvs_core::standards::SampleRate::for_standard(
                LineStandard::P240 { lines: 262 },
                4,
            ),
            ..AnalogFormat::composite(ColorSystem::NtscM, 4)
        };
        let r = Raster::new(fmt).unwrap();
        assert_eq!(pulses(&r, 0, 20), "eeeeeeBBBBBBeeeeeeH.");
        let rows: Vec<u32> = (1..=262)
            .filter_map(|l| r.active(l))
            .map(|a| a.row)
            .collect();
        assert_eq!(rows, (0..240).collect::<Vec<_>>());
        let short = AnalogFormat {
            line_standard: LineStandard::P240 { lines: 200 },
            ..fmt
        };
        assert!(Raster::new(short).is_err());
    }
}
