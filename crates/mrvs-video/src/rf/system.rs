//! The radiated-signal standards (ITU-R BT.1701-1 Table 1): channel, sidebands, sound carrier
//! and modulation levels of systems M, N, B, G, I, D/K and L.

use mrvs_core::CoreError;
use mrvs_core::standards::{ColorSystem, LineStandard};

/// A television transmission system (the letter, not the colour system it carries).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RfSystem {
    /// 525 lines, 6 MHz (the Americas, Japan, Korea).
    M,
    /// 625 lines, 6 MHz (Argentina, Paraguay, Uruguay).
    N,
    /// 625 lines, 7 MHz VHF (Western Europe, Australia).
    B,
    /// 625 lines, 8 MHz UHF (Western Europe).
    G,
    /// 625 lines, 8 MHz (UK, Ireland, Hong Kong, South Africa).
    I,
    /// 625 lines, 8 MHz (Eastern Europe, China).
    DK,
    /// 625 lines, 8 MHz, positive modulation and AM sound (France).
    L,
}

/// One system's radiated-signal characteristics. Frequencies are relative to the vision
/// carrier; levels are fractions of the peak envelope (the sync tip, or peak white on L).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RfParams {
    pub channel_hz: f64,
    /// The main (upper) sideband's nominal width.
    pub video_hz: f64,
    /// The vestigial (lower) sideband's nominal width.
    pub vestige_hz: f64,
    /// The (primary) sound carrier.
    pub sound_hz: f64,
    /// The ratio of vision (peak envelope) to sound carrier power, in dB.
    pub sound_ratio_db: f64,
    /// The sound carrier's peak FM deviation; 0 for AM sound (system L).
    pub sound_deviation_hz: f64,
    /// Positive modulation: more carrier for white (system L).
    pub positive: bool,
    pub sync: f64,
    pub blanking: f64,
    pub peak_white: f64,
}

impl RfSystem {
    pub const ALL: [RfSystem; 7] = [
        RfSystem::M,
        RfSystem::N,
        RfSystem::B,
        RfSystem::G,
        RfSystem::I,
        RfSystem::DK,
        RfSystem::L,
    ];

    /// The parameter id (`m`, `n`, `b`, `g`, `i`, `dk`, `l`).
    pub const fn id(self) -> &'static str {
        match self {
            RfSystem::M => "m",
            RfSystem::N => "n",
            RfSystem::B => "b",
            RfSystem::G => "g",
            RfSystem::I => "i",
            RfSystem::DK => "dk",
            RfSystem::L => "l",
        }
    }

    pub fn from_id(id: &str) -> Option<RfSystem> {
        RfSystem::ALL.into_iter().find(|s| s.id() == id)
    }

    /// The characteristics, taking the middle of each range BT.1701 gives. The sound ratios are
    /// the weaker sound of each range (10/1 on M, N, D/K and L; 20/1 on B/G, and on I as the UK
    /// has used since NICAM).
    pub fn params(self) -> RfParams {
        const MHZ: f64 = 1.0e6;
        let negative = |video, vestige, sound, ratio, blanking, white| RfParams {
            channel_hz: 8.0 * MHZ,
            video_hz: video * MHZ,
            vestige_hz: vestige * MHZ,
            sound_hz: sound * MHZ,
            sound_ratio_db: ratio,
            sound_deviation_hz: 50.0e3,
            positive: false,
            sync: 1.0,
            blanking,
            peak_white: white,
        };
        match self {
            RfSystem::M | RfSystem::N => RfParams {
                channel_hz: 6.0 * MHZ,
                sound_deviation_hz: 25.0e3,
                ..negative(4.2, 0.75, 4.5, 10.0, 0.75, 0.125)
            },
            RfSystem::B => RfParams {
                channel_hz: 7.0 * MHZ,
                ..negative(5.0, 0.75, 5.5, 13.0, 0.75, 0.125)
            },
            RfSystem::G => negative(5.0, 0.75, 5.5, 13.0, 0.75, 0.125),
            RfSystem::I => negative(5.5, 1.25, 5.9996, 13.0, 0.76, 0.20),
            RfSystem::DK => negative(6.0, 0.75, 6.5, 10.0, 0.75, 0.125),
            // The residual carrier at the sync tip is 5% (note 8); the sound is AM.
            RfSystem::L => RfParams {
                positive: true,
                sound_deviation_hz: 0.0,
                sync: 0.05,
                blanking: 0.30,
                peak_white: 1.0,
                ..negative(6.0, 1.25, 6.5, 10.0, 0.30, 1.0)
            },
        }
    }

    /// 525 for M, 625 for the others.
    pub const fn lines(self) -> u32 {
        match self {
            RfSystem::M => 525,
            _ => 625,
        }
    }

    /// The system a colour system was usually broadcast on: M on 525 lines, N for PAL-N, D/K
    /// for SECAM, and G for PAL, the 625-line hybrids and B/W 625.
    pub const fn auto(system: ColorSystem) -> RfSystem {
        match system {
            ColorSystem::NtscM
            | ColorSystem::NtscJ
            | ColorSystem::PalM
            | ColorSystem::Pal60
            | ColorSystem::Ntsc443
            | ColorSystem::Mono525 => RfSystem::M,
            ColorSystem::PalN => RfSystem::N,
            ColorSystem::Secam => RfSystem::DK,
            ColorSystem::Pal | ColorSystem::Ntsc50 | ColorSystem::Mono625 => RfSystem::G,
        }
    }

    /// Checks that this system can carry `standard` (SD with the system's line rate).
    pub fn check(self, standard: LineStandard) -> Result<(), CoreError> {
        let lines = match standard {
            LineStandard::Sd525 | LineStandard::P240 { .. } => 525,
            LineStandard::Sd625 | LineStandard::P288 { .. } => 625,
            _ => {
                return Err(CoreError::Incompatible(
                    "RF carries SD only (525/625 lines, 240p, 288p)".into(),
                ));
            }
        };
        if lines != self.lines() {
            return Err(CoreError::Incompatible(format!(
                "system {} is {}-line and the signal has {lines} lines",
                self.id().to_uppercase(),
                self.lines()
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_and_lines() {
        for s in RfSystem::ALL {
            let p = s.params();
            assert_eq!(RfSystem::from_id(s.id()), Some(s));
            // The channel holds the vestige's edge (1.25 MHz below the carrier) and the sound.
            assert!(p.sound_hz + 1.25e6 < p.channel_hz, "{s:?}");
            assert!(p.video_hz < p.sound_hz);
            assert_eq!(p.positive, s == RfSystem::L);
            assert_eq!(p.sound_deviation_hz == 0.0, s == RfSystem::L);
        }
        assert_eq!(RfSystem::auto(ColorSystem::PalM), RfSystem::M);
        assert_eq!(RfSystem::auto(ColorSystem::Secam), RfSystem::DK);
        assert!(RfSystem::M.check(LineStandard::P240_DEFAULT).is_ok());
        assert!(RfSystem::G.check(LineStandard::Sd525).is_err());
        assert!(RfSystem::M.check(LineStandard::Sd625).is_err());
    }
}
