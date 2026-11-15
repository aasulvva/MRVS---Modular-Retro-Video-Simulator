//! Analog signal levels in volts (into 75 Ω).
//!
//! Sources: SMPTE 170M (NTSC), ITU-R BT.1700 (PAL, SECAM), SMPTE/EBU N10 (component).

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
            // and NTSC-50 NTSC-M's.
            ColorSystem::NtscM
            | ColorSystem::NtscJ
            | ColorSystem::PalM
            | ColorSystem::Ntsc443
            | ColorSystem::Ntsc50 => {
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
            ColorSystem::Pal | ColorSystem::PalN | ColorSystem::Secam | ColorSystem::Pal60 => {
                Levels {
                    sync_tip_v: -0.3,
                    blanking_v: 0.0,
                    black_v: 0.0,
                    white_v: 0.7,
                    ire_v: 0.007,
                    chroma_peak_v: 0.0,
                }
            }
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
