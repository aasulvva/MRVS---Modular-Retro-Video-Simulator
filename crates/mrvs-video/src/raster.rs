//! The analog raster: where sync, blanking, burst and active video sit on every line, as
//! continuous functions of time (SMPTE 170M for 525/59.94, ITU-R BT.1700 / BT.470 for 625/50,
//! the console 240p/288p variants, and SMPTE 274M / 296M for 1080 and 720 lines).
//!
//! # Conventions
//! - Times are in µs from **0H**, the 50% point of the line's sync leading edge. Sample 0 of
//!   every `[ANALOG-VIDEO]` line is at 0H, which is also where [`ColorSystem::subcarrier_phase`]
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
//!
//! # HD
//! Timing is defined in reference clock periods T (1/74.25 MHz, or 1/148.5 MHz for 1080p50/60,
//! each ÷1.001 where the rate is). 0H is the positive zero crossing of the tri-level sync pulse:
//! −300 mV for 44 T (720: 40 T) before it, +300 mV for 44 T after, with 4 T edges. Active video
//! runs from 192 T (720: 260 T) after 0H for 1920 (1280) samples. Vertical sync lines carry
//! broad pulses at sync-tip level, timed from the preceding tri-level zero crossing:
//! - 1080p: lines 1–5, 132 T to 2112 T;
//! - 720p: lines 1–5, 260 T to 1540 T;
//! - 1080i: 132 T to 1012 T in each half line, after the line's own and a midline tri-level
//!   pulse: lines 1–5 (both halves; line 6 has only the midline pulse), and for the second field
//!   from the middle of line 563 to the middle of line 568.
//!
//! Active lines: 1080i 21–560 (field 1, top) and 584–1123, 1080p 42–1121, 720p 26–745. SMPTE
//! 274M §11.7 adds tri-level sync to every component, so HD Y'P'bP'r carries it on all three.

use mrvs_core::CoreError;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SyncType};
use mrvs_core::standards::{AnalogLineTiming, ColorSystem, LineStandard, VerticalTiming};

use mrvs_dsp::math::sin_cos_turns;

use crate::encode::burst_angle_deg;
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

/// HD sync timing in µs, from the preceding tri-level zero crossing.
#[derive(Debug, Clone, Copy)]
struct HdSync {
    /// Width of each half of the tri-level pulse.
    half_us: f64,
    /// Broad pulse over the whole line (progressive), start and end.
    broad: (f64, f64),
    /// Broad pulse in a half line (1080i), start and end.
    half_broad: (f64, f64),
    interlaced: bool,
}

/// What an HD line carries in its vertical interval.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct HdLine {
    mid_sync: bool,
    broad_full: bool,
    broad_first: bool,
    broad_second: bool,
}

/// Timing of one analog raster at a sample rate.
#[derive(Debug, Clone)]
pub struct Raster {
    format: AnalogFormat,
    standard: LineStandard,
    samples_per_line: u32,
    /// Samples per µs.
    fs_mhz: f64,
    line_us: f64,
    timing: AnalogLineTiming,
    /// SD vertical structure (`None` for HD).
    vertical: Option<VerticalTiming>,
    /// HD sync timing (`None` for SD).
    hd: Option<HdSync>,
    half_lines: u32,
    sync_rise_us: f64,
    blank_rise_us: f64,
    burst_rise_us: f64,
}

impl Raster {
    /// The raster for `format`.
    pub fn new(format: AnalogFormat) -> Result<Raster, CoreError> {
        format.validate()?;
        let standard = format.line_standard;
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
        let fs_mhz = format.sample_rate.hz().to_f64() / 1e6;
        if standard.is_hd() {
            return Ok(Self::hd(format, samples_per_line, fs_mhz));
        }
        let (timing, vertical) = match standard {
            LineStandard::Sd525 | LineStandard::P240 { .. } => (
                standard.analog_timing(),
                LineStandard::Sd525.vertical_timing(),
            ),
            _ => (
                standard.analog_timing(),
                LineStandard::Sd625.vertical_timing(),
            ),
        };
        let (Some(timing), Some(vertical)) = (timing, vertical) else {
            unreachable!("every SD standard has analog timing");
        };
        let is_525 = matches!(standard, LineStandard::Sd525 | LineStandard::P240 { .. });
        Ok(Raster {
            format,
            standard,
            samples_per_line,
            fs_mhz,
            line_us: timing.line_us,
            timing,
            vertical: Some(vertical),
            hd: None,
            half_lines: 2 * standard.total_lines(),
            // SMPTE 170M: 140 ns sync and blanking edges; BT.1700: 250 ns sync, 300 ns blanking.
            sync_rise_us: if is_525 { 0.14 } else { 0.25 },
            blank_rise_us: if is_525 { 0.14 } else { 0.3 },
            burst_rise_us: 0.3,
        })
    }

    fn hd(format: AnalogFormat, samples_per_line: u32, fs_mhz: f64) -> Raster {
        let standard = format.line_standard;
        let d = standard.digital_timing();
        // One reference clock period.
        let t = 1e6 / standard.native_clock().hz().to_f64();
        let is_720 = matches!(standard, LineStandard::Hd720 { .. });
        let line_us = f64::from(d.total) * t;
        let timing = AnalogLineTiming {
            line_us,
            h_blanking_us: f64::from(d.total - d.active) * t,
            front_porch_us: f64::from(d.front_porch_to_zero_h()) * t,
            sync_us: f64::from(d.sync_half) * t,
            back_porch_us: f64::from(d.zero_h_to_active - d.sync_half) * t,
        };
        let hd = HdSync {
            half_us: f64::from(d.sync_half) * t,
            // SMPTE 296M table 5 (d, b) and 274M table 7 (d, bp, bi).
            broad: if is_720 {
                (260.0 * t, 1540.0 * t)
            } else {
                (132.0 * t, 2112.0 * t)
            },
            half_broad: (132.0 * t, 1012.0 * t),
            interlaced: standard.is_interlaced(),
        };
        Raster {
            format,
            standard,
            samples_per_line,
            fs_mhz,
            line_us,
            timing,
            vertical: None,
            hd: Some(hd),
            half_lines: 2 * standard.total_lines(),
            // 4 T, 10–90%.
            sync_rise_us: 4.0 * t,
            blank_rise_us: 4.0 * t,
            burst_rise_us: 0.3,
        }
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

    /// The pulse starting at half-line `h` (0 is line 1's 0H), if any. On HD a tri-level pulse
    /// (at 0H, or midline in the 1080i vertical interval) counts as [`Pulse::Hsync`], and a half
    /// line covered by a broad pulse as [`Pulse::Broad`].
    pub fn pulse_at(&self, h: u32) -> Option<Pulse> {
        let n = self.half_lines;
        let h = h % n;
        let Some(v) = &self.vertical else {
            let l = self.hd_line(h / 2 + 1);
            return if h.is_multiple_of(2) {
                Some(if l.broad_full || l.broad_first {
                    Pulse::Broad
                } else {
                    Pulse::Hsync
                })
            } else if l.broad_second || l.broad_full {
                Some(Pulse::Broad)
            } else if l.mid_sync {
                Some(Pulse::Hsync)
            } else {
                None
            };
        };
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
        h.is_multiple_of(2).then_some(Pulse::Hsync)
    }

    /// Whether `line` starts with a normal sync pulse (and so carries burst). On HD: whether it
    /// is outside the vertical sync interval.
    pub fn has_hsync(&self, line: u32) -> bool {
        if self.hd.is_some() {
            return self.hd_line(line) == HdLine::default();
        }
        self.pulse_at(2 * (line - 1)) == Some(Pulse::Hsync)
    }

    fn hd_sync(&self) -> &HdSync {
        self.hd.as_ref().expect("an HD raster")
    }

    /// The vertical-interval content of HD frame line `line`.
    fn hd_line(&self, line: u32) -> HdLine {
        let hd = self.hd_sync();
        if !hd.interlaced {
            return HdLine {
                broad_full: (1..=5).contains(&line),
                ..HdLine::default()
            };
        }
        let both = HdLine {
            mid_sync: true,
            broad_first: true,
            broad_second: true,
            ..HdLine::default()
        };
        match line {
            1..=5 | 564..=567 => both,
            6 => HdLine {
                mid_sync: true,
                ..HdLine::default()
            },
            563 => HdLine {
                broad_first: false,
                ..both
            },
            568 => HdLine {
                broad_second: false,
                ..both
            },
            _ => HdLine::default(),
        }
    }

    /// The HD sync waveform: +1 at sync tip (−300 mV), −1 on the positive half of a tri-level
    /// pulse.
    fn hd_sync_at(&self, line: u32, t_us: f64) -> f64 {
        let hd = self.hd_sync();
        let rise = self.sync_rise_us;
        let tri = |c: f64| bar(t_us, c - hd.half_us, c, rise) - bar(t_us, c, c + hd.half_us, rise);
        // This line's pulse, and the next line's negative half before it ends.
        let mut s = tri(0.0) + tri(self.line_us);
        let l = self.hd_line(line);
        let mid = self.line_us / 2.0;
        if l.mid_sync {
            s += tri(mid);
        }
        if l.broad_full {
            s += bar(t_us, hd.broad.0, hd.broad.1, rise);
        }
        let (a, b) = hd.half_broad;
        if l.broad_first {
            s += bar(t_us, a, b, rise);
        }
        if l.broad_second {
            s += bar(t_us, mid + a, mid + b, rise);
        }
        s
    }

    fn pulse_width_us(&self, pulse: Pulse) -> f64 {
        match pulse {
            Pulse::Hsync => self.timing.sync_us,
            Pulse::Equalising => self.sd_vertical().equalising_pulse_us,
            Pulse::Broad => self.line_us / 2.0 - self.sd_vertical().broad_serration_us,
        }
    }

    fn sd_vertical(&self) -> &VerticalTiming {
        self.vertical.as_ref().expect("an SD raster")
    }

    /// The sync waveform on `line` at `t_us`: 0 at blanking, 1 at the sync tip, and −1 on the
    /// positive half of an HD tri-level pulse. Edges that spill over from the neighbouring
    /// lines' pulses are included.
    pub fn sync(&self, line: u32, t_us: f64) -> f64 {
        if self.hd.is_some() {
            return self.hd_sync_at(line, t_us);
        }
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
            LineStandard::Hd1080 { .. } if self.standard.is_interlaced() => match line {
                21..=560 => (2 * (line - 21), true, true),
                584..=1123 => (2 * (line - 584) + 1, true, true),
                _ => return None,
            },
            LineStandard::Hd1080 { .. } => match line {
                42..=1121 => (line - 42, true, true),
                _ => return None,
            },
            LineStandard::Hd720 { .. } => match line {
                26..=745 => (line - 26, true, true),
                _ => return None,
            },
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
        let end = start + spec.cycles / (system.fsc().expect("a burst").to_f64() / 1e6);
        bar(t_us, start, end, self.burst_rise_us)
    }

    /// The sample range the burst occupies.
    pub fn burst_samples(&self) -> std::ops::Range<u32> {
        let Some(spec) = self.format.color_system.and_then(ColorSystem::burst) else {
            return 0..0;
        };
        let system = self.format.color_system.expect("checked above");
        let e = step_extent(self.burst_rise_us);
        let end = spec.start_us + spec.cycles / (system.fsc().expect("a burst").to_f64() / 1e6);
        let a = libm::floor((spec.start_us - e) * self.fs_mhz).max(0.0) as u32;
        let b = (libm::ceil((end + e) * self.fs_mhz) as u32 + 1).min(self.samples_per_line);
        a..b
    }

    /// Adds sync to `field`'s sync channels, at the format's sync-tip depth (tri-level pulses
    /// go positive by the same amount).
    pub fn write_sync(&self, field: &mut AnalogField) {
        self.write_sync_scaled(field, 1.0);
    }

    /// [`Raster::write_sync`] at `gain` times the nominal depth (a sync level error; a negative
    /// gain removes sync).
    pub fn write_sync_scaled(&self, field: &mut AnalogField, gain: f64) {
        let depth = -self.format.levels.sync_tip_v * gain;
        if self.format.sync == SyncType::SeparateHv {
            self.write_hv(field, depth);
            return;
        }
        let channels = self.sync_channels();
        let fim = field.field_in_frame();
        let mut sync = vec![0.0f32; self.samples_per_line as usize];
        for n in 0..field.line_count() {
            let line = self.frame_line(fim, n);
            for (i, s) in sync.iter_mut().enumerate() {
                *s = -(depth * self.sync(line, self.time_us(i as u32))) as f32;
            }
            for &ch in &channels {
                for (o, s) in field.line_mut(ch, n).iter_mut().zip(&sync) {
                    *o += *s;
                }
            }
        }
    }

    /// Adds the colour burst to channel `ch` of every line of `field` that starts with normal
    /// sync, at `gain` times the system's amplitude and at its exact phase (180°, or PAL's
    /// ±135°). Does nothing for component signals and SECAM.
    pub fn write_burst(&self, field: &mut AnalogField, ch: usize, gain: f64) {
        self.write_burst_at(field, ch, gain, false);
    }

    /// [`Raster::write_burst`] from a subcarrier steady in absolute time, as an encoder's own
    /// crystal makes it: each line's phase moves with its timing offset
    /// (`AnalogField::timing_offsets`), as the chroma of a colour-under deck's playback does.
    /// Decoders take the offset out again, so the burst holds still against their reference.
    pub fn write_steady_burst(&self, field: &mut AnalogField, ch: usize, gain: f64) {
        self.write_burst_at(field, ch, gain, true);
    }

    fn write_burst_at(&self, field: &mut AnalogField, ch: usize, gain: f64, steady: bool) {
        let Some(system) = self.format.color_system else {
            return;
        };
        let Some(spec) = system.burst() else {
            return;
        };
        let amplitude = gain * spec.amplitude_pp_v / 2.0;
        let range = self.burst_samples();
        let spl = self.samples_per_line;
        let fim = field.field_in_frame();
        for n in 0..field.line_count() {
            if !self.has_hsync(self.frame_line(fim, n)) {
                continue;
            }
            let abs = field.absolute_line(n);
            let Some(angle) = burst_angle_deg(system, abs) else {
                continue;
            };
            let mut offset = angle / 360.0;
            if steady {
                offset += self.subcarrier_turns(system, field.timing_offsets()[n as usize]);
            }
            let line = field.line_mut(ch, n);
            for i in range.clone() {
                let env = self.burst_envelope(self.time_us(i));
                if env == 0.0 {
                    continue;
                }
                let turns = system.subcarrier_phase_at(abs, i, spl).unwrap_or(0.0) + offset;
                let (s, _) = sin_cos_turns((turns - libm::floor(turns)) as f32);
                line[i as usize] += (amplitude * env * f64::from(s)) as f32;
            }
        }
    }

    /// The subcarrier cycles in `samples` (a timing offset), in turns: what a line late by
    /// that much adds to its phase when the subcarrier is steady in absolute time.
    pub fn subcarrier_turns(&self, system: ColorSystem, samples: f32) -> f64 {
        let fsc_mhz = system.fsc().map_or(0.0, |f| f.to_f64() / 1e6);
        fsc_mhz / self.fs_mhz * f64::from(samples)
    }

    /// RGBHV: H sync on the first extra channel, V sync on the second.
    fn write_hv(&self, field: &mut AnalogField, depth: f64) {
        let h_ch = self.format.form.channel_count();
        let fim = field.field_in_frame();
        let runs = self.broad_runs();
        let spl = self.samples_per_line as usize;
        let (mut h, mut v) = (vec![0.0f32; spl], vec![0.0f32; spl]);
        for n in 0..field.line_count() {
            let line = self.frame_line(fim, n);
            for i in 0..spl {
                let t = self.time_us(i as u32);
                h[i] = -(depth * self.h_drive(t)) as f32;
                v[i] = -(depth * self.v_drive(&runs, line, t)) as f32;
            }
            for (ch, wave) in [(h_ch, &h), (h_ch + 1, &v)] {
                for (o, s) in field.line_mut(ch, n).iter_mut().zip(wave) {
                    *o += *s;
                }
            }
        }
    }

    /// The H drive (0 or 1) at `t_us` on any line: a pulse whose leading edge is 0H, as wide as
    /// the line sync (SD) or the whole tri-level pulse (HD), on every line.
    pub fn h_drive(&self, t_us: f64) -> f64 {
        let width = match &self.hd {
            Some(hd) => 2.0 * hd.half_us,
            None => self.timing.sync_us,
        };
        let rise = self.sync_rise_us;
        bar(t_us, 0.0, width, rise) + bar(t_us, self.line_us, self.line_us + width, rise)
    }

    /// Runs of half lines carrying broad pulses, as `[start, end)` in half lines from line 1's
    /// 0H (a run may go past the end of the frame).
    fn broad_runs(&self) -> Vec<(u32, u32)> {
        let n = self.half_lines;
        let broad = |h: u32| self.pulse_at(h % n) == Some(Pulse::Broad);
        (0..n)
            .filter(|&h| broad(h) && !broad(h + n - 1))
            .map(|start| {
                let mut end = start + 1;
                while broad(end) && end < start + n {
                    end += 1;
                }
                (start, end)
            })
            .collect()
    }

    /// The V drive (0 or 1) on frame line `line` at `t_us`: one pulse over each run of broad
    /// pulses.
    fn v_drive(&self, runs: &[(u32, u32)], line: u32, t_us: f64) -> f64 {
        let half = self.line_us / 2.0;
        // Where this line starts, in half lines from line 1's 0H.
        let base = f64::from(2 * (line - 1));
        let n = f64::from(self.half_lines);
        let mut v = 0.0;
        for &(a, b) in runs {
            for wrap in [-n, 0.0, n] {
                let from = (f64::from(a) - base + wrap) * half;
                let to = (f64::from(b) - base + wrap) * half;
                v += bar(t_us, from, to, self.sync_rise_us);
            }
        }
        v
    }

    /// Which channels carry sync, for this format's signal form and sync type (for RGBHV: H
    /// sync, then V sync).
    pub fn sync_channels(&self) -> Vec<usize> {
        let f = &self.format;
        match (f.sync, f.form) {
            (SyncType::Separate, form) => vec![form.channel_count()],
            (SyncType::SeparateHv, form) => vec![form.channel_count(), form.channel_count() + 1],
            (SyncType::SyncOnGreen, _) => vec![1],
            // SMPTE 274M §11.7 / 296M: tri-level sync on every component.
            (SyncType::TriLevel, form) => (0..form.channel_count()).collect(),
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
    use mrvs_core::standards::{ColorSystem, HdRate, HdScan};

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

    /// RGBHV: H sync on every line (the vertical interval too, with no equalising pulses) and one
    /// V pulse per field over the broad pulses, on SD and HD.
    #[test]
    fn separate_h_and_v_sync() {
        let hd = LineStandard::Hd1080 {
            rate: mrvs_core::standards::HdRate::R25,
            scan: HdScan::Interlaced,
        };
        for standard in [LineStandard::Sd525, LineStandard::Sd625, hd] {
            let fmt = AnalogFormat {
                sync: SyncType::SeparateHv,
                ..AnalogFormat::component(standard, SignalForm::Rgb, 1)
            };
            let r = Raster::new(fmt).unwrap();
            assert_eq!(r.sync_channels(), vec![3, 4]);
            let depth = -fmt.levels.sync_tip_v as f32;
            for fim in 0..2 {
                let mut field = AnalogField::new(fmt, fim as u64).unwrap();
                r.write_sync(&mut field);
                let spl = field.samples_per_line() as usize;
                let mid =
                    |ch: usize, n: u32, t_us: f64| field.line(ch, n)[(t_us * r.fs_mhz()) as usize];
                // No sync on the video channels.
                assert!((0..3).all(|ch| field.channel(ch).iter().all(|v| *v == 0.0)));
                let mut v_lines = Vec::new();
                for n in 0..field.line_count() {
                    // Every line: H low just after 0H, back at blanking mid-line.
                    assert!(
                        (mid(3, n, 1.0) + depth).abs() < 1e-6,
                        "{standard:?} line {n}"
                    );
                    assert_eq!(mid(3, n, r.line_us() / 2.0), 0.0);
                    if (mid(4, n, r.line_us() / 4.0) + depth).abs() < 1e-6 {
                        v_lines.push(n);
                    }
                }
                // One V pulse of a few lines, in the field's vertical interval.
                assert!(
                    (2..=6).contains(&v_lines.len()),
                    "{standard:?} field {fim}: {v_lines:?}"
                );
                assert!(v_lines.windows(2).all(|w| w[1] == w[0] + 1));
                assert!(v_lines[0] < 12, "{standard:?} field {fim}: {v_lines:?}");
                assert!(field.line(4, 100)[..spl].iter().all(|v| *v == 0.0));
            }
        }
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

    fn hd(standard: LineStandard, form: SignalForm) -> Raster {
        Raster::new(AnalogFormat::component(standard, form, 1)).unwrap()
    }

    const I50: LineStandard = LineStandard::Hd1080 {
        rate: HdRate::R25,
        scan: HdScan::Interlaced,
    };
    const P50: LineStandard = LineStandard::Hd1080 {
        rate: HdRate::R50,
        scan: HdScan::Progressive,
    };
    const P720: LineStandard = LineStandard::Hd720 {
        rate: HdRate::R59_94,
    };

    #[test]
    fn hd_tri_level_sync() {
        for (standard, half) in [(I50, 44.0), (P50, 44.0), (P720, 40.0)] {
            let r = hd(standard, SignalForm::YPbPr);
            let t = 1.0 / r.fs_mhz();
            // 0H is the zero crossing; −300 mV before it (the next line's pulse, at the end of
            // this one), +300 mV after it.
            assert!(r.sync(30, 0.0).abs() < 1e-6, "{standard:?}");
            assert!((r.sync(30, half / 2.0 * t) + 1.0).abs() < 1e-9);
            assert!((r.sync(30, r.line_us() - half / 2.0 * t) - 1.0).abs() < 1e-9);
            assert!(r.sync(30, (half + 10.0) * t).abs() < 1e-12);
            assert!(r.sync(30, r.line_us() / 2.0).abs() < 1e-12);
            // Both edges' 50% points are `half` from 0H.
            assert!((r.sync(30, half * t) + 0.5).abs() < 1e-6);
            assert!((r.sync(30, r.line_us() - half * t) - 0.5).abs() < 1e-6);
            assert_eq!(r.sync_channels(), vec![0, 1, 2]);
            assert!(
                (r.active_start_us() * r.fs_mhz() - if half == 44.0 { 192.0 } else { 260.0 }).abs()
                    < 1e-6
            );
        }
    }

    #[test]
    fn hd_vertical_interval() {
        let r = hd(I50, SignalForm::YPbPr);
        let t = 1.0 / r.fs_mhz();
        let mid = r.line_us() / 2.0;
        let broad = |line, at: f64| r.sync(line, at * t);
        let half = |line, second: bool| broad(line, 500.0 + if second { 1320.0 } else { 0.0 });
        // 50 Hz: 2640 T lines, so the midline pulse is at 1320 T.
        assert!((mid / t - 1320.0).abs() < 1e-6);
        for line in [1, 3, 5, 564, 567] {
            assert_eq!(
                (half(line, false), half(line, true)),
                (1.0, 1.0),
                "line {line}"
            );
        }
        assert_eq!((half(563, false), half(563, true)), (0.0, 1.0));
        assert_eq!((half(568, false), half(568, true)), (1.0, 0.0));
        assert_eq!((half(6, false), half(6, true)), (0.0, 0.0));
        // Broad pulses span 132–1012 T after each tri-level; line 6 keeps its midline pulse.
        assert!((broad(3, 132.0) - 0.5).abs() < 1e-6 && (broad(3, 1012.0) - 0.5).abs() < 1e-6);
        assert!((r.sync(6, mid + 22.0 * t) + 1.0).abs() < 1e-9);
        assert!(r.sync(7, mid + 22.0 * t).abs() < 1e-12);
        assert!(!r.has_hsync(565) && r.has_hsync(7) && r.has_hsync(570));

        let p = hd(P50, SignalForm::Rgb);
        let t = 1.0 / p.fs_mhz();
        assert_eq!((p.sync(5, 1000.0 * t), p.sync(6, 1000.0 * t)), (1.0, 0.0));
        assert!((p.sync(1, 2112.0 * t) - 0.5).abs() < 1e-6);
        let q = hd(P720, SignalForm::YPbPr);
        let t = 1.0 / q.fs_mhz();
        assert!(
            (q.sync(2, 260.0 * t) - 0.5).abs() < 1e-6 && (q.sync(2, 1540.0 * t) - 0.5).abs() < 1e-6
        );
        assert_eq!(q.sync(6, 1000.0 * t), 0.0);
    }

    #[test]
    fn hd_active_rows_cover_the_picture_once() {
        for (standard, first, last) in [(I50, 21, 1123), (P50, 42, 1121), (P720, 26, 745)] {
            let r = hd(standard, SignalForm::YPbPr);
            let mut seen = vec![0u32; r.rows() as usize];
            let mut lines = Vec::new();
            for line in 1..=standard.total_lines() {
                if let Some(a) = r.active(line) {
                    seen[a.row as usize] += 1;
                    lines.push(line);
                    let width = (a.to_us - a.from_us) * r.fs_mhz();
                    assert!((width - f64::from(r.rows() * 16 / 9)).abs() < 1e-6);
                }
            }
            assert!(seen.iter().all(|&n| n == 1), "{standard:?}");
            assert_eq!((lines[0], *lines.last().unwrap()), (first, last));
        }
        // Field 1 (lines 21–560) is the top field; the fields are 563 and 562 lines.
        let r = hd(I50, SignalForm::YPbPr);
        assert_eq!(
            (r.active(21).unwrap().row, r.active(584).unwrap().row),
            (0, 1)
        );
        assert_eq!(I50.lines_per_field(), [563, 562]);
    }
}
