//! VHS (IEC 60774), on 525 and 625 lines, with PAL-M's set on 525 and the HQ option. Carriers
//! and colour-under frequencies are the standard's (cross-checked with vhs-decode's
//! `format_defs/vhs.py` and JVC's *Video Technical Guide*, which it cites); the phase schemes and
//! combs are NTSC's ±90° per line with a 1H comb and PAL's (and PAL-M's) 90° lag on one head's
//! tracks with a 2H comb (US 4,881,134); the emphasis matches vhs-decode's de-emphasis shelf
//! (τ 1.3 µs, 14 dB: its midpoint is vhs-decode's 274 kHz); the clips are JVC's (white 160%,
//! HQ 200% on 525 and 190% on 625, dark 40%, of the sync-tip-to-white deviation). The filters,
//! levels, noise and the HQ detail enhancer are approximate values, set so the measured response,
//! chroma bandwidth and SNR land on the published figures (see `tests/colour_under.rs`).

use mrvs_core::standards::ColorSystem;

use crate::colour_under::{
    ChromaUnder, ColourUnderFormat, Detail, Emphasis, HeadModel, LumaFm, PhaseScheme, RecordedTone,
    SecamUnder, Speed, ToneKind,
};
use crate::hifi_audio::HiFiTrack;

/// The Hi-Fi carriers' residue in the video heads' RF, against the luma FM's: about −50 dB, an
/// effective level (approximate). The Hi-Fi heads record the carriers deep, at ±30° azimuth;
/// the video heads (±6°) then overwrite the surface, and read what is left through 24–36° of
/// azimuth difference (some 20 dB of loss at the carriers' 3–4 µm wavelengths, and more for the
/// depth), and the playback's luma band-pass takes most of the rest. Set, as Beta Hi-Fi's
/// [`AFM_LEVEL`](crate::formats::betamax::AFM_LEVEL) is, so the beat costs the luma SNR under
/// 0.5 dB: faint at the nominal level, growing on a deck whose AFM level is misaligned.
pub const HIFI_RESIDUE_LEVEL: f64 = 0.003;

/// The Hi-Fi carriers as the video heads read them on a VHS (or S-VHS) Hi-Fi recording on
/// `lines`: [`HiFiTrack::vhs`]'s, at [`HIFI_RESIDUE_LEVEL`], each modulated by its channel.
pub fn hifi_residue(lines: u32) -> Vec<RecordedTone> {
    HiFiTrack::vhs(lines)
        .carriers
        .iter()
        .enumerate()
        .map(|(c, carrier)| RecordedTone {
            kind: ToneKind::Afm,
            freqs_hz: vec![carrier.hz[0]],
            level: HIFI_RESIDUE_LEVEL,
            carrier: Some(c),
        })
        .collect()
}

/// The drum's diameter, m.
const DRUM_M: f64 = 0.062;

/// The SP luma carrier-to-noise (1 MHz band), dB, on the SP track; narrower tracks lose
/// 10·log10 of the width.
const CNR_SP_DB: f64 = 47.5;

fn speed(
    (id, name): (&'static str, &'static str),
    tape_mm_s: f64,
    track_um: f64,
    sp_track_um: f64,
    overlap_um: f64,
    real: bool,
) -> Speed {
    Speed {
        id,
        name,
        tape_mm_s,
        track_um,
        overlap_um,
        guard_um: 0.0,
        cnr_db: CNR_SP_DB + 10.0 * libm::log10(track_um / sp_track_um),
        real,
    }
}

/// The white clip of a conventional deck, and of an HQ deck on 525 and 625 lines (JVC, Table
/// 3-2-1), and the dark clip, in deviation units.
const WHITE_CLIP: f64 = 1.6;
const WHITE_CLIP_HQ_525: f64 = 2.0;
const WHITE_CLIP_HQ_625: f64 = 1.9;
const DARK_CLIP: f64 = -0.4;

/// VHS HQ's detail enhancer (approximate: JVC gives no figures): small detail above 1 MHz
/// gains up to 4 dB.
const DETAIL: Detail = Detail {
    split_hz: 1.0e6,
    gain: 0.6,
    knee: 0.05,
    release_s: 0.3e-6,
};

/// The luma FM channel. The high-pass that clears the colour-under band also takes most of
/// the lower sideband of fine detail, which is what sets VHS's luma response (−6 dB near
/// 3 MHz); PAL's carriers are 0.4 MHz higher, so its high-pass is too.
fn luma(sync_tip_hz: f64, white_hz: f64, fm_highpass_hz: f64) -> LumaFm {
    LumaFm {
        sync_tip_hz,
        white_hz,
        record_lowpass_hz: 3.6e6,
        playback_lowpass_hz: 3.6e6,
        emphasis: Emphasis {
            tau_s: 1.3e-6,
            hf_gain_db: 14.0,
            // Full boost for small detail, half of it for large edges.
            curve: vec![(0.3, 1.0), (1.2, 0.5)],
            release_s: 0.5e-6,
        },
        white_clip: WHITE_CLIP,
        dark_clip: DARK_CLIP,
        fm_highpass_hz,
        detail: None,
        sub_emphasis: None,
        eq_top_hz: 7.0e6,
        demod_half_band_hz: 2.6e6,
    }
}

/// MESECAM (JVC §3.1.5; vhs-decode's `chroma_conversion_lo` 5 060 571.875 Hz): a PAL deck's
/// oscillator, PAL's subcarrier plus (40 + 1/8) fH, mixes SECAM's 3.9–4.756 MHz down to
/// about 0.30–1.16 MHz on the tape, inverted (D′R at rest 654 kHz, D′B 811 kHz).
const MESECAM: SecamUnder = SecamUnder {
    // 709379/2500 + 321/8.
    lo_cycles_per_line: (1_619_383, 5000),
    band_hz: (3.8e6, 4.85e6),
    under_hz: (0.22e6, 1.25e6),
    level: 0.1,
};

const HEAD: HeadModel = HeadModel {
    gap_um: 0.3,
    spacing_um: 0.05,
    azimuth_deg: 6.0,
    eq_max_db: 12.0,
    wear_scale: 1.0,
};

/// The VHS parameter set for a recording on `lines` (525 or 625) of `system` (`None`: B/W),
/// conventional or HQ; `None` for other line counts.
///
/// 525 lines are NTSC's set, or PAL-M's (NTSC's carriers, drum and speeds; colour-under
/// (40 + 1/8)·fH with PAL's phase scheme and 2H comb: JVC §3.1.7, vhs-decode's 631.337 kHz).
/// 625 lines are PAL's set, PAL-N included (its decks put the colour under at PAL's
/// (40 + 1/8)·fH as well), and record SECAM as MESECAM. Other colour systems (hypothetical)
/// take the line count's set.
pub fn vhs(lines: u32, system: Option<ColorSystem>, hq: bool) -> Option<ColourUnderFormat> {
    let chroma = |cycles_per_line, scheme, comb_lines| ChromaUnder {
        cycles_per_line,
        scheme,
        bandwidth_hz: 0.6e6,
        burst_level: 0.1,
        comb_lines,
        // PAL decks record SECAM as MESECAM.
        secam: (lines == 625).then_some(MESECAM),
        rf_highpass_hz: None,
    };
    let ntsc_speeds = || {
        vec![
            speed(("sp", "SP"), 33.35, 58.0, 58.0, 3.0, true),
            speed(("lp", "LP"), 16.67, 29.0, 58.0, 4.0, true),
            speed(("ep", "EP / SLP"), 11.12, 19.0, 58.0, 5.0, true),
        ]
    };
    // The head switch is 6.5 H before the vertical sync (IEC 60774): on 525 lines the vertical
    // sync starts 3 lines into the next field, on 625 at once.
    let (mut luma, chroma, rev_per_s, speeds, head_switch_lines, white_clip_hq) =
        match (lines, system) {
            (525, Some(ColorSystem::PalM)) => (
                luma(3.4e6, 4.4e6, 1.1e6),
                chroma((321, 8), PhaseScheme::Lag90 { head: 1 }, 2),
                30.0 / 1.001,
                ntsc_speeds(),
                3.5,
                WHITE_CLIP_HQ_525,
            ),
            (525, _) => (
                luma(3.4e6, 4.4e6, 1.1e6),
                chroma((40, 1), PhaseScheme::Shift90 { advancing_head: 0 }, 1),
                30.0 / 1.001,
                ntsc_speeds(),
                3.5,
                WHITE_CLIP_HQ_525,
            ),
            (625, _) => (
                luma(3.8e6, 4.8e6, 1.45e6),
                chroma((321, 8), PhaseScheme::Lag90 { head: 1 }, 2),
                25.0,
                vec![
                    speed(("sp", "SP"), 23.39, 49.0, 49.0, 3.0, true),
                    speed(("lp", "LP"), 11.70, 25.0, 49.0, 4.0, true),
                    // No PAL deck had it; a third of SP, as on NTSC.
                    speed(("ep", "EP (hypothetical)"), 7.80, 16.5, 49.0, 5.0, false),
                ],
                6.5,
                WHITE_CLIP_HQ_625,
            ),
            _ => return None,
        };
    if hq {
        luma.white_clip = white_clip_hq;
        luma.detail = Some(DETAIL);
    }
    Some(ColourUnderFormat {
        name: "VHS",
        lines,
        luma,
        chroma,
        head: HEAD,
        writing_speed_m_s: core::f64::consts::PI * DRUM_M * rev_per_s,
        head_switch_lines,
        speeds,
        svideo_out: false,
        tones: Vec::new(),
    })
}
