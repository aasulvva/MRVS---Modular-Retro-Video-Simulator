//! The parameter set of a direct-FM format on one line standard: everything the engine needs,
//! so a new format is data only.

use mrvs_dsp::fm::FmMap;

use crate::track::{HeadModel, Speed};

/// What the FM is written on.
#[derive(Debug, Clone, PartialEq)]
pub enum Medium {
    /// Tape read by rotating heads (1-inch, quadruplex).
    Tape {
        head: HeadModel,
        /// The head-to-tape writing speed, m/s.
        writing_speed_m_s: f64,
        speed: Speed,
    },
}

/// How the fields are laid on the medium.
#[derive(Debug, Clone, PartialEq)]
pub enum Recording {
    /// One field per track (1-inch B and C), the heads taking turns field by field: head
    /// `field_index % heads` records and plays each field.
    Field {
        heads: u8,
        /// The head switch, in lines before the end of each field.
        head_switch_lines: f64,
    },
    /// Each field across many short tracks (quadruplex): `heads` heads take turns, each pass
    /// writing and reading `lines_per_segment` lines. Absolute line l is read by head
    /// ⌊l / lines_per_segment⌋ mod `heads`; the switch falls in the H blanking ahead of the
    /// first line of each segment. With a fractional segment the bands drift from field to
    /// field (NTSC quad: 960 passes a second, ≈16.4 lines). Each head has its own gain, response
    /// and timing ([`super::HeadMatch`]): banding.
    Segmented {
        heads: u8,
        lines_per_segment: f64,
        /// The RF dips while the heads change, µs (at the start of the front porch, at most half
        /// of it).
        switch_transient_us: f64,
    },
}

/// A direct-FM format on one line standard: the whole composite signal frequency-modulates the
/// carrier. Levels are in **deviation units**: 0 at the sync tip, 1 at peak white.
#[derive(Debug, Clone, PartialEq)]
pub struct DirectFmFormat {
    pub name: &'static str,
    /// 525 or 625 (also taking 240p or 288p at the same line rate).
    pub lines: u32,
    /// Carrier at the sync tip and at peak white, Hz.
    pub sync_tip_hz: f64,
    pub white_hz: f64,
    /// The record low-pass ahead of the emphasis (the composite bandwidth), Hz (−6 dB). Linear
    /// phase, unlike the colour-under decks' LC luma filters: the chroma is in this band, and
    /// these machines' filters were delay-equalised to keep its timing and hue.
    pub record_lowpass_hz: f64,
    /// A linear pre-emphasis shelf as (τ s, high-frequency gain dB), and its exact inverse on
    /// playback.
    pub emphasis: Option<(f64, f64)>,
    /// The clips after emphasis, (dark, white), in deviation units.
    pub clip: (f64, f64),
    /// A high-pass on the recorded FM, Hz (−6 dB): clears the band below it (LaserDisc's audio
    /// carriers).
    pub fm_highpass_hz: Option<f64>,
    /// Above this the playback equaliser rolls off (raised cosine to 1.5×), Hz.
    pub eq_top_hz: f64,
    /// The FM demodulator keeps the carrier centre ± this, Hz.
    pub demod_half_band_hz: f64,
    /// The playback low-pass after the demodulator, Hz (−6 dB).
    pub playback_lowpass_hz: f64,
    pub medium: Medium,
    pub recording: Recording,
}

impl DirectFmFormat {
    /// The FM map in deviation units.
    pub fn fm_map(&self) -> FmMap {
        FmMap::new((0.0, self.sync_tip_hz), (1.0, self.white_hz))
    }

    /// The carrier's centre, between the sync tip and peak white, Hz.
    pub fn centre_hz(&self) -> f64 {
        (self.sync_tip_hz + self.white_hz) / 2.0
    }
}

/// A 1-inch-C-like parameter set for 525 or 625 lines, **for the engine's tests only**: the
/// carriers (525: sync tip 7.06 MHz, white 10.0 MHz; 625: 7.16 and 8.9 MHz) and the bandwidth
/// (4.2 and 5.5 MHz) are the format's; the head, emphasis, clips and CNR are approximations.
pub fn reference(lines: u32) -> Option<DirectFmFormat> {
    let (sync_tip_hz, white_hz, bandwidth, tape_mm_s) = match lines {
        525 => (7.06e6, 10.0e6, 4.2e6, 244.0),
        625 => (7.16e6, 8.9e6, 5.5e6, 240.0),
        _ => return None,
    };
    let half_band = bandwidth + 1.5e6;
    Some(DirectFmFormat {
        name: "reference direct FM",
        lines,
        sync_tip_hz,
        white_hz,
        record_lowpass_hz: bandwidth + 0.4e6,
        emphasis: Some((0.25e-6, 4.0)),
        clip: (-0.4, 1.6),
        fm_highpass_hz: None,
        eq_top_hz: (sync_tip_hz + white_hz) / 2.0 + half_band,
        demod_half_band_hz: half_band,
        playback_lowpass_hz: bandwidth + 0.4e6,
        medium: Medium::Tape {
            head: HeadModel {
                gap_um: 0.6,
                spacing_um: 0.03,
                azimuth_deg: 0.0,
                eq_max_db: 12.0,
                wear_scale: 1.0,
            },
            writing_speed_m_s: 21.4,
            speed: Speed {
                id: "standard",
                name: "Standard",
                tape_mm_s,
                track_um: 160.0,
                guard_um: 54.0,
                overlap_um: 0.0,
                cnr_db: 54.0,
                real: true,
            },
        },
        recording: Recording::Field {
            heads: 1,
            head_switch_lines: 6.0,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deviation_map() {
        let f = reference(525).unwrap();
        let map = f.fm_map();
        assert_eq!(map.freq(0.0), 7.06e6);
        assert_eq!(map.freq(1.0), 10.0e6);
        assert!((map.level(f.centre_hz()) - 0.5).abs() < 1e-12);
        let pal = reference(625).unwrap();
        assert!((pal.fm_map().freq(0.5) - 8.03e6).abs() < 1.0);
        assert!(reference(405).is_none());
    }
}
