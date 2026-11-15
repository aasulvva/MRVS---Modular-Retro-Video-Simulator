//! `[ANALOG]`: sampled analog video waveforms.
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

/// The format of an `[ANALOG]` signal.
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

/// One field (interlaced) or frame (progressive) of an `[ANALOG]` signal.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalogField {
    format: AnalogFormat,
    field_index: u64,
    samples_per_line: u32,
    line_count: u32,
    channels: Vec<Vec<f32>>,
    timing_offsets: Vec<f32>,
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
        })
    }

    pub fn format(&self) -> &AnalogFormat {
        &self.format
    }

    pub fn field_index(&self) -> u64 {
        self.field_index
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
}
