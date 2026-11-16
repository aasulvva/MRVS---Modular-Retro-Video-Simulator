//! Colour systems: subcarriers, burst and the exact subcarrier phase.
//!
//! Sources: ITU-R BT.470 / BT.1700, SMPTE 170M.
//!
//! The phase origin is the +U reference subcarrier at phase 0 at 0H of line 1 of field 1
//! (absolute line 0). That is SMPTE 170M's colour field I (the burst's first zero crossing on
//! line 10 is positive-going, SC/H 0°) and EBU D 23 / BT.1700's PAL field 1 of 8.
//!
//! PAL-60, NTSC-4.43 and NTSC-50 are not standards: they are the hybrids multi-standard VCRs,
//! DVD players and game consoles produced, built from their parent systems' parts. They have no
//! defined SC/H or short colour-field sequence.
//!
//! B/W 525 and B/W 625 are monochrome: the line standard's sync and levels with no subcarrier and
//! no burst (RS-170 on 525 lines, with its 7.5 IRE setup; CCIR's 0.7/0.3 V on 625).

use super::line::LineStandard;
use crate::Rational;

/// A colour encoding system for RF, composite and S-Video signals.
///
/// The RF system letter (B, G, I, D/K, L, M, N) only matters for the RF module; colour encoding
/// is the same for all of PAL-B/G/D/K/I, so they share [`ColorSystem::Pal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorSystem {
    /// NTSC with 7.5 IRE setup (North America).
    NtscM,
    /// NTSC without setup (Japan).
    NtscJ,
    /// PAL-B/G/D/K/I (625 lines, 4.43 MHz).
    Pal,
    /// PAL-M (Brazil: 525 lines, 3.58 MHz, 7.5 IRE setup).
    PalM,
    /// PAL-N / PAL-Nc (Argentina, Paraguay, Uruguay: 625 lines, 3.58 MHz).
    PalN,
    /// SECAM (FM colour difference subcarriers, line-sequential).
    Secam,
    /// PAL-60: PAL colour at 4.43 MHz on 525/59.94 (PAL consoles' 60 Hz mode, multi-standard
    /// VCRs and DVD players playing NTSC material on PAL TVs). Non-standard.
    Pal60,
    /// NTSC-4.43: NTSC colour at 4.43 MHz on 525/59.94 (multi-standard VCRs playing NTSC tapes
    /// on PAL TVs). Non-standard.
    Ntsc443,
    /// NTSC-50: NTSC colour at 3.58 MHz on 625/50. Rare and non-standard.
    Ntsc50,
    /// Monochrome on 525/59.94 (RS-170: 7.5 IRE setup, no subcarrier, no burst).
    Mono525,
    /// Monochrome on 625/50 (CCIR: no setup, no subcarrier, no burst).
    Mono625,
}

/// How a colour system carries chroma.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subcarrier {
    /// Quadrature amplitude modulation (NTSC, PAL). `cycles_per_line` is exact: fsc / fH as a
    /// fraction (numerator, denominator).
    Qam { cycles_per_line: (u64, u64) },
    /// SECAM's two FM subcarrier rest frequencies in Hz (D'B and D'R lines).
    SecamFm { db_hz: u32, dr_hz: u32 },
}

/// Colour burst phase.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BurstPhase {
    /// The same phase on every line, in degrees relative to the +U (B-Y) axis (NTSC: 180°).
    Fixed(f64),
    /// PAL's swinging burst: `base ± swing` degrees on alternate lines (180° ± 45° = ±135°).
    Swinging { base: f64, swing: f64 },
}

/// Colour burst timing, size and phase.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BurstSpec {
    /// Start of burst after 0H.
    pub start_us: f64,
    /// Burst length in subcarrier cycles.
    pub cycles: f64,
    /// Peak-to-peak amplitude in volts.
    pub amplitude_pp_v: f64,
    pub phase: BurstPhase,
}

impl ColorSystem {
    /// The interlaced line standard this system is defined for.
    pub const fn line_standard(self) -> LineStandard {
        match self {
            ColorSystem::NtscM
            | ColorSystem::NtscJ
            | ColorSystem::PalM
            | ColorSystem::Pal60
            | ColorSystem::Ntsc443
            | ColorSystem::Mono525 => LineStandard::Sd525,
            ColorSystem::Pal
            | ColorSystem::PalN
            | ColorSystem::Secam
            | ColorSystem::Ntsc50
            | ColorSystem::Mono625 => LineStandard::Sd625,
        }
    }

    /// Whether this system can be used with `standard`: its own interlaced standard, or the
    /// matching 240p/288p console raster at the same line rate.
    pub const fn supports(self, standard: LineStandard) -> bool {
        matches!(
            (self.line_standard(), standard),
            (
                LineStandard::Sd525,
                LineStandard::Sd525 | LineStandard::P240 { .. }
            ) | (
                LineStandard::Sd625,
                LineStandard::Sd625 | LineStandard::P288 { .. }
            )
        )
    }

    /// Whether black sits 7.5 IRE above blanking.
    pub const fn has_setup(self) -> bool {
        matches!(
            self,
            ColorSystem::NtscM
                | ColorSystem::PalM
                | ColorSystem::Ntsc443
                | ColorSystem::Ntsc50
                | ColorSystem::Mono525
        )
    }

    /// Whether this is a monochrome (B/W) system: no subcarrier, no burst, no chroma.
    pub const fn is_monochrome(self) -> bool {
        matches!(self, ColorSystem::Mono525 | ColorSystem::Mono625)
    }

    /// Whether chroma is PAL-encoded (V switched on alternate lines, swinging burst).
    pub const fn is_pal(self) -> bool {
        matches!(
            self,
            ColorSystem::Pal | ColorSystem::PalM | ColorSystem::PalN | ColorSystem::Pal60
        )
    }

    /// Whether this is one of the non-standard hybrids (PAL-60, NTSC-4.43, NTSC-50).
    pub const fn is_hybrid(self) -> bool {
        matches!(
            self,
            ColorSystem::Pal60 | ColorSystem::Ntsc443 | ColorSystem::Ntsc50
        )
    }

    /// How chroma is carried (`None` for the monochrome systems).
    pub const fn subcarrier(self) -> Option<Subcarrier> {
        let cycles_per_line = match self {
            // 455/2 = 227.5
            ColorSystem::NtscM | ColorSystem::NtscJ => (455, 2),
            // 283.75 + 1/625 (the 25 Hz offset) = 709379/2500
            ColorSystem::Pal => (709_379, 2500),
            // 227.25 = 909/4
            ColorSystem::PalM => (909, 4),
            // 229.25 + 1/625 = 573129/2500
            ColorSystem::PalN => (573_129, 2500),
            // 4 433 618.75 Hz on 525 lines: 4 433 618.75 × 286 / 4.5 MHz = 101441197/360000
            ColorSystem::Pal60 | ColorSystem::Ntsc443 => (101_441_197, 360_000),
            // 315/88 MHz on 625 lines: 315 MHz / (88 × 15 625 Hz) = 2520/11
            ColorSystem::Ntsc50 => (2520, 11),
            // 272 fH = 4.250 MHz, 282 fH = 4.40625 MHz
            ColorSystem::Secam => {
                return Some(Subcarrier::SecamFm {
                    db_hz: 4_250_000,
                    dr_hz: 4_406_250,
                });
            }
            ColorSystem::Mono525 | ColorSystem::Mono625 => return None,
        };
        Some(Subcarrier::Qam { cycles_per_line })
    }

    /// Subcarrier frequency in Hz (for SECAM, the D'B rest frequency; `None` for monochrome).
    pub const fn fsc(self) -> Option<Rational> {
        match self.subcarrier() {
            Some(Subcarrier::Qam {
                cycles_per_line: (n, d),
            }) => {
                Some(Rational::new(n as i64, d as i64).mul(self.line_standard().line_frequency()))
            }
            Some(Subcarrier::SecamFm { db_hz, .. }) => Some(Rational::integer(db_hz as i64)),
            None => None,
        }
    }

    /// Subcarrier cycles per line as a float (`None` for SECAM and monochrome).
    pub fn cycles_per_line(self) -> Option<f64> {
        match self.subcarrier() {
            Some(Subcarrier::Qam {
                cycles_per_line: (n, d),
            }) => Some(n as f64 / d as f64),
            _ => None,
        }
    }

    /// Subcarrier phase, in cycles in [0, 1), at the start (0H) of a line counted from the
    /// start of the stream. Computed in integers, so it is exact for any stream length.
    /// `None` for SECAM and monochrome.
    pub fn subcarrier_phase(self, absolute_line: u64) -> Option<f64> {
        self.subcarrier_phase_at(absolute_line, 0, 1)
    }

    /// Subcarrier phase, in cycles in [0, 1), at `sample` within a line of a line-locked signal
    /// with `samples_per_line` samples. Exact. `None` for SECAM and monochrome.
    pub fn subcarrier_phase_at(
        self,
        absolute_line: u64,
        sample: u32,
        samples_per_line: u32,
    ) -> Option<f64> {
        let Some(Subcarrier::Qam {
            cycles_per_line: (n, d),
        }) = self.subcarrier()
        else {
            return None;
        };
        // phase = (absolute sample index) × n / (d × spl), modulo 1.
        let spl = u128::from(samples_per_line);
        let index = u128::from(absolute_line) * spl + u128::from(sample);
        let den = u128::from(d) * spl;
        let rem = (index * u128::from(n)) % den;
        Some(rem as f64 / den as f64)
    }

    /// Colour burst for this system (`None` for SECAM, which has no QAM burst, and for
    /// monochrome).
    pub const fn burst(self) -> Option<BurstSpec> {
        match self {
            // SMPTE 170M: 19 cycles after 0H (5.3 µs), 9 cycles, 40 IRE p-p, 180°.
            ColorSystem::NtscM | ColorSystem::NtscJ => Some(BurstSpec {
                start_us: 5.3,
                cycles: 9.0,
                amplitude_pp_v: 40.0 / 140.0,
                phase: BurstPhase::Fixed(180.0),
            }),
            // BT.1700: 5.6 µs after 0H, 10 cycles, 300 mV p-p, ±135°.
            ColorSystem::Pal => Some(BurstSpec {
                start_us: 5.6,
                cycles: 10.0,
                amplitude_pp_v: 0.3,
                phase: BurstPhase::Swinging {
                    base: 180.0,
                    swing: 45.0,
                },
            }),
            // BT.1700 525 PAL: 5.3 µs, 9 cycles.
            ColorSystem::PalM => Some(BurstSpec {
                start_us: 5.3,
                cycles: 9.0,
                amplitude_pp_v: 40.0 / 140.0,
                phase: BurstPhase::Swinging {
                    base: 180.0,
                    swing: 45.0,
                },
            }),
            // BT.1700 Argentina 625 PAL: 5.6 µs, 9 cycles.
            ColorSystem::PalN => Some(BurstSpec {
                start_us: 5.6,
                cycles: 9.0,
                amplitude_pp_v: 0.3,
                phase: BurstPhase::Swinging {
                    base: 180.0,
                    swing: 45.0,
                },
            }),
            // The hybrids: the raster's burst start, the encoding's burst length and level.
            ColorSystem::Pal60 => Some(BurstSpec {
                start_us: 5.3,
                cycles: 10.0,
                amplitude_pp_v: 0.3,
                phase: BurstPhase::Swinging {
                    base: 180.0,
                    swing: 45.0,
                },
            }),
            ColorSystem::Ntsc443 => Some(BurstSpec {
                start_us: 5.3,
                cycles: 9.0,
                amplitude_pp_v: 40.0 / 140.0,
                phase: BurstPhase::Fixed(180.0),
            }),
            ColorSystem::Ntsc50 => Some(BurstSpec {
                start_us: 5.6,
                cycles: 9.0,
                amplitude_pp_v: 40.0 / 140.0,
                phase: BurstPhase::Fixed(180.0),
            }),
            ColorSystem::Secam | ColorSystem::Mono525 | ColorSystem::Mono625 => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subcarrier_frequencies() {
        let f = |s: ColorSystem| s.fsc().unwrap().to_f64();
        assert!((f(ColorSystem::NtscM) - 3_579_545.454_5).abs() < 1e-3);
        assert_eq!(ColorSystem::Pal.fsc(), Some(Rational::new(17_734_475, 4))); // 4 433 618.75 exactly
        assert_eq!(ColorSystem::PalN.fsc(), Some(Rational::new(14_328_225, 4))); // 3 582 056.25 exactly
        // PAL-M: 227.25 × fH(525) = 3 575 611.89 Hz. (The often-quoted 3 575 611.49 Hz comes
        // from a slightly different Brazilian line-frequency definition.)
        assert!((f(ColorSystem::PalM) - 3_575_611.888).abs() < 1e-2);
        assert_eq!(
            ColorSystem::Secam.subcarrier(),
            Some(Subcarrier::SecamFm {
                db_hz: 4_250_000,
                dr_hz: 4_406_250
            })
        );
    }

    #[test]
    fn cycles_per_line() {
        assert_eq!(ColorSystem::NtscM.cycles_per_line(), Some(227.5));
        assert_eq!(
            ColorSystem::Pal.cycles_per_line(),
            Some(283.75 + 1.0 / 625.0)
        );
        assert_eq!(ColorSystem::PalM.cycles_per_line(), Some(227.25));
        assert_eq!(
            ColorSystem::PalN.cycles_per_line(),
            Some(229.25 + 1.0 / 625.0)
        );
        assert_eq!(ColorSystem::Secam.cycles_per_line(), None);
    }

    #[test]
    fn hybrid_subcarriers() {
        // PAL-60 and NTSC-4.43 carry PAL's exact 4 433 618.75 Hz on 525 lines.
        for s in [ColorSystem::Pal60, ColorSystem::Ntsc443] {
            assert_eq!(s.fsc(), ColorSystem::Pal.fsc());
            assert_eq!(s.line_standard(), LineStandard::Sd525);
            assert!(s.supports(LineStandard::P240_DEFAULT) && s.is_hybrid());
        }
        // NTSC-50 carries NTSC's 315/88 MHz on 625 lines.
        assert_eq!(ColorSystem::Ntsc50.fsc(), ColorSystem::NtscM.fsc());
        assert!(ColorSystem::Ntsc50.supports(LineStandard::Sd625));
        assert!(ColorSystem::Pal60.is_pal() && !ColorSystem::Ntsc443.is_pal());
        assert!(ColorSystem::Ntsc443.has_setup() && !ColorSystem::Pal60.has_setup());
        // The burst ends no later than its parents' (PAL-N's 9 cycles at 3.58 MHz end at
        // 8.11 µs), well inside the back porch.
        for s in [
            ColorSystem::Pal60,
            ColorSystem::Ntsc443,
            ColorSystem::Ntsc50,
        ] {
            let b = s.burst().unwrap();
            assert!(
                b.start_us + b.cycles / (s.fsc().unwrap().to_f64() / 1e6) < 8.2,
                "{s:?}"
            );
        }
    }

    #[test]
    fn ntsc_four_field_sequence() {
        let p = |l| ColorSystem::NtscM.subcarrier_phase(l).unwrap();
        // One frame (2 fields, 525 lines) inverts the phase; two frames (4 fields) repeat it.
        assert_eq!(p(0), 0.0);
        assert_eq!(p(525), 0.5);
        assert_eq!(p(1050), 0.0);
        assert_eq!(p(1), 0.5); // 227.5 cycles: consecutive lines are inverted
        // Still exact ten hours into a stream (≈566 million lines), rounded to a 4-field boundary.
        let lines_10h: u64 = 566_433_566 / 1050 * 1050;
        assert_eq!(p(lines_10h), 0.0);
        assert_eq!(p(lines_10h + 525), 0.5);
    }

    #[test]
    fn pal_eight_field_sequence() {
        let p = |l| ColorSystem::Pal.subcarrier_phase(l).unwrap();
        // Four frames (8 fields, 2500 lines) repeat; two frames (1250 lines) do not.
        assert_eq!(p(2500), 0.0);
        assert_ne!(p(1250), 0.0);
        for k in 1..2500 {
            assert_ne!(p(k), 0.0, "PAL phase repeated early at line {k}");
        }
    }

    #[test]
    fn phase_within_line() {
        // NTSC at 13.5 MHz: 858 samples per line carry 227.5 cycles.
        let ph = |s| ColorSystem::NtscM.subcarrier_phase_at(0, s, 858).unwrap();
        assert_eq!(ph(0), 0.0);
        let expected = (227.5 * 100.0 / 858.0) % 1.0;
        assert!((ph(100) - expected).abs() < 1e-12);
        // Sample 0 of the next line equals sample 858 of this line.
        assert_eq!(
            ColorSystem::NtscM.subcarrier_phase_at(1, 0, 858),
            ColorSystem::NtscM.subcarrier_phase_at(0, 858, 858)
        );
    }

    #[test]
    fn systems_and_standards() {
        assert!(ColorSystem::NtscM.supports(LineStandard::Sd525));
        assert!(ColorSystem::NtscM.supports(LineStandard::P240_DEFAULT));
        assert!(!ColorSystem::NtscM.supports(LineStandard::Sd625));
        assert!(ColorSystem::Pal.supports(LineStandard::P288_DEFAULT));
        assert!(ColorSystem::PalM.has_setup());
        assert!(!ColorSystem::NtscJ.has_setup());
        assert!(ColorSystem::Secam.burst().is_none());
    }

    #[test]
    fn monochrome() {
        for (s, standard) in [
            (ColorSystem::Mono525, LineStandard::Sd525),
            (ColorSystem::Mono625, LineStandard::Sd625),
        ] {
            assert!(s.is_monochrome() && !s.is_pal() && !s.is_hybrid());
            assert_eq!(s.line_standard(), standard);
            assert_eq!(s.subcarrier(), None);
            assert_eq!(s.fsc(), None);
            assert_eq!(s.cycles_per_line(), None);
            assert_eq!(s.subcarrier_phase(100), None);
            assert!(s.burst().is_none());
        }
        assert!(ColorSystem::Mono525.supports(LineStandard::P240_DEFAULT));
        assert!(ColorSystem::Mono625.supports(LineStandard::P288_DEFAULT));
        assert!(ColorSystem::Mono525.has_setup() && !ColorSystem::Mono625.has_setup());
        assert!(!ColorSystem::Secam.is_monochrome());
    }
}
