//! The linear audio tracks' parameter sets.
//!
//! A set holds what the track is (its speed, width and count, the head, the equalisation, the
//! levels, the noise reduction) and the deck's fixed faults (control-track buzz, the reference
//! flutter); losses are wavelengths, so a slower speed of the same format loses its top end
//! without a separate number.
//!
//! **Sources and assumptions.** The track layouts are the formats' (VHS: a 1.0 mm mono track, or
//! two 0.35 mm tracks with a 0.3 mm guard; Betamax: 1.05 mm; U-matic: two tracks, taken as
//! 0.8 mm). Bands and signal-to-noise ratios are typical spec-sheet figures of the period's
//! decks: VHS SP mono 50 Hz–10 kHz and 43 dB or more, LP about 7 kHz, EP about 6 kHz;
//! Betamax about 10 kHz at Beta I; U-matic 50 Hz–15 kHz and about 46 dB. These are recalled,
//! not checked against the standards (IEC's VHS, Beta and U-matic documents weren't to hand);
//! nor were the standards' equalisation tables: VHS and Betamax take cassette Type I's time
//! constants (3180 and 120 µs, at a similar speed), U-matic NAB's at 3¾ in/s (3180 and 90 µs).
//! Head gaps and spacings are fitted to the bands, not measured; the record and playback
//! electronics' band (a second-order high-pass and low-pass) sets the low end and the top of
//! the fastest speed, the wavelength losses the top of the slower ones.

use mrvs_dsp::eq::TimeConstants;

use crate::colour_under::Speed;

/// The noise reduction on a track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoiseReduction {
    None,
    DolbyB,
    DolbyC,
}

/// Mono (one wide track) or stereo (two narrow ones in the same space).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Mono,
    Stereo,
}

/// The audio head: its gap and its spacing from the tape, µm.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioHead {
    pub gap_um: f64,
    pub spacing_um: f64,
}

/// A track's noise at a reference: the unweighted signal-to-noise ratio (a sine at the
/// maximum output level over the hiss's r.m.s., 22 Hz–22 kHz, without noise reduction), dB,
/// on a track `track_mm` wide at `tape_mm_s`. Other widths and speeds scale it by
/// `10·log10(width · speed)`: the signal grows with both, the noise as the square root (the
/// particles passing the head).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnrRef {
    pub db: f64,
    pub track_mm: f64,
    pub tape_mm_s: f64,
}

/// A linear audio track's parameter set (see the module docs).
#[derive(Debug, Clone, PartialEq)]
pub struct LinearTrack {
    pub name: &'static str,
    /// Linear tape speed, mm/s.
    pub tape_mm_s: f64,
    /// How many tracks (channels) and each one's width, mm.
    pub tracks: usize,
    pub track_mm: f64,
    /// Centre-to-centre distance of neighbouring tracks, mm (0 with one).
    pub pitch_mm: f64,
    pub head: AudioHead,
    pub time_constants: TimeConstants,
    /// The electronics' band: the second-order high-pass's and low-pass's corners, Hz.
    pub band_hz: (f64, f64),
    /// The maximum output level (3% third harmonic), dB re line-up (0 dBu).
    pub mol_db: f64,
    pub snr: SnrRef,
    pub nr: NoiseReduction,
    /// How much of each track the head of its neighbour reads, dB.
    pub crosstalk_db: f64,
    /// The control track's buzz (its pulses picked up in the head stack), r.m.s. dB re line-up.
    pub buzz_db: f64,
    /// The control track's pulse rate: the frame rate, Hz.
    pub frame_hz: f64,
    /// A typical deck's weighted peak flutter (a fraction: 0.003 is 0.3%).
    pub flutter: f64,
}

impl LinearTrack {
    /// The unweighted signal-to-noise ratio of this track at its width and speed, dB.
    pub fn snr_db(&self) -> f64 {
        let r = &self.snr;
        r.db + 10.0 * libm::log10((self.track_mm * self.tape_mm_s) / (r.track_mm * r.tape_mm_s))
    }

    /// The frame rate on `lines`.
    fn frame_hz(lines: u32) -> f64 {
        if lines == 525 {
            30_000.0 / 1001.0
        } else {
            25.0
        }
    }

    /// The track of VHS (and S-VHS, which kept it) at `speed`: mono on 1.0 mm, or stereo on two
    /// 0.35 mm tracks with Dolby B.
    pub fn vhs(lines: u32, speed: &Speed, layout: Layout) -> LinearTrack {
        let (tracks, track_mm, pitch_mm, nr, name) = match layout {
            Layout::Mono => (1, 1.0, 0.0, NoiseReduction::None, "VHS linear mono"),
            Layout::Stereo => (2, 0.35, 0.65, NoiseReduction::DolbyB, "VHS linear stereo"),
        };
        LinearTrack {
            name,
            tape_mm_s: speed.tape_mm_s,
            tracks,
            track_mm,
            pitch_mm,
            head: AudioHead {
                gap_um: 0.7,
                spacing_um: 0.05,
            },
            time_constants: TimeConstants::IEC_TYPE_I,
            band_hz: (60.0, 12_500.0),
            mol_db: 6.0,
            // 43 dB on the mono track at NTSC SP.
            snr: SnrRef {
                db: 43.0,
                track_mm: 1.0,
                tape_mm_s: 33.35,
            },
            nr,
            crosstalk_db: -40.0,
            buzz_db: -58.0,
            frame_hz: Self::frame_hz(lines),
            flutter: 0.003,
        }
    }

    /// The track of Betamax (and SuperBeta and ED Beta, which kept it) at `speed`: mono on
    /// 1.05 mm, or stereo on two 0.35 mm tracks with Dolby B.
    pub fn betamax(lines: u32, speed: &Speed, layout: Layout) -> LinearTrack {
        let (tracks, track_mm, pitch_mm, nr, name) = match layout {
            Layout::Mono => (1, 1.05, 0.0, NoiseReduction::None, "Betamax linear mono"),
            Layout::Stereo => (
                2,
                0.35,
                0.65,
                NoiseReduction::DolbyB,
                "Betamax linear stereo",
            ),
        };
        LinearTrack {
            name,
            tape_mm_s: speed.tape_mm_s,
            tracks,
            track_mm,
            pitch_mm,
            head: AudioHead {
                gap_um: 0.6,
                spacing_um: 0.05,
            },
            time_constants: TimeConstants::IEC_TYPE_I,
            band_hz: (50.0, 12_000.0),
            mol_db: 6.0,
            // 43 dB on the mono track at Beta I.
            snr: SnrRef {
                db: 43.0,
                track_mm: 1.05,
                tape_mm_s: 40.0,
            },
            nr,
            crosstalk_db: -40.0,
            buzz_db: -60.0,
            frame_hz: Self::frame_hz(lines),
            flutter: 0.002,
        }
    }

    /// U-matic's two tracks, 0.8 mm each, at `speed` (95.3 mm/s).
    pub fn umatic(lines: u32, speed: &Speed) -> LinearTrack {
        LinearTrack {
            name: "U-matic linear",
            tape_mm_s: speed.tape_mm_s,
            tracks: 2,
            track_mm: 0.8,
            pitch_mm: 1.6,
            head: AudioHead {
                gap_um: 1.0,
                spacing_um: 0.1,
            },
            time_constants: TimeConstants::new(Some(3180e-6), 90e-6),
            band_hz: (50.0, 17_000.0),
            mol_db: 8.0,
            snr: SnrRef {
                db: 46.0,
                track_mm: 0.8,
                tape_mm_s: 95.3,
            },
            nr: NoiseReduction::None,
            crosstalk_db: -55.0,
            buzz_db: -62.0,
            frame_hz: Self::frame_hz(lines),
            flutter: 0.0015,
        }
    }
}
