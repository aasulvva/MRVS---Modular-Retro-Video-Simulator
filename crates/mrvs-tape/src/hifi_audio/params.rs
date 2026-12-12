//! The Hi-Fi / AFM tracks' parameter sets.
//!
//! **Sources and assumptions.** The carriers and deviations are the standards' as vhs-decode's
//! hifi-decode quotes them: VHS Hi-Fi (IEC 60774-2 §5.4) puts the left channel at 1.3 MHz and
//! the right at 1.7 MHz on 525 lines, 1.4 and 1.8 MHz on 625, each ±150 kHz; Video8 / Hi8 AFM
//! (IEC 60843-1 §6.2.3) puts mono, or stereo's L+R, at 1.5 MHz ±100 kHz, and stereo's L−R at
//! 1.7 MHz ±50 kHz. Beta Hi-Fi's four carriers (1.38 and 1.53 MHz for the left channel on
//! tracks A and B, 1.68 and 1.83 MHz for the right) are [`crate::formats::betamax::AFM_HZ`];
//! its deviation is taken as VHS's (approximate). The carrier-to-noise ratios, the azimuth
//! rejections (worked out from the head angles: ±30° VHS Hi-Fi heads, ±7° Beta, ±10° 8 mm, at
//! the carriers' wavelengths), the heads' overlap onto the neighbouring track and the
//! heads' level mismatch are approximations, set so that the dynamic ranges come out near the
//! decks' published figures (VHS Hi-Fi over 90 dB, Beta Hi-Fi and 8 mm AFM over 80 dB).

use crate::formats::betamax::AFM_HZ as BETA_AFM_HZ;

/// How the channels sit on the carriers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Matrix {
    /// The left channel on the first carrier, the right on the second.
    LeftRight,
    /// (L+R)/2 on the first carrier, (L−R)/2 on the second (8 mm stereo).
    SumDifference,
    /// One channel on one carrier.
    Mono,
}

/// The compander a format uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HiFiNr {
    /// VHS and Beta Hi-Fi ([`mrvs_dsp::compander::Compander::hifi`]).
    Hifi,
    /// Video8 / Hi8 AFM ([`mrvs_dsp::compander::Compander::afm_8mm`]).
    EightMm,
}

/// One FM carrier: its frequency on the tracks of head 0 and head 1 (the same on most
/// formats; Beta alternates), Hz, and its peak deviation, Hz.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HiFiCarrier {
    pub hz: [f64; 2],
    pub deviation_hz: f64,
}

/// A Hi-Fi / AFM track's parameter set (see the module docs).
#[derive(Debug, Clone, PartialEq)]
pub struct HiFiTrack {
    pub name: &'static str,
    pub carriers: Vec<HiFiCarrier>,
    pub matrix: Matrix,
    pub nr: HiFiNr,
    /// The audio band's top, Hz.
    pub band_hz: f64,
    /// Each carrier's carrier-to-noise ratio at nominal level and tracking, in
    /// [`CN_BAND_HZ`](super::CN_BAND_HZ), dB.
    pub cn_db: f64,
    /// Whether the audio has its own heads (VHS: recorded deep, under the picture) or shares the
    /// video heads (Beta, 8 mm: mixed into the RF).
    pub separate_heads: bool,
    /// The share of the neighbouring track a head reads when on track (heads wider than the
    /// track pitch).
    pub overlap: f64,
    /// The neighbouring track's carrier through the azimuth difference, dB.
    pub azimuth_db: f64,
    /// Head 1's carrier level against head 0's, dB.
    pub head_mismatch_db: f64,
    /// The field rate (the heads take turns each field), Hz.
    pub field_hz: f64,
}

/// The field rate on `lines`.
fn field_hz(lines: u32) -> f64 {
    if lines == 525 {
        60_000.0 / 1001.0
    } else {
        50.0
    }
}

impl HiFiTrack {
    /// How many audio channels the track carries.
    pub fn channels(&self) -> usize {
        match self.matrix {
            Matrix::Mono => 1,
            Matrix::LeftRight | Matrix::SumDifference => 2,
        }
    }

    /// VHS Hi-Fi (and S-VHS's): stereo on two carriers recorded deep by their own heads.
    pub fn vhs(lines: u32) -> HiFiTrack {
        let (l, r) = if lines == 525 {
            (1.3e6, 1.7e6)
        } else {
            (1.4e6, 1.8e6)
        };
        let carrier = |hz| HiFiCarrier {
            hz: [hz, hz],
            deviation_hz: 150e3,
        };
        HiFiTrack {
            name: "VHS Hi-Fi",
            carriers: vec![carrier(l), carrier(r)],
            matrix: Matrix::LeftRight,
            nr: HiFiNr::Hifi,
            band_hz: 20_000.0,
            cn_db: 32.0,
            separate_heads: true,
            overlap: 0.1,
            azimuth_db: -35.0,
            head_mismatch_db: 1.0,
            field_hz: field_hz(lines),
        }
    }

    /// Beta Hi-Fi: stereo on four carriers, each channel's alternating between the tracks, in
    /// the video heads' RF.
    pub fn beta(lines: u32) -> HiFiTrack {
        let carrier = |hz: [f64; 2]| HiFiCarrier {
            hz,
            deviation_hz: 150e3,
        };
        HiFiTrack {
            name: "Beta Hi-Fi",
            carriers: vec![carrier(BETA_AFM_HZ[0]), carrier(BETA_AFM_HZ[1])],
            matrix: Matrix::LeftRight,
            nr: HiFiNr::Hifi,
            band_hz: 20_000.0,
            cn_db: 30.0,
            separate_heads: false,
            overlap: 0.2,
            azimuth_db: -13.0,
            head_mismatch_db: 1.0,
            field_hz: field_hz(lines),
        }
    }

    /// Video8 / Hi8 AFM: mono (or L+R) at 1.5 MHz, and with `stereo` L−R at 1.7 MHz, in the
    /// video heads' RF, the same carriers on both tracks.
    pub fn eight_mm(lines: u32, stereo: bool) -> HiFiTrack {
        let main = HiFiCarrier {
            hz: [1.5e6, 1.5e6],
            deviation_hz: 100e3,
        };
        let sub = HiFiCarrier {
            hz: [1.7e6, 1.7e6],
            deviation_hz: 50e3,
        };
        let (name, carriers, matrix) = if stereo {
            ("8 mm AFM stereo", vec![main, sub], Matrix::SumDifference)
        } else {
            ("8 mm AFM mono", vec![main], Matrix::Mono)
        };
        HiFiTrack {
            name,
            carriers,
            matrix,
            nr: HiFiNr::EightMm,
            band_hz: 15_000.0,
            cn_db: 36.0,
            separate_heads: false,
            overlap: 0.25,
            azimuth_db: -21.0,
            head_mismatch_db: 1.0,
            field_hz: field_hz(lines),
        }
    }
}
