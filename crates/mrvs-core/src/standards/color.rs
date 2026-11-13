//! Colour systems: subcarriers, burst and the exact subcarrier phase.
//!
//! Sources: ITU-R BT.470 / BT.1700, SMPTE 170M.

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
            ColorSystem::NtscM | ColorSystem::NtscJ | ColorSystem::PalM => LineStandard::Sd525,
            ColorSystem::Pal | ColorSystem::PalN | ColorSystem::Secam => LineStandard::Sd625,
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
        matches!(self, ColorSystem::NtscM | ColorSystem::PalM)
    }

    pub const fn subcarrier(self) -> Subcarrier {
        let cycles_per_line = match self {
            // 455/2 = 227.5
            ColorSystem::NtscM | ColorSystem::NtscJ => (455, 2),
            // 283.75 + 1/625 (the 25 Hz offset) = 709379/2500
            ColorSystem::Pal => (709_379, 2500),
            // 227.25 = 909/4
            ColorSystem::PalM => (909, 4),
            // 229.25 + 1/625 = 573129/2500
            ColorSystem::PalN => (573_129, 2500),
            // 272 fH = 4.250 MHz, 282 fH = 4.40625 MHz
            ColorSystem::Secam => {
                return Subcarrier::SecamFm {
                    db_hz: 4_250_000,
                    dr_hz: 4_406_250,
                };
            }
        };
        Subcarrier::Qam { cycles_per_line }
    }

    /// Subcarrier frequency in Hz (for SECAM, the D'B rest frequency).
    pub const fn fsc(self) -> Rational {
        match self.subcarrier() {
            Subcarrier::Qam {
                cycles_per_line: (n, d),
            } => Rational::new(n as i64, d as i64).mul(self.line_standard().line_frequency()),
            Subcarrier::SecamFm { db_hz, .. } => Rational::integer(db_hz as i64),
        }
    }

    /// Subcarrier cycles per line as a float (`None` for SECAM).
    pub fn cycles_per_line(self) -> Option<f64> {
        match self.subcarrier() {
            Subcarrier::Qam {
                cycles_per_line: (n, d),
            } => Some(n as f64 / d as f64),
            Subcarrier::SecamFm { .. } => None,
        }
    }

    /// Subcarrier phase, in cycles in [0, 1), at the start (0H) of a line counted from the
    /// start of the stream. Computed in integers, so it is exact for any stream length.
    /// `None` for SECAM.
    pub fn subcarrier_phase(self, absolute_line: u64) -> Option<f64> {
        self.subcarrier_phase_at(absolute_line, 0, 1)
    }

    /// Subcarrier phase, in cycles in [0, 1), at `sample` within a line of a line-locked signal
    /// with `samples_per_line` samples. Exact. `None` for SECAM.
    pub fn subcarrier_phase_at(
        self,
        absolute_line: u64,
        sample: u32,
        samples_per_line: u32,
    ) -> Option<f64> {
        let Subcarrier::Qam {
            cycles_per_line: (n, d),
        } = self.subcarrier()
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

    /// Colour burst for this system (`None` for SECAM, which has no QAM burst).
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
            // PAL-M / PAL-N: 9 cycles at 3.58 MHz; start time approximate (taken from the
            // line standard's NTSC / PAL value).
            ColorSystem::PalM => Some(BurstSpec {
                start_us: 5.3,
                cycles: 9.0,
                amplitude_pp_v: 40.0 / 140.0,
                phase: BurstPhase::Swinging {
                    base: 180.0,
                    swing: 45.0,
                },
            }),
            ColorSystem::PalN => Some(BurstSpec {
                start_us: 5.6,
                cycles: 9.0,
                amplitude_pp_v: 0.3,
                phase: BurstPhase::Swinging {
                    base: 180.0,
                    swing: 45.0,
                },
            }),
            ColorSystem::Secam => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subcarrier_frequencies() {
        let f = |s: ColorSystem| s.fsc().to_f64();
        assert!((f(ColorSystem::NtscM) - 3_579_545.454_5).abs() < 1e-3);
        assert_eq!(ColorSystem::Pal.fsc(), Rational::new(17_734_475, 4)); // 4 433 618.75 exactly
        assert_eq!(ColorSystem::PalN.fsc(), Rational::new(14_328_225, 4)); // 3 582 056.25 exactly
        // PAL-M: 227.25 × fH(525) = 3 575 611.89 Hz. (The often-quoted 3 575 611.49 Hz comes
        // from a slightly different Brazilian line-frequency definition.)
        assert!((f(ColorSystem::PalM) - 3_575_611.888).abs() < 1e-2);
        assert_eq!(
            ColorSystem::Secam.subcarrier(),
            Subcarrier::SecamFm {
                db_hz: 4_250_000,
                dr_hz: 4_406_250
            }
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
}
