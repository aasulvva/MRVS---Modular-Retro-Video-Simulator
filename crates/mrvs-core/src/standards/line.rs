//! Line standards (raster timing) and sample clocks.
//!
//! Sources: ITU-R BT.470 / BT.1700 and SMPTE 170M (analog SD), ITU-R BT.601 (SD digital
//! sampling), SMPTE 274M (1080) and SMPTE 296M (720).

use crate::Rational;
use crate::error::{CoreError, incompatible, invalid};

/// Frame rate of an HD standard. For interlaced 1080 this is the frame rate (`R29_97` = 59.94i).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HdRate {
    R23_976,
    R24,
    R25,
    R29_97,
    R30,
    R50,
    R59_94,
    R60,
}

impl HdRate {
    /// The nominal integer rate (24 for 23.976) and whether the real rate is that divided by 1.001.
    pub const fn nominal(self) -> (u32, bool) {
        match self {
            HdRate::R23_976 => (24, true),
            HdRate::R24 => (24, false),
            HdRate::R25 => (25, false),
            HdRate::R29_97 => (30, true),
            HdRate::R30 => (30, false),
            HdRate::R50 => (50, false),
            HdRate::R59_94 => (60, true),
            HdRate::R60 => (60, false),
        }
    }

    pub const fn frame_rate(self) -> Rational {
        let (n, div) = self.nominal();
        if div {
            Rational::new(n as i64 * 1000, 1001)
        } else {
            Rational::integer(n as i64)
        }
    }
}

/// Scan type of a 1080-line standard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HdScan {
    Progressive,
    Interlaced,
}

/// A line standard: total lines, line rate, scan and timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineStandard {
    /// 525 lines, 59.94 Hz interlaced (NTSC-M/J, PAL-M).
    Sd525,
    /// 625 lines, 50 Hz interlaced (PAL, PAL-N, SECAM).
    Sd625,
    /// "240p": the 525 line rate with no half line, so every field lands on the same lines, as
    /// game consoles output. `lines` per frame is 262 on most consoles (≈60.05 Hz), 263 on some.
    P240 { lines: u16 },
    /// "288p": the 625 line rate with no half line. `lines` is 312 on most consoles (≈50.08 Hz).
    P288 { lines: u16 },
    /// 720 active lines, 750 total, progressive.
    Hd720 { rate: HdRate },
    /// 1080 active lines, 1125 total.
    Hd1080 { rate: HdRate, scan: HdScan },
}

impl LineStandard {
    /// The usual 240p raster (262 lines).
    pub const P240_DEFAULT: LineStandard = LineStandard::P240 { lines: 262 };
    /// The usual 288p raster (312 lines).
    pub const P288_DEFAULT: LineStandard = LineStandard::P288 { lines: 312 };

    /// Checks the combinations the enum allows but the real world doesn't: 1080i only exists at
    /// 25, 29.97 and 30 frames per second, and 240p/288p line counts must be near the real ones.
    pub fn validate(self) -> Result<(), CoreError> {
        match self {
            LineStandard::Hd1080 {
                rate,
                scan: HdScan::Interlaced,
            } if !matches!(rate, HdRate::R25 | HdRate::R29_97 | HdRate::R30) => Err(invalid(
                format!("1080i does not exist at {rate:?}; use 25, 29.97 or 30 (frame rate)"),
            )),
            LineStandard::P240 { lines } if !(250..=270).contains(&lines) => Err(invalid(format!(
                "240p needs 250–270 lines per frame, got {lines}"
            ))),
            LineStandard::P288 { lines } if !(300..=320).contains(&lines) => Err(invalid(format!(
                "288p needs 300–320 lines per frame, got {lines}"
            ))),
            _ => Ok(()),
        }
    }

    /// Total lines per frame.
    pub const fn total_lines(self) -> u32 {
        match self {
            LineStandard::Sd525 => 525,
            LineStandard::Sd625 => 625,
            LineStandard::P240 { lines } | LineStandard::P288 { lines } => lines as u32,
            LineStandard::Hd720 { .. } => 750,
            LineStandard::Hd1080 { .. } => 1125,
        }
    }

    pub const fn is_interlaced(self) -> bool {
        matches!(
            self,
            LineStandard::Sd525
                | LineStandard::Sd625
                | LineStandard::Hd1080 {
                    scan: HdScan::Interlaced,
                    ..
                }
        )
    }

    pub const fn is_hd(self) -> bool {
        matches!(
            self,
            LineStandard::Hd720 { .. } | LineStandard::Hd1080 { .. }
        )
    }

    /// Whether this standard can carry a composite colour signal (RF, composite, S-Video).
    pub const fn is_15khz(self) -> bool {
        !self.is_hd()
    }

    /// Lines in each unit of work, in whole lines. Interlaced standards split the odd line count
    /// the way ld-decode does: the first field gets the extra line (263/262, 313/312, 563/562),
    /// and the half lines live in the waveform. Progressive standards have one unit: the frame.
    pub const fn lines_per_field(self) -> [u32; 2] {
        let total = self.total_lines();
        if self.is_interlaced() {
            [total.div_ceil(2), total / 2]
        } else {
            [total, total]
        }
    }

    /// Fields (interlaced) or frames (progressive) per second.
    pub const fn field_rate(self) -> Rational {
        if self.is_interlaced() {
            self.frame_rate().mul(Rational::integer(2))
        } else {
            self.frame_rate()
        }
    }

    pub const fn frame_rate(self) -> Rational {
        match self {
            LineStandard::Sd525 => Rational::NTSC_FRAME,
            LineStandard::Sd625 => Rational::integer(25),
            LineStandard::P240 { .. } | LineStandard::P288 { .. } => self
                .line_frequency()
                .div(Rational::integer(self.total_lines() as i64)),
            LineStandard::Hd720 { rate } | LineStandard::Hd1080 { rate, .. } => rate.frame_rate(),
        }
    }

    /// Line frequency (fH) in Hz, exact.
    pub const fn line_frequency(self) -> Rational {
        match self {
            // fH(525) = 4.5 MHz / 286, which gives exactly 30000/1001 frames per second.
            LineStandard::Sd525 | LineStandard::P240 { .. } => Rational::new(4_500_000, 286),
            LineStandard::Sd625 | LineStandard::P288 { .. } => Rational::integer(15_625),
            LineStandard::Hd720 { rate } | LineStandard::Hd1080 { rate, .. } => rate
                .frame_rate()
                .mul(Rational::integer(self.total_lines() as i64)),
        }
    }

    /// Active picture lines per frame in the analog raster (486 for 525, 575 + two half lines
    /// counted as 576 for 625). Which frame lines they are is defined with the sync generator.
    pub const fn active_lines(self) -> u32 {
        match self {
            LineStandard::Sd525 => 486,
            LineStandard::Sd625 => 576,
            LineStandard::P240 { .. } => 240,
            LineStandard::P288 { .. } => 288,
            LineStandard::Hd720 { .. } => 720,
            LineStandard::Hd1080 { .. } => 1080,
        }
    }

    /// The sample clock this standard's digital timing is defined at (multiplier 1).
    pub const fn native_clock(self) -> BaseClock {
        match self {
            LineStandard::Sd525
            | LineStandard::Sd625
            | LineStandard::P240 { .. }
            | LineStandard::P288 { .. } => BaseClock::Sd13_5,
            LineStandard::Hd720 { rate } | LineStandard::Hd1080 { rate, .. } => {
                let (nominal, div1001) = rate.nominal();
                let fast = matches!(
                    self,
                    LineStandard::Hd1080 {
                        scan: HdScan::Progressive,
                        ..
                    }
                ) && nominal >= 50;
                match (fast, div1001) {
                    (false, false) => BaseClock::Hd74_25,
                    (false, true) => BaseClock::Hd74_25Div1001,
                    (true, false) => BaseClock::Hd148_5,
                    (true, true) => BaseClock::Hd148_5Div1001,
                }
            }
        }
    }

    /// Digital line timing at the native clock.
    pub const fn digital_timing(self) -> DigitalLineTiming {
        match self {
            // BT.601: 0H to the first active sample is 122 (525) / 132 (625) samples.
            LineStandard::Sd525 | LineStandard::P240 { .. } => DigitalLineTiming {
                total: 858,
                active: 720,
                zero_h_to_active: 122,
                sync_half: 0,
            },
            LineStandard::Sd625 | LineStandard::P288 { .. } => DigitalLineTiming {
                total: 864,
                active: 720,
                zero_h_to_active: 132,
                sync_half: 0,
            },
            LineStandard::Hd720 { rate } => {
                let (nominal, _) = rate.nominal();
                DigitalLineTiming {
                    total: 74_250_000 / (nominal * 750),
                    active: 1280,
                    zero_h_to_active: 260,
                    sync_half: 40,
                }
            }
            LineStandard::Hd1080 { rate, scan } => {
                let (nominal, _) = rate.nominal();
                // Interlaced: `nominal` is the frame rate; 1080p50/60 use the 148.5 MHz clock.
                let frames = if matches!(scan, HdScan::Progressive) && nominal >= 50 {
                    nominal / 2
                } else {
                    nominal
                };
                DigitalLineTiming {
                    total: 74_250_000 / (frames * 1125),
                    active: 1920,
                    zero_h_to_active: 192,
                    sync_half: 44,
                }
            }
        }
    }

    /// Analog horizontal timing for 15 kHz standards (`None` for HD, which is defined in samples).
    pub const fn analog_timing(self) -> Option<AnalogLineTiming> {
        match self {
            LineStandard::Sd525 | LineStandard::P240 { .. } => Some(AnalogLineTiming {
                line_us: 1e6 * 286.0 / 4_500_000.0,
                h_blanking_us: 10.9,
                front_porch_us: 1.5,
                sync_us: 4.7,
                back_porch_us: 4.7,
            }),
            LineStandard::Sd625 | LineStandard::P288 { .. } => Some(AnalogLineTiming {
                line_us: 64.0,
                h_blanking_us: 12.05,
                front_porch_us: 1.65,
                sync_us: 4.7,
                back_porch_us: 5.7,
            }),
            LineStandard::Hd720 { .. } | LineStandard::Hd1080 { .. } => None,
        }
    }

    /// Vertical sync structure for 15 kHz standards (`None` for HD and progressive SD, whose
    /// vertical interval is produced by the sync generator).
    pub const fn vertical_timing(self) -> Option<VerticalTiming> {
        match self {
            LineStandard::Sd525 => Some(VerticalTiming {
                pre_equalising_half_lines: 6,
                broad_half_lines: 6,
                post_equalising_half_lines: 6,
                equalising_pulse_us: 2.3,
                broad_serration_us: 4.7,
            }),
            LineStandard::Sd625 => Some(VerticalTiming {
                pre_equalising_half_lines: 5,
                broad_half_lines: 5,
                post_equalising_half_lines: 5,
                equalising_pulse_us: 2.35,
                broad_serration_us: 4.7,
            }),
            _ => None,
        }
    }
}

/// Horizontal timing in samples at a standard's native clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DigitalLineTiming {
    /// Samples per total line.
    pub total: u32,
    /// Active samples.
    pub active: u32,
    /// Samples from the timing reference 0H (the half-amplitude point of the sync's leading edge,
    /// or the tri-level zero crossing in HD) to the first active sample.
    pub zero_h_to_active: u32,
    /// HD tri-level sync: width of each half of the pulse, either side of 0H (0 for SD).
    pub sync_half: u32,
}

impl DigitalLineTiming {
    /// Samples from the last active sample to 0H.
    pub const fn front_porch_to_zero_h(self) -> u32 {
        self.total - self.active - self.zero_h_to_active
    }
}

/// Analog horizontal timing (nominal values), in microseconds from 0H.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalogLineTiming {
    /// Total line period.
    pub line_us: f64,
    /// Horizontal blanking interval (front porch + sync + back porch).
    pub h_blanking_us: f64,
    /// End of active video to 0H.
    pub front_porch_us: f64,
    /// Line sync pulse width.
    pub sync_us: f64,
    /// End of sync to start of active video.
    pub back_porch_us: f64,
}

impl AnalogLineTiming {
    /// Active line duration.
    pub fn active_us(self) -> f64 {
        self.line_us - self.h_blanking_us
    }
}

/// Field-sync structure of an interlaced 15 kHz standard (BT.1700 / SMPTE 170M).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VerticalTiming {
    /// Equalising pulses (one per half line) before the broad pulses.
    pub pre_equalising_half_lines: u32,
    /// Broad (field sync) pulses, one per half line.
    pub broad_half_lines: u32,
    /// Equalising pulses after the broad pulses.
    pub post_equalising_half_lines: u32,
    /// Width of an equalising pulse.
    pub equalising_pulse_us: f64,
    /// Width of the serration (the gap) between broad pulses.
    pub broad_serration_us: f64,
}

/// Base sample clocks. Analog signals are sampled line-locked at a multiple of one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BaseClock {
    /// 13.5 MHz (BT.601 SD).
    Sd13_5,
    /// 74.25 MHz (720p, 1080i, 1080p ≤ 30).
    Hd74_25,
    /// 74.25 / 1.001 MHz.
    Hd74_25Div1001,
    /// 148.5 MHz (1080p50/60).
    Hd148_5,
    /// 148.5 / 1.001 MHz.
    Hd148_5Div1001,
}

impl BaseClock {
    pub const fn hz(self) -> Rational {
        match self {
            BaseClock::Sd13_5 => Rational::integer(13_500_000),
            BaseClock::Hd74_25 => Rational::integer(74_250_000),
            BaseClock::Hd74_25Div1001 => Rational::new(74_250_000_000, 1001),
            BaseClock::Hd148_5 => Rational::integer(148_500_000),
            BaseClock::Hd148_5Div1001 => Rational::new(148_500_000_000, 1001),
        }
    }
}

/// A line-locked sample rate: `multiplier` × the standard's native clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SampleRate {
    pub base: BaseClock,
    pub multiplier: u32,
}

impl SampleRate {
    /// `multiplier` × the native clock of `standard` (for example 4 × 13.5 = 54 MHz for SD).
    pub const fn for_standard(standard: LineStandard, multiplier: u32) -> Self {
        SampleRate {
            base: standard.native_clock(),
            multiplier,
        }
    }

    pub const fn hz(self) -> Rational {
        self.base
            .hz()
            .mul(Rational::integer(self.multiplier as i64))
    }

    /// Samples per line for `standard` at this rate.
    pub fn samples_per_line(self, standard: LineStandard) -> Result<u32, CoreError> {
        if self.base != standard.native_clock() {
            return Err(incompatible(format!(
                "sample clock {:?} does not match {standard:?} (needs {:?})",
                self.base,
                standard.native_clock()
            )));
        }
        if self.multiplier == 0 {
            return Err(incompatible("sample rate multiplier must be at least 1"));
        }
        Ok(standard.digital_timing().total * self.multiplier)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spl(standard: LineStandard, mult: u32) -> u32 {
        SampleRate::for_standard(standard, mult)
            .samples_per_line(standard)
            .unwrap()
    }

    #[test]
    fn sd_samples_per_line() {
        assert_eq!(spl(LineStandard::Sd525, 1), 858);
        assert_eq!(spl(LineStandard::Sd625, 1), 864);
        assert_eq!(spl(LineStandard::Sd525, 4), 3432);
        assert_eq!(spl(LineStandard::Sd625, 4), 3456);
        // Cross-check against the line period: 13.5 MHz × 63.5556 µs and × 64 µs.
        let fs = 13.5e6;
        let t525 = LineStandard::Sd525.analog_timing().unwrap().line_us * 1e-6;
        assert!((fs * t525 - 858.0).abs() < 1e-6);
    }

    #[test]
    fn hd_samples_per_line() {
        let hd1080 = |rate, scan| LineStandard::Hd1080 { rate, scan };
        assert_eq!(spl(hd1080(HdRate::R29_97, HdScan::Interlaced), 1), 2200);
        assert_eq!(spl(hd1080(HdRate::R25, HdScan::Interlaced), 1), 2640);
        assert_eq!(spl(hd1080(HdRate::R23_976, HdScan::Progressive), 1), 2750);
        assert_eq!(spl(hd1080(HdRate::R59_94, HdScan::Progressive), 1), 2200);
        assert_eq!(spl(hd1080(HdRate::R50, HdScan::Progressive), 1), 2640);
        assert_eq!(
            spl(
                LineStandard::Hd720 {
                    rate: HdRate::R59_94
                },
                1
            ),
            1650
        );
        assert_eq!(spl(LineStandard::Hd720 { rate: HdRate::R50 }, 1), 1980);
        assert_eq!(
            hd1080(HdRate::R59_94, HdScan::Progressive).native_clock(),
            BaseClock::Hd148_5Div1001
        );
    }

    #[test]
    fn hd_porches() {
        let t = LineStandard::Hd1080 {
            rate: HdRate::R29_97,
            scan: HdScan::Interlaced,
        }
        .digital_timing();
        assert_eq!(t.front_porch_to_zero_h(), 88);
        let t = LineStandard::Hd1080 {
            rate: HdRate::R25,
            scan: HdScan::Interlaced,
        }
        .digital_timing();
        assert_eq!(t.front_porch_to_zero_h(), 528);
        let t = LineStandard::Hd720 { rate: HdRate::R60 }.digital_timing();
        assert_eq!(t.front_porch_to_zero_h(), 110);
    }

    #[test]
    fn line_and_field_rates() {
        let fh = LineStandard::Sd525.line_frequency().to_f64();
        assert!((fh - 15_734.265_734).abs() < 1e-5);
        assert_eq!(LineStandard::Sd525.field_rate(), Rational::NTSC_FIELD);
        assert_eq!(LineStandard::Sd625.field_rate(), Rational::integer(50));
        assert_eq!(
            LineStandard::Sd625.line_frequency(),
            Rational::integer(15_625)
        );
        // fH = total lines × frame rate for every standard.
        for s in [
            LineStandard::Sd525,
            LineStandard::Sd625,
            LineStandard::Hd720 {
                rate: HdRate::R59_94,
            },
            LineStandard::Hd1080 {
                rate: HdRate::R25,
                scan: HdScan::Interlaced,
            },
        ] {
            assert_eq!(
                s.line_frequency(),
                s.frame_rate()
                    .mul(Rational::integer(s.total_lines() as i64))
            );
        }
        // 240p/288p: ≈60.05 / ≈50.08 frames per second.
        assert!((LineStandard::P240_DEFAULT.frame_rate().to_f64() - 60.0545).abs() < 1e-3);
        assert!((LineStandard::P288_DEFAULT.frame_rate().to_f64() - 50.0801).abs() < 1e-3);
    }

    #[test]
    fn field_line_split() {
        assert_eq!(LineStandard::Sd525.lines_per_field(), [263, 262]);
        assert_eq!(LineStandard::Sd625.lines_per_field(), [313, 312]);
        assert_eq!(LineStandard::P240_DEFAULT.lines_per_field(), [262, 262]);
        let hd = LineStandard::Hd1080 {
            rate: HdRate::R25,
            scan: HdScan::Interlaced,
        };
        assert_eq!(hd.lines_per_field(), [563, 562]);
    }

    #[test]
    fn analog_blanking_adds_up() {
        for s in [LineStandard::Sd525, LineStandard::Sd625] {
            let t = s.analog_timing().unwrap();
            let sum = t.front_porch_us + t.sync_us + t.back_porch_us;
            assert!((sum - t.h_blanking_us).abs() < 1e-9, "{s:?}");
        }
        assert!((LineStandard::Sd625.analog_timing().unwrap().active_us() - 51.95).abs() < 1e-9);
    }

    #[test]
    fn validate_rejects_unreal_standards() {
        let i = |rate| LineStandard::Hd1080 {
            rate,
            scan: HdScan::Interlaced,
        };
        assert!(i(HdRate::R29_97).validate().is_ok());
        assert!(i(HdRate::R59_94).validate().is_err());
        assert!(LineStandard::P240 { lines: 263 }.validate().is_ok());
        assert!(LineStandard::P240 { lines: 525 }.validate().is_err());
    }

    #[test]
    fn mismatched_clock_is_rejected() {
        let rate = SampleRate {
            base: BaseClock::Hd74_25,
            multiplier: 1,
        };
        assert!(rate.samples_per_line(LineStandard::Sd525).is_err());
    }
}
