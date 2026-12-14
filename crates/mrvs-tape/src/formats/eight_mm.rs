//! Video8 and Hi8 (IEC 60843), on 525 and 625 lines. The luma carriers, the colour-under
//! frequencies, the phase schemes and the emphasis time constants are vhs-decode's
//! (`format_defs/video8.py`): Video8's luma runs 4.2 MHz at the sync tip to 5.4 MHz at peak
//! white, Hi8's 5.7 to 7.7 MHz, on both line counts; the chroma sits under at 47.25 fH on 525
//! lines, recorded with the "PI" scheme (one head's tracks inverted on every other line, a 1H
//! comb), and at 46.875 fH on 625, with PAL VHS's 90° lag and 2H comb. The drum is 40 mm across
//! and the heads' azimuth ±10°; the tape speeds and track widths are the format's (NTSC SP
//! 14.345 mm/s on 20.5 µm, PAL SP 20.051 mm/s on 34.4 µm, LP half of each).
//!
//! Every track carries one of the four ATF tracking pilots (101, 117, 163 and 147 kHz in
//! turn) and the AFM audio carrier (1.5 MHz, unmodulated here), recorded into the RF with the
//! picture at about −25 and −18 dB against the luma carrier (approximate levels): the AFM leaks
//! into the picture through the FM and colour-under filters, more on a misaligned deck; the
//! playback chroma band-pass ([`PILOT_CUT_HZ`]) takes the pilots out of the colour.
//!
//! The emphasis curves, the sub-emphasis, the filters, the heads, the noise (and ME tape's
//! +1.5 dB), Video8's clips, Hi8's dark clip and the head-switch line are approximate values,
//! set so the measured response (−6 dB near 3.1 MHz on Video8 and near 5 MHz on Hi8) and SNR
//! land on the published figures (see `tests/eight_mm.rs`). SECAM, PAL-M and PAL-N are
//! hypothetical: 8 mm decks recorded NTSC and PAL.

use mrvs_core::standards::ColorSystem;

use crate::colour_under::{
    ChromaUnder, ColourUnderFormat, Emphasis, HeadModel, LumaFm, PhaseScheme, RecordedTone,
    SecamUnder, Speed, ToneKind,
};
use crate::hifi_audio::HiFiTrack;

/// The tape an 8 mm deck records on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EightMmTape {
    /// Metal particle tape, the common grade.
    Mp,
    /// Metal evaporated tape: a little quieter, and its thin coating sheds more as it ages.
    Me,
}

/// The drum's diameter, m.
const DRUM_M: f64 = 0.040;

/// ME tape's carrier-to-noise against MP's, dB.
const ME_CNR_GAIN_DB: f64 = 1.5;

/// The colour-under on 625 lines: 46.875 fH.
const UNDER_625: (u64, u64) = (375, 8);

/// A MESECAM-style path (hypothetical: no 8 mm deck recorded SECAM): PAL's subcarrier plus
/// 46.875 fH, 5 166 040.625 Hz, mixes SECAM's 3.9–4.756 MHz down to about 0.41–1.27 MHz,
/// inverted.
const SECAM: SecamUnder = SecamUnder {
    // 709379/2500 + 375/8.
    lo_cycles_per_line: (1_653_133, 5000),
    band_hz: (3.8e6, 4.85e6),
    under_hz: (0.32e6, 1.37e6),
    level: 0.1,
};

/// The AFM audio carrier (mono, or stereo's L+R), Hz (stereo's L−R carrier at 1.7 MHz is added
/// by the deck when it records stereo, see [`afm_difference`]).
pub const AFM_HZ: f64 = 1.5e6;

/// The AFM carrier's level against the luma FM's: about −18 dB (approximate).
pub const AFM_LEVEL: f64 = 0.126;

/// The AFM stereo L−R carrier's level against the luma FM's: 2 dB under the main carrier's
/// [`AFM_LEVEL`] (approximate: an 8 mm VTR patent, CA 2032290, gives its recording current as
/// −2 ± 4 dB against the 1.5 MHz carrier's).
pub const AFM_DIFFERENCE_LEVEL: f64 = AFM_LEVEL * 0.794;

/// The AFM stereo L−R carrier (1.7 MHz) on a stereo recording on `lines`: [`HiFiTrack::eight_mm`]'s
/// second carrier, at [`AFM_DIFFERENCE_LEVEL`], modulated by L−R.
pub fn afm_difference(lines: u32) -> RecordedTone {
    RecordedTone {
        kind: ToneKind::Afm,
        freqs_hz: vec![HiFiTrack::eight_mm(lines, true).carriers[1].hz[0]],
        level: AFM_DIFFERENCE_LEVEL,
        carrier: Some(1),
    }
}

/// The ATF pilots f1–f4, Hz, one per track in turn, on both line counts: neighbouring tracks
/// differ by about 16 and 46 kHz, the beats the tracking servo compares.
pub const ATF_HZ: [f64; 4] = [101.02e3, 117.19e3, 162.76e3, 146.48e3];

/// The ATF pilots' level against the luma FM's: about −25 dB (approximate).
pub const ATF_LEVEL: f64 = 0.056;

/// The playback chroma band-pass's lower edge, Hz (−6 dB): it takes the ATF pilots out of the
/// colour-under before the chroma is converted up (the Sanyo VM-RZ1P's "Playback Chroma BPF"
/// removes "the Y-FM, AFM and ATF signals"; its values aren't known, this one is approximate:
/// a modest skirt, as an LC filter would give). The 1H/2H comb doesn't cancel the pilots:
/// they aren't at half-line offsets from the colour-under.
pub const PILOT_CUT_HZ: f64 = 0.2e6;

/// The level-dependent emphasis: τ and the shelf's height (vhs-decode's 11.58 dB), full boost
/// for small detail and half of it for large edges, as on VHS.
fn emphasis(tau_s: f64) -> Emphasis {
    Emphasis {
        tau_s,
        hf_gain_db: 11.6,
        curve: vec![(0.3, 1.0), (1.2, 0.5)],
        release_s: 0.5e-6,
    }
}

/// Video8's luma FM channel. The high-pass sits above the AFM audio (1.5 and 1.7 MHz) and the
/// colour-under (they still leak through a little), and takes most of the lower sideband of fine detail.
fn video8_luma() -> LumaFm {
    LumaFm {
        sync_tip_hz: 4.2e6,
        white_hz: 5.4e6,
        record_lowpass_hz: 3.5e6,
        playback_lowpass_hz: 3.5e6,
        emphasis: emphasis(1.3e-6),
        white_clip: 1.6,
        dark_clip: -0.4,
        fm_highpass_hz: 1.9e6,
        detail: None,
        sub_emphasis: Some((0.1e-6, 3.0)),
        eq_top_hz: 8.5e6,
        demod_half_band_hz: 3.0e6,
    }
}

/// Hi8's luma FM channel: Video8's raised by 1.5 MHz with a wider deviation, a shorter
/// emphasis time constant (0.47 µs) and vhs-decode's clips (white 220%, dark 90%).
fn hi8_luma() -> LumaFm {
    LumaFm {
        sync_tip_hz: 5.7e6,
        white_hz: 7.7e6,
        record_lowpass_hz: 5.4e6,
        playback_lowpass_hz: 5.4e6,
        emphasis: emphasis(0.47e-6),
        white_clip: 2.2,
        dark_clip: -0.9,
        fm_highpass_hz: 1.85e6,
        detail: None,
        sub_emphasis: Some((0.1e-6, 3.0)),
        eq_top_hz: 11.5e6,
        demod_half_band_hz: 4.5e6,
    }
}

/// The heads: 8 mm's shorter wavelengths (about 0.5–0.7 µm at the white carrier) need a
/// narrower gap and closer spacing than VHS's, Hi8's more so; wear scales with the wavelength
/// against VHS's (Video8) or S-VHS's (Hi8).
const fn head(gap_um: f64, spacing_um: f64, wear_scale: f64) -> HeadModel {
    HeadModel {
        gap_um,
        spacing_um,
        azimuth_deg: 10.0,
        eq_max_db: 12.0,
        wear_scale,
    }
}

/// The SP carrier-to-noise (1 MHz band), dB, per format and line count, on MP tape; LP's
/// half-width tracks lose 3 dB.
fn cnr_sp_db(hi8: bool, lines: u32) -> f64 {
    match (hi8, lines) {
        (false, 525) => 48.0,
        (false, _) => 49.0,
        (true, 525) => 48.0,
        (true, _) => 51.5,
    }
}

fn eight_mm(
    name: &'static str,
    hi8: bool,
    lines: u32,
    system: Option<ColorSystem>,
    tape: EightMmTape,
) -> Option<ColourUnderFormat> {
    let chroma = |cycles_per_line, scheme, comb_lines| ChromaUnder {
        cycles_per_line,
        scheme,
        bandwidth_hz: 0.6e6,
        burst_level: 0.1,
        comb_lines,
        secam: (lines == 625).then_some(SECAM),
        rf_highpass_hz: Some(PILOT_CUT_HZ),
    };
    // NTSC's tracks and speeds, and PAL's; the head switch as VHS's, 6.5 H before the vertical
    // sync.
    let (chroma, rev_per_s, (sp_mm_s, sp_um), head_switch_lines) = match (lines, system) {
        // Hypothetical: PAL's colour-under and scheme at 525's line rate.
        (525, Some(ColorSystem::PalM)) => (
            chroma(UNDER_625, PhaseScheme::Lag90 { head: 1 }, 2),
            30.0 / 1.001,
            (14.345, 20.5),
            3.5,
        ),
        (525, _) => (
            chroma((189, 4), PhaseScheme::Invert { head: 1 }, 1),
            30.0 / 1.001,
            (14.345, 20.5),
            3.5,
        ),
        (625, _) => (
            chroma(UNDER_625, PhaseScheme::Lag90 { head: 1 }, 2),
            25.0,
            (20.051, 34.4),
            6.5,
        ),
        _ => return None,
    };
    let cnr_db = cnr_sp_db(hi8, lines)
        + match tape {
            EightMmTape::Mp => 0.0,
            EightMmTape::Me => ME_CNR_GAIN_DB,
        };
    let speed = |(id, name), divide: f64, overlap_um| Speed {
        id,
        name,
        tape_mm_s: sp_mm_s / divide,
        track_um: sp_um / divide,
        overlap_um,
        guard_um: 0.0,
        cnr_db: cnr_db - 10.0 * libm::log10(divide),
        real: true,
    };
    Some(ColourUnderFormat {
        name,
        lines,
        luma: if hi8 { hi8_luma() } else { video8_luma() },
        chroma,
        head: if hi8 {
            head(0.15, 0.025, 0.6)
        } else {
            head(0.2, 0.035, 0.55)
        },
        writing_speed_m_s: core::f64::consts::PI * DRUM_M * rev_per_s,
        head_switch_lines,
        speeds: vec![speed(("sp", "SP"), 1.0, 2.0), speed(("lp", "LP"), 2.0, 3.0)],
        svideo_out: hi8,
        tones: vec![
            RecordedTone {
                kind: ToneKind::Afm,
                freqs_hz: vec![AFM_HZ],
                level: AFM_LEVEL,
                carrier: Some(0),
            },
            RecordedTone {
                kind: ToneKind::Atf,
                freqs_hz: ATF_HZ.to_vec(),
                level: ATF_LEVEL,
                carrier: None,
            },
        ],
    })
}

/// The Video8 parameter set for a recording on `lines` (525 or 625) of `system` (`None`: B/W)
/// on `tape`; `None` for other line counts.
pub fn video8(
    lines: u32,
    system: Option<ColorSystem>,
    tape: EightMmTape,
) -> Option<ColourUnderFormat> {
    eight_mm("Video8", false, lines, system, tape)
}

/// The Hi8 parameter set for a recording on `lines` (525 or 625) of `system` (`None`: B/W) on
/// `tape`; `None` for other line counts. The chroma, drum and speeds are Video8's.
pub fn hi8(
    lines: u32,
    system: Option<ColorSystem>,
    tape: EightMmTape,
) -> Option<ColourUnderFormat> {
    eight_mm("Hi8", true, lines, system, tape)
}
