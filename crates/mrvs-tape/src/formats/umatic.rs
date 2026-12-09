//! U-matic (Sony, 1971), on 525 and 625 lines: Low Band, High Band and SP. The luma carriers and
//! the colour-under frequencies are vhs-decode's (`format_defs/umatic.py`): the luma runs from
//! the sync tip to peak white at 3.8 to 5.4 MHz on Low Band, 4.8 to 6.4 MHz on High Band and 5.6
//! to 7.2 MHz on SP. The chroma sits under at 43.75 fH (688 kHz) on NTSC, 43.875 fH (685 kHz) on
//! PAL Low Band and 59.125 fH (924 kHz) on PAL High Band and SP. High Band was a PAL format: on
//! 525 lines it is hypothetical, with PAL's carriers.
//!
//! U-matic's tracks don't touch: its heads have no azimuth, and an unrecorded guard band between
//! the tracks keeps the neighbour out instead. So there is no phase scheme and no comb, and a
//! small tracking error loses level before the head reads anything of the neighbour
//! ([`Speed::guard_um`]). The drum is 110 mm across (1800 rpm on 525 lines, 1500 on 625); the
//! writing speed is 10.26 m/s on NTSC and 8.54 m/s on PAL, the tape runs at 95.3 mm/s. The
//! track and guard widths are approximate (the sources disagree): 85 µm tracks and 52 µm guards
//! on NTSC, about 95 µm and 70 µm on PAL Low Band, 125 µm and 40 µm on PAL High Band and SP (the
//! H format of EN 60712).
//!
//! The emphasis time constants (600 ns on Low Band, 800 ns on High Band and SP) are
//! vhs-decode's; the emphasis gain, the filters, the heads, the clips, the noise and the
//! head-switch line are approximate values, set so the measured response (−6 dB near 3.2 MHz,
//! about 250 lines, on Low Band; near 4.2 MHz, about 330 lines, on High Band and SP) and SNR
//! (about Betamax's on Low Band, a couple of dB better on SP) land on the published figures (see
//! `tests/umatic.rs`). PAL-M and SECAM are real systems, but their colour-under values are
//! approximate: PAL-M takes PAL's colour-under frequencies, SECAM is mixed down as MESECAM is on
//! VHS.

use mrvs_core::standards::ColorSystem;

use crate::colour_under::{
    ChromaUnder, ColourUnderFormat, Emphasis, HeadModel, LumaFm, PhaseScheme, SecamUnder, Speed,
};

/// The luma band a U-matic deck records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UmaticBand {
    /// Low Band (1971): the original carriers.
    #[default]
    Low,
    /// High Band (BVU, PAL only): the carriers 1 MHz higher.
    High,
    /// SP (1986): higher still, on better tape.
    Sp,
}

/// The writing speed, m/s, on 525 and 625 lines.
const WRITING_525_M_S: f64 = 10.26;
const WRITING_625_M_S: f64 = 8.54;

/// The colour-under on 625 lines, as cycles per line: 43.875 fH on Low Band, 59.125 fH on High
/// Band and SP.
const UNDER_LB_625: (u64, u64) = (351, 8);
const UNDER_HB_625: (u64, u64) = (473, 8);

/// A MESECAM-style path (approximate): PAL's subcarrier plus the colour-under (`under`, cycles
/// per line over 8), mixing SECAM's 3.9–4.756 MHz down below the luma, inverted.
fn secam(under: u64) -> SecamUnder {
    // 709379/2500 + under/8, over 5000.
    let lo = 709_379 * 2 + under * 625;
    let lo_hz = lo as f64 / 5000.0 * 15_625.0;
    SecamUnder {
        lo_cycles_per_line: (lo, 5000),
        band_hz: (3.8e6, 4.85e6),
        under_hz: (lo_hz - 4.85e6, lo_hz - 3.8e6),
        level: 0.1,
    }
}

/// The carrier-to-noise (1 MHz band), dB, by band and line count.
fn cnr_db(band: UmaticBand, lines: u32) -> f64 {
    match (band, lines) {
        (UmaticBand::Low, 525) => 48.0,
        (UmaticBand::Low, _) => 47.1,
        (UmaticBand::High, 525) => 51.5,
        (UmaticBand::High, _) => 51.8,
        (UmaticBand::Sp, 525) => 53.3,
        (UmaticBand::Sp, _) => 53.6,
    }
}

/// The luma FM channel for `band`.
fn luma(band: UmaticBand) -> LumaFm {
    // (sync tip, white, low-pass, FM high-pass, demod half band, emphasis τ) in Hz and s.
    let (sync_tip_hz, white_hz, lowpass_hz, fm_highpass_hz, demod_half_band_hz, tau_s) = match band
    {
        UmaticBand::Low => (3.8e6, 5.4e6, 3.7e6, 1.45e6, 3.5e6, 600e-9),
        UmaticBand::High => (4.8e6, 6.4e6, 4.8e6, 1.9e6, 4.4e6, 800e-9),
        UmaticBand::Sp => (5.6e6, 7.2e6, 4.6e6, 1.9e6, 4.4e6, 800e-9),
    };
    LumaFm {
        sync_tip_hz,
        white_hz,
        record_lowpass_hz: lowpass_hz,
        playback_lowpass_hz: lowpass_hz,
        emphasis: Emphasis {
            tau_s,
            hf_gain_db: 10.8,
            // Linear.
            curve: vec![(1.0, 1.0)],
            release_s: 0.5e-6,
        },
        white_clip: 1.6,
        dark_clip: -0.4,
        fm_highpass_hz,
        detail: None,
        sub_emphasis: None,
        eq_top_hz: white_hz + 2.5e6,
        demod_half_band_hz,
    }
}

/// The heads: no azimuth (the guard bands keep the neighbour out). U-matic's wavelengths at the
/// white carrier (about 1.9 µm on NTSC Low Band, 1.2 µm on PAL SP) are longer than VHS's, so
/// wear (in fixed µm) costs less: it scales up to look alike.
fn head(band: UmaticBand) -> HeadModel {
    HeadModel {
        gap_um: 0.4,
        spacing_um: 0.06,
        azimuth_deg: 0.0,
        eq_max_db: 12.0,
        wear_scale: if band == UmaticBand::Low { 1.4 } else { 1.1 },
    }
}

/// The U-matic parameter set for a recording on `lines` (525 or 625) of `system` (`None`: B/W)
/// in `band`; `None` for other line counts.
///
/// 525 lines are NTSC's set, or PAL-M's (NTSC's carriers, drum and tracks with PAL's
/// colour-under: approximate values). 625 lines are PAL's, PAL-N's included, and record SECAM as
/// MESECAM. Other colour systems (hypothetical) take the line count's set. High Band on 525
/// lines takes PAL's carriers (hypothetical; the module refuses it without).
pub fn umatic(
    lines: u32,
    system: Option<ColorSystem>,
    band: UmaticBand,
) -> Option<ColourUnderFormat> {
    let under_625 = if band == UmaticBand::Low {
        UNDER_LB_625
    } else {
        UNDER_HB_625
    };
    let (cycles_per_line, writing_speed_m_s, head_switch_lines, (track_um, guard_um)) =
        match (lines, system) {
            (525, Some(ColorSystem::PalM)) => (under_625, WRITING_525_M_S, 3.5, (85.0, 52.0)),
            (525, _) => ((175, 4), WRITING_525_M_S, 3.5, (85.0, 52.0)),
            (625, _) => (
                under_625,
                WRITING_625_M_S,
                6.5,
                if band == UmaticBand::Low {
                    (95.0, 70.0)
                } else {
                    (125.0, 40.0)
                },
            ),
            _ => return None,
        };
    Some(ColourUnderFormat {
        name: "U-matic",
        lines,
        luma: luma(band),
        chroma: ChromaUnder {
            cycles_per_line,
            scheme: PhaseScheme::None,
            bandwidth_hz: if band == UmaticBand::Low {
                0.5e6
            } else {
                0.6e6
            },
            burst_level: 0.1,
            comb_lines: 0,
            secam: (lines == 625).then(|| secam(under_625.0)),
            rf_highpass_hz: None,
        },
        head: head(band),
        writing_speed_m_s,
        head_switch_lines,
        speeds: vec![Speed {
            id: "std",
            name: "Standard",
            tape_mm_s: 95.3,
            track_um,
            overlap_um: 0.0,
            guard_um,
            cnr_db: cnr_db(band, lines),
            real: true,
        }],
        svideo_out: false,
        tones: Vec::new(),
    })
}
