//! Analog signal levels in volts (into 75 Ω).
//!
//! Sources: SMPTE 170M (NTSC), ITU-R BT.1700 (PAL, SECAM), SMPTE/EBU N10 (component); the
//! 525-line Betacam and MII component levels from the Grass Valley 8950DAC and Accom
//! component-format tables.

use super::color::ColorSystem;

/// Voltage levels of a video signal relative to blanking (0 V).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Levels {
    /// Sync tip (negative).
    pub sync_tip_v: f64,
    /// Blanking level: always 0 V.
    pub blanking_v: f64,
    /// Black level (above blanking by the setup, if any).
    pub black_v: f64,
    /// Nominal (100%) white.
    pub white_v: f64,
    /// Volts per IRE unit: 1/140 V for NTSC levels (and PAL-M's), 7 mV (1% of 700 mV) for PAL's.
    pub ire_v: f64,
    /// Peak chroma excursion of a component colour-difference channel (0 for composite levels).
    pub chroma_peak_v: f64,
}

impl Levels {
    /// Composite / S-Video levels of a colour system.
    pub const fn for_system(system: ColorSystem) -> Self {
        match system {
            // The hybrids take the levels of the encoder they come from: PAL-60 PAL's, NTSC-4.43
            // and NTSC-50 NTSC-M's. B/W 525 is RS-170 (NTSC-M's levels), B/W 625 CCIR's.
            ColorSystem::NtscM
            | ColorSystem::NtscJ
            | ColorSystem::PalM
            | ColorSystem::Ntsc443
            | ColorSystem::Ntsc50
            | ColorSystem::Mono525 => {
                let ire = 1.0 / 140.0;
                Levels {
                    sync_tip_v: -40.0 * ire,
                    blanking_v: 0.0,
                    black_v: if system.has_setup() { 7.5 * ire } else { 0.0 },
                    white_v: 100.0 * ire,
                    ire_v: ire,
                    chroma_peak_v: 0.0,
                }
            }
            ColorSystem::Pal
            | ColorSystem::PalN
            | ColorSystem::Secam
            | ColorSystem::Pal60
            | ColorSystem::Mono625 => Levels {
                sync_tip_v: -0.3,
                blanking_v: 0.0,
                black_v: 0.0,
                white_v: 0.7,
                ire_v: 0.007,
                chroma_peak_v: 0.0,
            },
        }
    }

    /// SMPTE/EBU N10 component levels: Y (or G with sync) 700 mV white, 300 mV sync, no setup;
    /// Pb/Pr ±350 mV.
    pub const fn component() -> Self {
        Levels {
            sync_tip_v: -0.3,
            blanking_v: 0.0,
            black_v: 0.0,
            white_v: 0.7,
            ire_v: 0.007,
            chroma_peak_v: 0.35,
        }
    }

    /// Sony Betacam component levels (525 lines): Y as NTSC's (286 mV sync, 714.3 mV white),
    /// with 7.5 IRE setup (53.6 mV) in the US and none in Japan; Pb/Pr at ±466.7 mV (US) or
    /// ±504.5 mV (Japan) for 100% colour bars.
    pub const fn betacam(setup: bool) -> Self {
        let ire = 1.0 / 140.0;
        Levels {
            sync_tip_v: -40.0 * ire,
            blanking_v: 0.0,
            black_v: if setup { 7.5 * ire } else { 0.0 },
            white_v: 100.0 * ire,
            ire_v: ire,
            chroma_peak_v: if setup { 0.4667 } else { 0.5045 },
        }
    }

    /// Panasonic MII component levels (525 lines, US): 300 mV sync, 700 mV white with 7.5%
    /// setup (52.5 mV); Pb/Pr at ±323.75 mV for 100% colour bars.
    pub const fn mii() -> Self {
        Levels {
            sync_tip_v: -0.3,
            blanking_v: 0.0,
            black_v: 0.0525,
            white_v: 0.7,
            ire_v: 0.007,
            chroma_peak_v: 0.323_75,
        }
    }

    /// Converts a normalised colour difference (Pb or Pr, ±0.5 at its peak) to volts.
    pub fn colour_difference_to_volts(&self, value: f64) -> f64 {
        value * 2.0 * self.chroma_peak_v
    }

    /// Converts a colour-difference channel's volts back to the normalised value (±0.5).
    pub fn volts_to_colour_difference(&self, volts: f64) -> f64 {
        volts / (2.0 * self.chroma_peak_v)
    }

    /// Converts a normalised luma/R'G'B' value (0 = black, 1 = white) to volts.
    pub fn video_to_volts(&self, value: f32) -> f32 {
        (self.black_v + f64::from(value) * (self.white_v - self.black_v)) as f32
    }

    /// Converts volts back to a normalised value (0 = black, 1 = white).
    pub fn volts_to_video(&self, volts: f32) -> f32 {
        ((f64::from(volts) - self.black_v) / (self.white_v - self.black_v)) as f32
    }

    /// Converts IRE units to volts.
    pub fn ire_to_volts(&self, ire: f64) -> f64 {
        ire * self.ire_v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ntsc_levels() {
        let l = Levels::for_system(ColorSystem::NtscM);
        assert!((l.black_v - 0.053_571).abs() < 1e-6);
        assert!((l.white_v - 0.714_286).abs() < 1e-6);
        assert!((l.sync_tip_v + 0.285_714).abs() < 1e-6);
        assert!((l.white_v - l.sync_tip_v - 1.0).abs() < 1e-12); // 1 V p-p
        assert_eq!(Levels::for_system(ColorSystem::NtscJ).black_v, 0.0);
    }

    #[test]
    fn pal_and_component_levels() {
        let l = Levels::for_system(ColorSystem::Pal);
        assert_eq!((l.sync_tip_v, l.black_v, l.white_v), (-0.3, 0.0, 0.7));
        assert_eq!(Levels::component().chroma_peak_v, 0.35);
    }

    #[test]
    fn betacam_and_mii_levels() {
        let us = Levels::betacam(true);
        assert!((us.sync_tip_v + 0.2857).abs() < 1e-4);
        assert!((us.black_v - 0.0536).abs() < 1e-4);
        assert!((us.white_v - 0.7143).abs() < 1e-4);
        assert!((us.colour_difference_to_volts(0.5) - 0.4667).abs() < 1e-12);
        let japan = Levels::betacam(false);
        assert_eq!(japan.black_v, 0.0);
        assert!((japan.colour_difference_to_volts(-0.5) + 0.5045).abs() < 1e-12);
        let mii = Levels::mii();
        assert_eq!(
            (mii.sync_tip_v, mii.black_v, mii.white_v),
            (-0.3, 0.0525, 0.7)
        );
        // N10's Pb/Pr span equals its luma span; Betacam's is 4/3 of N10's.
        let n10 = Levels::component();
        assert_eq!(
            n10.colour_difference_to_volts(1.0),
            n10.white_v - n10.black_v
        );
        assert!((us.chroma_peak_v / n10.chroma_peak_v - 4.0 / 3.0).abs() < 1e-3);
        for l in [n10, us, japan, mii] {
            for v in [-0.5, 0.1, 0.5] {
                let back = l.volts_to_colour_difference(l.colour_difference_to_volts(v));
                assert!((back - v).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn video_volts_round_trip() {
        let l = Levels::for_system(ColorSystem::NtscM);
        assert!((l.video_to_volts(0.0) - 0.053_571).abs() < 1e-6);
        assert!((l.video_to_volts(1.0) - 0.714_286).abs() < 1e-6);
        for v in [-0.1_f32, 0.0, 0.5, 1.0, 1.08] {
            assert!((l.volts_to_video(l.video_to_volts(v)) - v).abs() < 1e-6);
        }
        assert!((l.ire_to_volts(100.0) - l.white_v).abs() < 1e-12);
    }
}
