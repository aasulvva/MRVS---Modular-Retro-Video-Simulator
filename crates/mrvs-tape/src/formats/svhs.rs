//! S-VHS (IEC 60774-3), and S-VHS ET (S-VHS recorded on ordinary VHS tape), on 525 and 625
//! lines: VHS's colour-under chroma, drum, speeds and head switch (see [`super::vhs`]) with a
//! wider luma FM channel. The carriers are the standard's, 5.4 MHz at the sync tip to 7.0 MHz at
//! peak white on both line counts (1.6 MHz deviation). The emphasis is VHS's plus a linear
//! sub-emphasis (vhs-decode's `format_defs/vhs.py` fits it as a high shelf of about 4 dB near
//! 2 MHz; its own value is a fit, not the standard's). The filters, the sub-emphasis, the heads,
//! the noise, and ET's lower white clip and noise are approximate values, set so the measured
//! response (−6 dB near 5 MHz) and SNR land on the published figures (see `tests/svhs.rs`).

use mrvs_core::standards::ColorSystem;

use crate::colour_under::{ColourUnderFormat, HeadModel, LumaFm};

use super::vhs::vhs;

/// The tape an S-VHS deck records on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SvhsTape {
    /// S-VHS tape (high coercivity).
    Svhs,
    /// Ordinary VHS tape (S-VHS ET): noisier, and the white clip lowered so the shorter
    /// wavelengths don't overdrive it.
    Et,
}

/// The S-VHS tape's carrier-to-noise against VHS's on the same track, dB.
const CNR_GAIN_DB: f64 = 0.75;
/// S-VHS ET's loss of carrier-to-noise against S-VHS tape, dB.
const ET_CNR_LOSS_DB: f64 = 4.0;
const WHITE_CLIP: f64 = 1.6;
const WHITE_CLIP_ET: f64 = 1.4;

/// Narrower gap and closer spacing than VHS's heads: S-VHS's carriers are shorter wavelengths.
const HEAD: HeadModel = HeadModel {
    gap_um: 0.25,
    spacing_um: 0.04,
    azimuth_deg: 6.0,
    eq_max_db: 12.0,
    wear_scale: 1.0,
};

fn luma(base: LumaFm, tape: SvhsTape) -> LumaFm {
    LumaFm {
        sync_tip_hz: 5.4e6,
        white_hz: 7.0e6,
        record_lowpass_hz: 5.6e6,
        playback_lowpass_hz: 5.6e6,
        white_clip: match tape {
            SvhsTape::Svhs => WHITE_CLIP,
            SvhsTape::Et => WHITE_CLIP_ET,
        },
        fm_highpass_hz: 1.3e6,
        detail: None,
        // A +4 dB shelf centred near 2 MHz.
        sub_emphasis: Some((0.1e-6, 4.0)),
        eq_top_hz: 10.5e6,
        demod_half_band_hz: 4.2e6,
        ..base
    }
}

/// The S-VHS parameter set for a recording on `lines` (525 or 625) of `system` (`None`: B/W) on
/// `tape`; `None` for other line counts. The colour systems and their chroma are VHS's.
pub fn svhs(lines: u32, system: Option<ColorSystem>, tape: SvhsTape) -> Option<ColourUnderFormat> {
    let vhs = vhs(lines, system, false)?;
    let cnr_db = CNR_GAIN_DB
        - match tape {
            SvhsTape::Svhs => 0.0,
            SvhsTape::Et => ET_CNR_LOSS_DB,
        };
    Some(ColourUnderFormat {
        name: "S-VHS",
        luma: luma(vhs.luma, tape),
        head: HEAD,
        speeds: vhs
            .speeds
            .into_iter()
            .map(|s| crate::colour_under::Speed {
                cnr_db: s.cnr_db + cnr_db,
                ..s
            })
            .collect(),
        svideo_out: true,
        ..vhs
    })
}
