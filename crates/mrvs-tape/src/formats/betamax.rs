//! Betamax, on 525 and 625 lines: Beta I, II and III, SuperBeta, and the Beta Hi-Fi deck's AFM
//! carriers. The luma carriers, the colour-under frequencies and the phase schemes are
//! vhs-decode's (`format_defs/betamax.py`): the luma runs 3.6 MHz at the sync tip to 4.8 MHz at
//! peak white on NTSC, 3.8 to 5.2 MHz on PAL and on an NTSC Beta Hi-Fi deck (which moved the
//! carrier up to make room for the sound), and 4.75 to 6.15 MHz on SuperBeta. NTSC's chroma sits
//! under at 43.75 fH with the "PI" scheme (track A inverted on every other line, a 1H comb).
//!
//! PAL Betamax is not "PI": its two tracks record the colour under at different frequencies,
//! track A at 43.875 fH (685 546.88 Hz) and track B at 44.125 fH (689 453.12 Hz) (vhs-decode,
//! citing *Television*, June 1980): track A falls 90° a line behind track B, which is PAL VHS's
//! 90° lag at 44.125 fH, with its 2H comb.
//!
//! The drum is 74.487 mm across and the heads' azimuth ±7°, with no guard band; the tape speeds
//! and track widths are the format's (NTSC Beta I, II, III 40, 20 and 13.33 mm/s on 58.4, 29.2
//! and 19.5 µm; PAL's one speed, "Beta", 18.73 mm/s on 32.8 µm).
//!
//! A Beta Hi-Fi deck records the sound as four FM carriers under the luma, two per track: track
//! A's left and right at 1.38 and 1.68 MHz, track B's at 1.53 and 1.83 MHz (unmodulated here),
//! at −40 dB against the luma carrier: an effective level (approximate), standing in for the
//! real deck's band filters, which are sharper than the engine's FM high-pass. PAL Beta Hi-Fi's
//! carriers aren't documented here: PAL takes NTSC's (approximate).
//!
//! The emphasis, the sub-emphasis, the filters, the heads, the clips, the noise and the
//! head-switch line are approximate values, set so the measured response (−6 dB near 3.1 MHz,
//! about 250 lines, and near 3.55 MHz on SuperBeta) and SNR (a little above VHS SP at Beta II)
//! land on the published figures (see `tests/betamax.rs`); the Hi-Fi deck's high-pass, clearing
//! the AFM, costs some detail (−6 dB near 2.8 MHz). PAL Beta I and III and PAL SuperBeta are
//! hypothetical. PAL-M and SECAM are real systems, but their colour-under values are
//! approximate: PAL-M takes PAL's, SECAM is recorded as MESECAM is on VHS.
//!
//! ED Beta ([`ed_beta`], Sony, 1988) keeps Betamax's drum, chroma and Hi-Fi carriers and raises
//! the luma to 6.8 MHz at the sync tip and 9.3 MHz at peak white on metal tape, for about 500
//! lines; its decks had S-Video. Few ED Beta recordings have been measured, so everything past
//! the carriers is uncertain: the clips, filters, heads and noise are set so the response (−6 dB
//! near 5.8 MHz, about 460 lines) and the SNR (about 1 dB above S-VHS's) land near the format's
//! published figures (see `tests/ed_beta.rs`). ED Beta decks were sold on NTSC; ED Beta on 625
//! lines is hypothetical.

use mrvs_core::standards::ColorSystem;

use crate::colour_under::{
    ChromaUnder, ColourUnderFormat, Emphasis, HeadModel, LumaFm, PhaseScheme, RecordedTone,
    SecamUnder, Speed, ToneKind,
};

/// How the deck records: SuperBeta's raised carriers, and a Beta Hi-Fi deck's AFM sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BetaRecording {
    pub superbeta: bool,
    pub hifi: bool,
}

/// The drum's diameter, m.
const DRUM_M: f64 = 0.074487;

/// The colour-under on 625 lines: 44.125 fH, track B's (track A's lags it 90° a line).
const UNDER_625: (u64, u64) = (353, 8);

/// A MESECAM-style path (approximate): PAL's subcarrier plus 44.125 fH, 5 123 071.875 Hz,
/// mixes SECAM's 3.9–4.756 MHz down to about 0.37–1.22 MHz, inverted.
const SECAM: SecamUnder = SecamUnder {
    // 709379/2500 + 353/8.
    lo_cycles_per_line: (1_639_383, 5000),
    band_hz: (3.8e6, 4.85e6),
    under_hz: (0.27e6, 1.32e6),
    level: 0.1,
};

/// The Beta Hi-Fi carriers, Hz: the left channel's on track A and track B, then the right's.
pub const AFM_HZ: [[f64; 2]; 2] = [[1.38e6, 1.53e6], [1.68e6, 1.83e6]];

/// The AFM carriers' level against the luma FM's: −40 dB each, an effective level (approximate)
/// that keeps their cost to the SNR under 0.5 dB, as a real deck's band filters do.
pub const AFM_LEVEL: f64 = 0.01;

/// The Beta II carrier-to-noise (1 MHz band), dB, per line count; the other speeds gain or
/// lose 10·log10 of the track width.
fn cnr_beta2_db(lines: u32) -> f64 {
    if lines == 525 { 45.1 } else { 42.9 }
}

/// The luma FM channel from the sync tip to peak white, the high-pass under it, and the demod's
/// half band.
fn luma(
    (sync_tip_hz, white_hz): (f64, f64),
    lowpass_hz: f64,
    fm_highpass_hz: f64,
    demod_half_band_hz: f64,
) -> LumaFm {
    LumaFm {
        sync_tip_hz,
        white_hz,
        record_lowpass_hz: lowpass_hz,
        playback_lowpass_hz: lowpass_hz,
        emphasis: Emphasis {
            tau_s: 1.3e-6,
            hf_gain_db: 14.0,
            // Full boost for small detail, half of it for large edges.
            curve: vec![(0.3, 1.0), (1.2, 0.5)],
            release_s: 0.5e-6,
        },
        white_clip: 1.6,
        dark_clip: -0.4,
        fm_highpass_hz,
        detail: None,
        sub_emphasis: Some((0.1e-6, 3.0)),
        eq_top_hz: white_hz + 2.5e6,
        demod_half_band_hz,
    }
}

/// ED Beta's carrier-to-noise at the Beta II speed (1 MHz band), dB, per line count, on metal
/// tape (uncertain).
fn cnr_ed_beta2_db(lines: u32) -> f64 {
    if lines == 525 { 46.0 } else { 45.9 }
}

/// The heads: Betamax's wavelengths (about 1.5 µm at the white carrier on NTSC, 1.1 µm on PAL)
/// are close to VHS's, and so are its heads.
const HEAD: HeadModel = HeadModel {
    gap_um: 0.3,
    spacing_um: 0.05,
    azimuth_deg: 7.0,
    eq_max_db: 12.0,
    wear_scale: 1.0,
};

/// ED Beta's heads: its wavelengths at the white carrier (about 0.75 µm) are close to S-VHS's
/// (0.83 µm), and so are its heads; wear scales with the wavelength against S-VHS's
/// (uncertain).
const ED_HEAD: HeadModel = HeadModel {
    gap_um: 0.25,
    spacing_um: 0.04,
    azimuth_deg: 7.0,
    eq_max_db: 12.0,
    wear_scale: 0.85,
};

/// The Betamax parameter set for a recording on `lines` (525 or 625) of `system` (`None`: B/W);
/// `None` for other line counts.
///
/// 525 lines are NTSC's set, or PAL-M's (NTSC's carriers, drum and speeds, with PAL's
/// colour-under and scheme: approximate values). 625 lines are PAL's, PAL-N's included, and record
/// SECAM as MESECAM. Other colour systems (hypothetical) take the line count's set.
pub fn betamax(
    lines: u32,
    system: Option<ColorSystem>,
    recording: BetaRecording,
) -> Option<ColourUnderFormat> {
    let chroma = |cycles_per_line, scheme, comb_lines| ChromaUnder {
        cycles_per_line,
        scheme,
        bandwidth_hz: 0.6e6,
        burst_level: 0.1,
        comb_lines,
        secam: (lines == 625).then_some(SECAM),
        rf_highpass_hz: None,
    };
    // The head switch as VHS's, 6.5 H before the vertical sync.
    let (chroma, rev_per_s, head_switch_lines) = match (lines, system) {
        (525, Some(ColorSystem::PalM)) => (
            chroma(UNDER_625, PhaseScheme::Lag90 { head: 0 }, 2),
            30.0 / 1.001,
            3.5,
        ),
        (525, _) => (
            chroma((175, 4), PhaseScheme::Invert { head: 0 }, 1),
            30.0 / 1.001,
            3.5,
        ),
        (625, _) => (
            chroma(UNDER_625, PhaseScheme::Lag90 { head: 0 }, 2),
            25.0,
            6.5,
        ),
        _ => return None,
    };
    // The carriers, the high-pass (clearing the colour-under, and the AFM on a Hi-Fi deck) and
    // the demod's band.
    let luma = match (recording.superbeta, recording.hifi, lines) {
        (true, _, _) => luma((4.75e6, 6.15e6), 3.95e6, 2.0e6, 4.0e6),
        (false, false, 525) => luma((3.6e6, 4.8e6), 3.6e6, 1.25e6, 3.0e6),
        (false, true, _) => luma((3.8e6, 5.2e6), 3.6e6, 2.0e6, 3.5e6),
        (false, false, _) => luma((3.8e6, 5.2e6), 3.6e6, 1.45e6, 3.5e6),
    };
    // (Beta I, Beta II, Beta III) as (mm/s, µm, overlap µm, real).
    let speeds: [(f64, f64, f64, bool); 3] = if lines == 525 {
        [
            (40.0, 58.4, 2.0, true),
            (20.0, 29.2, 3.0, true),
            (13.33, 19.5, 5.0, true),
        ]
    } else {
        [
            (37.46, 65.6, 2.0, false),
            (18.73, 32.8, 3.0, true),
            (12.49, 21.9, 5.0, false),
        ]
    };
    let names: [(&'static str, &'static str); 3] = if lines == 525 {
        [
            ("beta1", "Beta I"),
            ("beta2", "Beta II"),
            ("beta3", "Beta III"),
        ]
    } else {
        [
            ("beta1", "Beta I"),
            ("beta2", "Beta"),
            ("beta3", "Beta III"),
        ]
    };
    let beta2_um = speeds[1].1;
    let speeds = names
        .into_iter()
        .zip(speeds)
        .map(
            |((id, name), (tape_mm_s, track_um, overlap_um, real))| Speed {
                id,
                name,
                tape_mm_s,
                track_um,
                overlap_um,
                guard_um: 0.0,
                cnr_db: cnr_beta2_db(lines) + 10.0 * libm::log10(track_um / beta2_um),
                real,
            },
        )
        .collect();
    let tones = if recording.hifi {
        AFM_HZ
            .iter()
            .enumerate()
            .map(|(c, freqs)| RecordedTone {
                kind: ToneKind::Afm,
                freqs_hz: freqs.to_vec(),
                level: AFM_LEVEL,
                carrier: Some(c),
            })
            .collect()
    } else {
        Vec::new()
    };
    Some(ColourUnderFormat {
        name: "Betamax",
        lines,
        luma,
        chroma,
        head: HEAD,
        writing_speed_m_s: core::f64::consts::PI * DRUM_M * rev_per_s,
        head_switch_lines,
        speeds,
        svideo_out: false,
        tones,
    })
}

/// The ED Beta parameter set for a recording on `lines` (525 or 625) of `system` (`None`: B/W);
/// `None` for other line counts. The chroma, drum, head switch and Hi-Fi carriers are
/// Betamax's (every ED Beta deck was a Hi-Fi deck); the speeds are Beta I's and Beta II's.
pub fn ed_beta(lines: u32, system: Option<ColorSystem>) -> Option<ColourUnderFormat> {
    let beta = betamax(
        lines,
        system,
        BetaRecording {
            superbeta: false,
            hifi: true,
        },
    )?;
    let beta2_um = beta.speeds[1].track_um;
    let speeds = beta
        .speeds
        .into_iter()
        .filter(|s| s.id != "beta3")
        .map(|s| Speed {
            cnr_db: cnr_ed_beta2_db(lines) + 10.0 * libm::log10(s.track_um / beta2_um),
            ..s
        })
        .collect();
    Some(ColourUnderFormat {
        name: "ED Beta",
        luma: LumaFm {
            white_clip: 2.2,
            dark_clip: -0.9,
            ..luma((6.8e6, 9.3e6), 6.4e6, 2.5e6, 5.0e6)
        },
        head: ED_HEAD,
        speeds,
        svideo_out: true,
        ..beta
    })
}
