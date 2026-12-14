//! `[ANALOG-VIDEO]`: sampled analog video waveforms.
//!
//! A field holds the **whole raster**: active video, blanking and sync, in volts, sampled
//! line-locked (every line has exactly the same number of samples). Interlaced standards are split
//! into fields of whole lines the way ld-decode does (525: 263 + 262 lines, 625: 313 + 312); the
//! half lines are part of the waveform. Progressive standards use the whole frame as one unit.

use crate::error::{CoreError, invalid};
use crate::standards::{ColorSystem, Levels, LineStandard, SampleRate};

/// The physical form of an analog signal, which sets its channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignalForm {
    /// RF as a complex baseband envelope: channels I and Q.
    Rf,
    /// CVBS: one channel.
    Composite,
    /// Y/C: luma and modulated chroma.
    SVideo,
    /// Component Y, Pb, Pr.
    YPbPr,
    /// R, G, B.
    Rgb,
}

impl SignalForm {
    /// `composite`, `S-Video`, `YPbPr`, `RGB`, `RF`.
    pub const fn name(self) -> &'static str {
        match self {
            SignalForm::Rf => "RF",
            SignalForm::Composite => "composite",
            SignalForm::SVideo => "S-Video",
            SignalForm::YPbPr => "YPbPr",
            SignalForm::Rgb => "RGB",
        }
    }

    /// Names of the signal channels (not counting a separate sync channel).
    pub const fn channel_names(self) -> &'static [&'static str] {
        match self {
            SignalForm::Rf => &["I", "Q"],
            SignalForm::Composite => &["CVBS"],
            SignalForm::SVideo => &["Y", "C"],
            SignalForm::YPbPr => &["Y", "Pb", "Pr"],
            SignalForm::Rgb => &["R", "G", "B"],
        }
    }

    pub const fn channel_count(self) -> usize {
        self.channel_names().len()
    }

    /// RF, composite and S-Video carry encoded colour and need a [`ColorSystem`].
    pub const fn is_encoded(self) -> bool {
        matches!(
            self,
            SignalForm::Rf | SignalForm::Composite | SignalForm::SVideo
        )
    }
}

/// How sync is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyncType {
    /// Bi-level sync on CVBS, Y or the RF envelope.
    Embedded,
    /// HD tri-level sync on Y (or G).
    TriLevel,
    /// Bi-level sync on the G channel of RGB.
    SyncOnGreen,
    /// No sync on the video channels; an extra channel carries composite sync (RGBS, as on
    /// SCART).
    Separate,
    /// No sync on the video channels; two extra channels carry H sync (a pulse on every line,
    /// through the vertical interval too) and V sync (one pulse over the field's broad pulses),
    /// as RGBHV and studio H/V drive did.
    SeparateHv,
}

impl SyncType {
    /// Extra channels the sync takes, after the signal channels.
    pub const fn extra_channels(self) -> usize {
        match self {
            SyncType::Separate => 1,
            SyncType::SeparateHv => 2,
            _ => 0,
        }
    }
}

/// The format of an `[ANALOG-VIDEO]` signal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalogFormat {
    pub line_standard: LineStandard,
    /// Required for RF/composite/S-Video; `None` for component signals.
    pub color_system: Option<ColorSystem>,
    pub form: SignalForm,
    pub sync: SyncType,
    pub sample_rate: SampleRate,
    pub levels: Levels,
}

impl AnalogFormat {
    /// A composite signal of `system` at `multiplier` × 13.5 MHz.
    pub const fn composite(system: ColorSystem, multiplier: u32) -> Self {
        let line_standard = system.line_standard();
        AnalogFormat {
            line_standard,
            color_system: Some(system),
            form: SignalForm::Composite,
            sync: SyncType::Embedded,
            sample_rate: SampleRate::for_standard(line_standard, multiplier),
            levels: Levels::for_system(system),
        }
    }

    /// A component (YPbPr or RGB) signal with embedded sync (bi-level for SD, tri-level for HD).
    pub const fn component(standard: LineStandard, form: SignalForm, multiplier: u32) -> Self {
        AnalogFormat {
            line_standard: standard,
            color_system: None,
            form,
            sync: if standard.is_hd() {
                SyncType::TriLevel
            } else {
                SyncType::Embedded
            },
            sample_rate: SampleRate::for_standard(standard, multiplier),
            levels: Levels::component(),
        }
    }

    /// Channels in each field: the signal channels, plus one for [`SyncType::Separate`] or two
    /// (H, then V) for [`SyncType::SeparateHv`].
    pub const fn channel_count(&self) -> usize {
        self.form.channel_count() + self.sync.extra_channels()
    }

    pub fn samples_per_line(&self) -> Result<u32, CoreError> {
        self.sample_rate.samples_per_line(self.line_standard)
    }

    /// Checks that the parameters describe a signal that can exist.
    pub fn validate(&self) -> Result<(), CoreError> {
        self.line_standard.validate()?;
        self.samples_per_line()?;
        let hd = self.line_standard.is_hd();
        match (self.form.is_encoded(), self.color_system) {
            (true, None) => {
                return Err(invalid(format!("{:?} needs a colour system", self.form)));
            }
            (true, Some(system)) if !system.supports(self.line_standard) => {
                return Err(invalid(format!(
                    "{system:?} cannot be carried on {:?}",
                    self.line_standard
                )));
            }
            (false, Some(_)) => {
                return Err(invalid("component signals have no colour system"));
            }
            _ => {}
        }
        let sync_ok = match self.sync {
            SyncType::Embedded => !hd,
            SyncType::TriLevel => hd && !self.form.is_encoded(),
            SyncType::SyncOnGreen => self.form == SignalForm::Rgb,
            SyncType::Separate | SyncType::SeparateHv => !self.form.is_encoded(),
        };
        if !sync_ok {
            return Err(invalid(format!(
                "{:?} sync is not valid for {:?} on {:?}",
                self.sync, self.form, self.line_standard
            )));
        }
        Ok(())
    }
}

/// A dropout: samples `start..end` of line `line` (0-based within the field) that the playback
/// lost. A tape engine marks them as a deck's dropout detector would, for a TBC's dropout
/// compensator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Dropout {
    pub line: u32,
    pub start: u32,
    pub end: u32,
}

/// One field (interlaced) or frame (progressive) of an `[ANALOG-VIDEO]` signal.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalogField {
    format: AnalogFormat,
    field_index: u64,
    samples_per_line: u32,
    line_count: u32,
    channels: Vec<Vec<f32>>,
    timing_offsets: Vec<f32>,
    dropouts: Vec<Dropout>,
}

impl AnalogField {
    /// A field at blanking level (0 V). `field_index` counts fields (or progressive frames) from
    /// the start of the stream; it fixes the field's parity and its subcarrier phase.
    pub fn new(format: AnalogFormat, field_index: u64) -> Result<Self, CoreError> {
        format.validate()?;
        let samples_per_line = format.samples_per_line()?;
        let line_count =
            format.line_standard.lines_per_field()[field_in_frame(&format, field_index)];
        let len = line_count as usize * samples_per_line as usize;
        Ok(AnalogField {
            format,
            field_index,
            samples_per_line,
            line_count,
            channels: vec![vec![0.0; len]; format.channel_count()],
            timing_offsets: vec![0.0; line_count as usize],
            dropouts: Vec::new(),
        })
    }

    pub fn format(&self) -> &AnalogFormat {
        &self.format
    }

    pub fn field_index(&self) -> u64 {
        self.field_index
    }

    /// The same samples read as colour system `system`: a decoder set to another standard
    /// misreads the signal this way. The line standard stays, so `system` must be carried on it.
    pub fn read_as(mut self, system: ColorSystem) -> Result<AnalogField, CoreError> {
        let format = AnalogFormat {
            color_system: Some(system),
            ..self.format
        };
        if !self.format.form.is_encoded() {
            return Err(invalid(
                "only an encoded signal can be read as another colour system",
            ));
        }
        format.validate()?;
        self.format = format;
        Ok(self)
    }

    pub fn samples_per_line(&self) -> u32 {
        self.samples_per_line
    }

    pub fn line_count(&self) -> u32 {
        self.line_count
    }

    /// 0 for the first field of a frame (or a progressive frame), 1 for the second.
    pub fn field_in_frame(&self) -> usize {
        field_in_frame(&self.format, self.field_index)
    }

    /// The frame line number (1-based, as standards count) of this field's first line.
    pub fn first_frame_line(&self) -> u32 {
        match self.field_in_frame() {
            0 => 1,
            _ => self.format.line_standard.lines_per_field()[0] + 1,
        }
    }

    /// Lines from the start of the stream to line `n` of this field. Feeds
    /// [`ColorSystem::subcarrier_phase`].
    pub fn absolute_line(&self, n: u32) -> u64 {
        let standard = self.format.line_standard;
        let total = u64::from(standard.total_lines());
        let before = if standard.is_interlaced() {
            (self.field_index / 2) * total
                + (self.field_index % 2) * u64::from(standard.lines_per_field()[0])
        } else {
            self.field_index * total
        };
        before + u64::from(n)
    }

    /// All samples of channel `ch`, line by line.
    pub fn channel(&self, ch: usize) -> &[f32] {
        &self.channels[ch]
    }

    pub fn channel_mut(&mut self, ch: usize) -> &mut [f32] {
        &mut self.channels[ch]
    }

    /// Line `n` (0-based within the field) of channel `ch`.
    pub fn line(&self, ch: usize, n: u32) -> &[f32] {
        let (start, end) = self.line_bounds(n);
        &self.channels[ch][start..end]
    }

    pub fn line_mut(&mut self, ch: usize, n: u32) -> &mut [f32] {
        let (start, end) = self.line_bounds(n);
        &mut self.channels[ch][start..end]
    }

    /// Per-line timing offsets in samples (positive = late). Time-base errors are carried here
    /// and applied by resampling only when a module needs the signal on the nominal grid.
    pub fn timing_offsets(&self) -> &[f32] {
        &self.timing_offsets
    }

    pub fn timing_offsets_mut(&mut self) -> &mut [f32] {
        &mut self.timing_offsets
    }

    /// The dropout map: the spans the playback lost, sorted by line and start, never
    /// overlapping or touching.
    pub fn dropouts(&self) -> &[Dropout] {
        &self.dropouts
    }

    /// Marks samples `range` of line `line` as a dropout, merged with any span it overlaps or
    /// touches. Refuses a line outside the field and an empty or out-of-line range.
    pub fn add_dropout(&mut self, line: u32, range: std::ops::Range<u32>) -> Result<(), CoreError> {
        if line >= self.line_count {
            return Err(invalid(format!(
                "dropout on line {line}, but the field has {} lines",
                self.line_count
            )));
        }
        if range.start >= range.end || range.end > self.samples_per_line {
            return Err(invalid(format!(
                "dropout samples {}..{} are not inside a line of {} samples",
                range.start, range.end, self.samples_per_line
            )));
        }
        let mut new = Dropout {
            line,
            start: range.start,
            end: range.end,
        };
        self.dropouts.retain(|d| {
            let touches = d.line == line && d.start <= new.end && new.start <= d.end;
            if touches {
                new.start = new.start.min(d.start);
                new.end = new.end.max(d.end);
            }
            !touches
        });
        let at = self.dropouts.partition_point(|d| *d < new);
        self.dropouts.insert(at, new);
        Ok(())
    }

    /// Removes every dropout (after a dropout compensator, or a module that rebuilds the lines).
    pub fn clear_dropouts(&mut self) {
        self.dropouts.clear();
    }

    /// Copies `other`'s playback information: its timing offsets and its dropout map. Modules
    /// that make a new field from an input with the same lines use it, so time-base errors and
    /// dropouts travel with the signal. At another sample rate the dropouts are rescaled to it
    /// (and the offsets are left in the input's samples, as they always were).
    ///
    /// # Panics
    /// If the fields have different line counts.
    pub fn copy_playback_from(&mut self, other: &AnalogField) {
        assert_eq!(
            self.line_count, other.line_count,
            "playback information needs the same lines"
        );
        self.timing_offsets.copy_from_slice(&other.timing_offsets);
        self.dropouts = rescaled(
            &other.dropouts,
            other.samples_per_line,
            self.samples_per_line,
        );
    }

    /// Copies `other`'s dropout map with its lines moved up by `shift` (a dropout on line
    /// n + shift lands on line n; those moved out of the field are dropped), as a decoder's
    /// vertical sync moves the picture.
    pub fn copy_dropouts_shifted(&mut self, other: &AnalogField, shift: i32) {
        self.dropouts = rescaled(
            &other.dropouts,
            other.samples_per_line,
            self.samples_per_line,
        )
        .into_iter()
        .filter_map(|d| {
            let line = i64::from(d.line) - i64::from(shift);
            (0..i64::from(self.line_count))
                .contains(&line)
                .then_some(Dropout {
                    line: line as u32,
                    ..d
                })
        })
        .collect();
    }

    fn line_bounds(&self, n: u32) -> (usize, usize) {
        assert!(
            n < self.line_count,
            "line {n} out of range ({} lines)",
            self.line_count
        );
        let spl = self.samples_per_line as usize;
        (n as usize * spl, (n as usize + 1) * spl)
    }
}

/// `dropouts` on lines of `from` samples, moved to lines of `to` samples.
fn rescaled(dropouts: &[Dropout], from: u32, to: u32) -> Vec<Dropout> {
    if from == to {
        return dropouts.to_vec();
    }
    let scale = |i: u32, up: bool| {
        let v = u64::from(i) * u64::from(to);
        let q = v / u64::from(from) + u64::from(up && v % u64::from(from) != 0);
        q.min(u64::from(to)) as u32
    };
    dropouts
        .iter()
        .map(|d| Dropout {
            line: d.line,
            start: scale(d.start, false),
            end: scale(d.end, true),
        })
        .filter(|d| d.start < d.end)
        .collect()
}

fn field_in_frame(format: &AnalogFormat, field_index: u64) -> usize {
    if format.line_standard.is_interlaced() {
        (field_index % 2) as usize
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::standards::{HdRate, HdScan};

    #[test]
    fn field_sizes_and_lines() {
        let fmt = AnalogFormat::composite(ColorSystem::NtscM, 2);
        let f0 = AnalogField::new(fmt, 0).unwrap();
        let f1 = AnalogField::new(fmt, 1).unwrap();
        assert_eq!((f0.line_count(), f1.line_count()), (263, 262));
        assert_eq!(f0.samples_per_line(), 1716);
        assert_eq!(f0.line(0, 262).len(), 1716);
        assert_eq!(f1.first_frame_line(), 264);
        assert_eq!(f0.timing_offsets().len(), 263);
        assert!(f0.dropouts().is_empty());
    }

    #[test]
    fn absolute_lines() {
        let ntsc = AnalogFormat::composite(ColorSystem::NtscM, 1);
        let abs = |k| AnalogField::new(ntsc, k).unwrap().absolute_line(0);
        assert_eq!((abs(0), abs(1), abs(2), abs(3)), (0, 263, 525, 788));
        let pal = AnalogFormat::composite(ColorSystem::Pal, 1);
        let abs = |k| AnalogField::new(pal, k).unwrap().absolute_line(0);
        assert_eq!((abs(0), abs(1), abs(2)), (0, 313, 625));
        // Progressive: one unit per frame.
        let p240 = AnalogFormat {
            line_standard: LineStandard::P240_DEFAULT,
            ..AnalogFormat::composite(ColorSystem::NtscM, 1)
        };
        let f = AnalogField::new(p240, 3).unwrap();
        assert_eq!((f.line_count(), f.absolute_line(5)), (262, 3 * 262 + 5));
    }

    #[test]
    fn channels() {
        assert_eq!(SignalForm::Rf.channel_count(), 2);
        let rgb = AnalogFormat {
            sync: SyncType::Separate,
            ..AnalogFormat::component(LineStandard::Sd625, SignalForm::Rgb, 1)
        };
        assert_eq!(rgb.channel_count(), 4);
        assert_eq!(
            AnalogField::new(rgb, 0).unwrap().channel(3).len(),
            313 * 864
        ); // RGBHV: H and V sync on two more channels, SD and HD, never on encoded signals.
        let hv = AnalogFormat {
            sync: SyncType::SeparateHv,
            ..rgb
        };
        assert_eq!(hv.channel_count(), 5);
        assert!(hv.validate().is_ok());
        let hd = LineStandard::Hd720 { rate: HdRate::R50 };
        let hd_hv = AnalogFormat {
            sync: SyncType::SeparateHv,
            ..AnalogFormat::component(hd, SignalForm::YPbPr, 1)
        };
        assert!(hd_hv.validate().is_ok());
        let cvbs = AnalogFormat {
            sync: SyncType::SeparateHv,
            ..AnalogFormat::composite(ColorSystem::Pal, 1)
        };
        assert!(cvbs.validate().is_err());
    }

    #[test]
    fn validation() {
        let hd = LineStandard::Hd1080 {
            rate: HdRate::R29_97,
            scan: HdScan::Interlaced,
        };
        assert!(
            AnalogFormat::component(hd, SignalForm::YPbPr, 1)
                .validate()
                .is_ok()
        );
        // Composite on HD, a 625 system on 525 lines, and component with a colour system.
        let bad_hd = AnalogFormat {
            line_standard: hd,
            sample_rate: SampleRate::for_standard(hd, 1),
            ..AnalogFormat::composite(ColorSystem::NtscM, 1)
        };
        assert!(bad_hd.validate().is_err());
        let bad_std = AnalogFormat {
            line_standard: LineStandard::Sd525,
            ..AnalogFormat::composite(ColorSystem::Pal, 1)
        };
        assert!(bad_std.validate().is_err());
        let bad_comp = AnalogFormat {
            color_system: Some(ColorSystem::Pal),
            ..AnalogFormat::component(LineStandard::Sd625, SignalForm::YPbPr, 1)
        };
        assert!(bad_comp.validate().is_err());
        let sog_on_ypbpr = AnalogFormat {
            sync: SyncType::SyncOnGreen,
            ..AnalogFormat::component(LineStandard::Sd625, SignalForm::YPbPr, 1)
        };
        assert!(sog_on_ypbpr.validate().is_err());
    }

    #[test]
    fn dropout_map() {
        let fmt = AnalogFormat::composite(ColorSystem::NtscM, 2);
        let mut f = AnalogField::new(fmt, 0).unwrap();
        let spl = f.samples_per_line();
        f.add_dropout(40, 300..320).unwrap();
        f.add_dropout(12, 10..20).unwrap();
        f.add_dropout(40, 100..110).unwrap();
        // Overlapping and touching spans merge.
        f.add_dropout(40, 315..330).unwrap();
        f.add_dropout(40, 110..115).unwrap();
        let d = |line, start, end| Dropout { line, start, end };
        assert_eq!(
            f.dropouts(),
            &[d(12, 10, 20), d(40, 100, 115), d(40, 300, 330)]
        );
        assert!(f.add_dropout(263, 0..1).is_err());
        assert!(f.add_dropout(1, 5..5).is_err());
        assert!(f.add_dropout(1, 0..spl + 1).is_err());

        let mut g = AnalogField::new(fmt, 0).unwrap();
        f.timing_offsets_mut()[7] = 0.5;
        g.copy_playback_from(&f);
        assert_eq!(g.dropouts(), f.dropouts());
        assert_eq!(g.timing_offsets()[7], 0.5);
        let mut h = AnalogField::new(fmt, 0).unwrap();
        h.copy_dropouts_shifted(&f, 20);
        assert_eq!(h.dropouts(), &[d(20, 100, 115), d(20, 300, 330)]);
        g.clear_dropouts();
        assert!(g.dropouts().is_empty());
    }
}
