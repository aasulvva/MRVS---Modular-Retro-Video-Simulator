//! VHS (IEC 60774), on 525 and 625 lines. Carriers and colour-under frequencies are the
//! standard's (cross-checked with vhs-decode's `format_defs/vhs.py`); the phase schemes and
//! combs are NTSC's ±90° per line with a 1H comb and PAL's 90° lag on one head's tracks with a
//! 2H comb (US 4,881,134); the emphasis matches
//! vhs-decode's de-emphasis shelf (τ 1.3 µs, 14 dB: its midpoint is vhs-decode's 274 kHz). The
//! filters, clips, levels and noise are approximate values, set so the measured response, chroma
//! bandwidth and SNR land on the published figures (see `tests/colour_under.rs`).

use crate::colour_under::{
    ChromaUnder, ColourUnderFormat, Emphasis, HeadModel, LumaFm, PhaseScheme, Speed,
};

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
        cnr_db: CNR_SP_DB + 10.0 * libm::log10(track_um / sp_track_um),
        real,
    }
}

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
        white_clip: 2.0,
        dark_clip: -0.5,
        fm_highpass_hz,
    }
}

const HEAD: HeadModel = HeadModel {
    gap_um: 0.3,
    spacing_um: 0.05,
    azimuth_deg: 6.0,
    eq_max_db: 12.0,
};

/// The VHS parameter set for `lines` (525 or 625), or `None` for other line counts.
pub fn vhs(lines: u32) -> Option<ColourUnderFormat> {
    let chroma = |cycles_per_line, scheme, comb_lines| ChromaUnder {
        cycles_per_line,
        scheme,
        bandwidth_hz: 0.6e6,
        burst_level: 0.1,
        comb_lines,
    };
    // The head switch is 6.5 H before the vertical sync (IEC 60774): on 525 lines the vertical
    // sync starts 3 lines into the next field, on 625 at once.
    let (luma, chroma, rev_per_s, speeds, head_switch_lines) = match lines {
        525 => (
            luma(3.4e6, 4.4e6, 1.1e6),
            chroma((40, 1), PhaseScheme::Shift90 { advancing_head: 0 }, 1),
            30.0 / 1.001,
            vec![
                speed(("sp", "SP"), 33.35, 58.0, 58.0, 3.0, true),
                speed(("lp", "LP"), 16.67, 29.0, 58.0, 4.0, true),
                speed(("ep", "EP / SLP"), 11.12, 19.0, 58.0, 5.0, true),
            ],
            3.5,
        ),
        625 => (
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
        ),
        _ => return None,
    };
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
    })
}
