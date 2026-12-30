//! The colour-under deck modules' shared implementation (SPEC §2.4): a deck recording its input
//! and playing it back, around the colour-under engine ([`crate::colour_under`]) and the shared
//! deck ([`crate::deck`]): the tape's condition, the deck's tier, the transport, heads and
//! generations of dubbing. Each module ([`super::vhs`], [`super::svhs`], [`super::video8`],
//! [`super::hi8`], [`super::betamax`], [`super::ed_beta`], [`super::umatic`]) is a [`Family`]
//! here with its own descriptor and presets.

use std::collections::VecDeque;
use std::sync::Arc;

use mrvs_core::module::{
    AudioLimit, Connections, Context, EnumOption, Macro, Module, ModuleError, Outputs, ParamSpec,
    ParamValue, Params, PortRef, PortSpec, Ports, Setup, Unit, When, check_av_formats, hint,
    levels, row,
};
use mrvs_core::signal::{
    Alignment, AnalogField, AnalogFormat, AudioClock, ChannelLayout, Signal, SignalForm,
    SignalFormat, SignalKind, audio::dbu_to_volts,
};
use mrvs_core::standards::{ColorSystem, LineStandard};
use mrvs_video::decode::Separation;
use mrvs_video::modules::opt;
use mrvs_video::modules::settings::{advanced, boolean, choice, float, integer};
use mrvs_video::tbc::TbcMode;

use crate::colour_under::{ColourUnderFormat, Condition, DeckSettings, RF_MULTIPLIER};
use crate::deck::{DeckSpec, DubLink, DubSpec, Machine, NR_HIGH, NR_LOW, Picture, Tier};
use crate::deck_audio::{AudioMachine, AudioOutput, DeckTracks};
use crate::formats::betamax::{BetaRecording, betamax, ed_beta};
use crate::formats::eight_mm::{EightMmTape, afm_difference, hi8, video8};
use crate::formats::svhs::{SvhsTape, svhs};
use crate::formats::umatic::{UmaticBand, umatic};
use crate::formats::vhs::{hifi_residue, vhs};
use crate::hifi_audio::{HiFiCondition, HiFiTrack, MAX_LEVEL_DBU};
use crate::linear_audio::{AlcSettings, AudioCondition, Layout, LinearTrack};

const SPEEDS: &[EnumOption] = &[
    opt("sp", "SP (standard play)"),
    opt("lp", "LP (long play: PAL's usual long speed, rare on NTSC)"),
    opt("ep", "EP / SLP (extended play, NTSC only)"),
];

const EIGHT_MM_SPEEDS: &[EnumOption] = &[
    opt("sp", "SP (standard play)"),
    opt("lp", "LP (long play: half the speed, twice the time)"),
];

const BETA_SPEEDS: &[EnumOption] = &[
    opt("beta1", "Beta I (the first speed: NTSC only)"),
    opt(
        "beta2",
        "Beta II (NTSC's usual speed; PAL's only one, \"Beta\")",
    ),
    opt("beta3", "Beta III (long play, NTSC only)"),
];

const ED_BETA_SPEEDS: &[EnumOption] = &[
    opt("beta1", "Beta I (the best picture)"),
    opt("beta2", "Beta II (the usual speed)"),
];

const UMATIC_SPEEDS: &[EnumOption] = &[opt("std", "Standard (U-matic's one speed)")];

const UMATIC_BANDS: &[EnumOption] = &[
    opt("low", "Low Band (the original: about 250 lines)"),
    opt(
        "high",
        "High Band (PAL broadcast: about 330 lines; hypothetical on NTSC)",
    ),
    opt("sp", "SP (Superior Performance, 1986: about 340 lines)"),
];

/// The format family a deck module records: VHS (`format.vhs`), S-VHS (`format.svhs`), Video8
/// (`format.video8`), Hi8 (`format.hi8`), Betamax (`format.betamax`), ED Beta
/// (`format.ed_beta`) or U-matic (`format.umatic`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Vhs,
    Svhs,
    Video8,
    Hi8,
    Betamax,
    EdBeta,
    Umatic,
}

impl Family {
    pub fn name(self) -> &'static str {
        match self {
            Family::Vhs => "VHS",
            Family::Svhs => "S-VHS",
            Family::Video8 => "Video8",
            Family::Hi8 => "Hi8",
            Family::Betamax => "Betamax",
            Family::EdBeta => "ED Beta",
            Family::Umatic => "U-matic",
        }
    }

    /// Whether the format is the Y/C one of its pair (S-VHS, Hi8, ED Beta): its decks have
    /// S-Video and the better classes.
    fn yc(self) -> bool {
        matches!(self, Family::Svhs | Family::Hi8 | Family::EdBeta)
    }

    fn beta(self) -> bool {
        matches!(self, Family::Betamax | Family::EdBeta)
    }

    fn eight_mm(self) -> bool {
        matches!(self, Family::Video8 | Family::Hi8)
    }

    /// Whether the format has a linear audio track (8 mm's sound is AFM, #100).
    fn linear_audio(self) -> bool {
        !self.eight_mm()
    }

    /// Whether the linear track can be mono or stereo (U-matic's is two tracks).
    fn audio_layouts(self) -> bool {
        self.linear_audio() && self != Family::Umatic
    }

    /// A typical deck's weighted flutter on the linear track, %: the transport scale's value at
    /// the deck's default level ([`typical`]): "Ordinary" 0.3 %, the Y/C formats' "Good deck"
    /// 0.2 %, U-matic's heavier transport 0.15 % (the track sets' own figures,
    /// [`LinearTrack::flutter`], are within that span).
    fn audio_flutter(self) -> f64 {
        if self == Family::Umatic {
            0.15
        } else if self.yc() {
            0.2
        } else {
            0.3
        }
    }

    /// Whether the deck records the sound through an automatic level control by default: the
    /// consumer formats' decks did; U-matic had a manual record level.
    fn audio_alc(self) -> bool {
        self != Family::Umatic
    }

    /// Whether the format can record Hi-Fi / AFM sound: VHS and S-VHS Hi-Fi, Beta Hi-Fi (ED
    /// Beta always), 8 mm AFM (always).
    fn hifi_capable(self) -> bool {
        self != Family::Umatic
    }

    /// Whether a deck chooses to record Hi-Fi (the `hifi` parameter): VHS, S-VHS and Betamax;
    /// ED Beta and 8 mm always record it.
    fn hifi_optional(self) -> bool {
        matches!(self, Family::Vhs | Family::Svhs | Family::Betamax)
    }

    /// The Y/C format whose decks also play this one (the `deck` parameter's), if it has one.
    fn yc_name(self) -> Option<&'static str> {
        match self {
            Family::Vhs => Some("S-VHS"),
            Family::Video8 => Some("Hi8"),
            Family::Betamax => Some("ED Beta"),
            Family::Svhs | Family::Hi8 | Family::EdBeta | Family::Umatic => None,
        }
    }

    fn speeds(self) -> &'static [EnumOption] {
        match self {
            Family::Video8 | Family::Hi8 => EIGHT_MM_SPEEDS,
            Family::Betamax => BETA_SPEEDS,
            Family::EdBeta => ED_BETA_SPEEDS,
            Family::Umatic => UMATIC_SPEEDS,
            Family::Vhs | Family::Svhs => SPEEDS,
        }
    }

    /// The usual speed: SP, Beta II, or U-matic's one.
    fn default_speed(self) -> &'static str {
        match self {
            Family::Betamax | Family::EdBeta => "beta2",
            Family::Umatic => "std",
            _ => "sp",
        }
    }

    fn tiers(self) -> &'static [EnumOption] {
        match self {
            Family::Vhs | Family::Video8 | Family::Betamax => TIERS,
            Family::Svhs => SVHS_TIERS,
            Family::Hi8 => HI8_TIERS,
            Family::EdBeta => ED_BETA_TIERS,
            Family::Umatic => UMATIC_TIERS,
        }
    }

    fn decks(self) -> &'static [EnumOption] {
        match self {
            Family::Video8 | Family::Hi8 => EIGHT_MM_DECKS,
            Family::Betamax | Family::EdBeta => BETA_DECKS,
            Family::Vhs | Family::Svhs => DECKS,
            Family::Umatic => UMATIC_DECKS,
        }
    }

    fn tapes(self) -> (&'static [EnumOption], &'static str) {
        if self.eight_mm() {
            (EIGHT_MM_TAPES, "mp")
        } else {
            (TAPES, "svhs")
        }
    }

    fn outputs(self) -> &'static [EnumOption] {
        match self {
            Family::Vhs => OUTPUTS,
            Family::Video8 => VIDEO8_OUTPUTS,
            Family::Betamax => BETA_OUTPUTS,
            Family::Umatic => UMATIC_OUTPUTS,
            Family::Svhs | Family::Hi8 | Family::EdBeta => YC_OUTPUTS,
        }
    }

    fn links(self) -> &'static [EnumOption] {
        match self {
            Family::Vhs => LINKS,
            Family::Video8 => VIDEO8_LINKS,
            Family::Betamax => BETA_LINKS,
            Family::Umatic => UMATIC_LINKS,
            Family::Svhs | Family::Hi8 | Family::EdBeta => YC_LINKS,
        }
    }

    /// The colour systems the real format recorded here (SECAM as MESECAM, on PAL VHS decks),
    /// and how the refusal names them. ED Beta decks were sold on NTSC only.
    fn real_system(self, system: Option<ColorSystem>) -> bool {
        use ColorSystem::*;
        if self == Family::EdBeta {
            return matches!(system, Some(NtscM | NtscJ | Mono525));
        }
        match system {
            Some(NtscM | NtscJ | Pal | Mono525 | Mono625) => true,
            Some(PalM | PalN | Secam) => !self.eight_mm(),
            _ => false,
        }
    }

    fn real_systems(self) -> &'static str {
        if self == Family::EdBeta {
            "NTSC and 525-line B/W"
        } else if self.eight_mm() {
            "NTSC, PAL and B/W"
        } else {
            "NTSC, PAL, PAL-M, PAL-N, SECAM (MESECAM) and B/W"
        }
    }
}

const OUTPUTS: &[EnumOption] = &[
    opt("composite", "Composite (VHS decks' video out)"),
    opt(
        "svideo",
        "S-Video (on an S-VHS deck; hypothetical on a VHS deck)",
    ),
];

const VIDEO8_OUTPUTS: &[EnumOption] = &[
    opt("composite", "Composite (Video8 decks' video out)"),
    opt(
        "svideo",
        "S-Video (on a Hi8 deck; hypothetical on a Video8 deck)",
    ),
];

const BETA_OUTPUTS: &[EnumOption] = &[
    opt("composite", "Composite (Betamax decks' video out)"),
    opt(
        "svideo",
        "S-Video (on an ED Beta deck; hypothetical on a Betamax deck)",
    ),
];

const UMATIC_OUTPUTS: &[EnumOption] = &[
    opt("composite", "Composite (U-matic decks' video out)"),
    opt("svideo", "S-Video (hypothetical: U-matic decks had none)"),
];

const YC_OUTPUTS: &[EnumOption] = &[
    opt("composite", "Composite"),
    opt("svideo", "S-Video (the decks' main output)"),
];

const TIERS: &[EnumOption] = &[
    opt("consumer", "Consumer (notch Y/C, DOC, no TBC)"),
    opt("prosumer", "Prosumer (1H comb, DOC, line TBC, light NR)"),
    opt("pro", "Professional (2H comb, DOC, full TBC, light NR)"),
];

const SVHS_TIERS: &[EnumOption] = &[
    opt("consumer", "Consumer (1H comb, DOC, no TBC)"),
    opt(
        "prosumer",
        "Prosumer (JVC-style: 2H comb, DOC, line TBC, digital NR)",
    ),
    opt("pro", "Professional (2H comb, DOC, full TBC, digital NR)"),
];

const HI8_TIERS: &[EnumOption] = &[
    opt("consumer", "Consumer (1H comb, DOC, no TBC)"),
    opt(
        "prosumer",
        "Prosumer (EV-S9000 class: 2H comb, DOC, line TBC, digital NR)",
    ),
    opt(
        "pro",
        "Professional (EVO-9850 class: 2H comb, DOC, full TBC, digital NR)",
    ),
];

const ED_BETA_TIERS: &[EnumOption] = &[
    opt("consumer", "Consumer (1H comb, DOC, no TBC)"),
    opt(
        "prosumer",
        "Prosumer (EDV-9000 class: 2H comb, DOC, line TBC, digital NR)",
    ),
    opt(
        "pro",
        "Professional (edit-deck class: 2H comb, DOC, full TBC, digital NR)",
    ),
];

const UMATIC_TIERS: &[EnumOption] = &[
    opt(
        "consumer",
        "Industrial (VO-2600 class: notch Y/C, DOC, no TBC)",
    ),
    opt(
        "prosumer",
        "Industrial edit (VO-5850 class: 1H comb, DOC, line TBC, light NR)",
    ),
    opt(
        "pro",
        "Broadcast (BVU-800/950 class: 2H comb, DOC, full TBC, light NR)",
    ),
];

const BETA_DECKS: &[EnumOption] = &[
    opt("beta", "Betamax deck"),
    opt("ed_beta", "ED Beta deck (in Beta mode)"),
];

const DECKS: &[EnumOption] = &[
    opt("vhs", "VHS deck"),
    opt("svhs", "S-VHS deck (in VHS mode)"),
];

const UMATIC_DECKS: &[EnumOption] = &[
    opt("tape", "A deck of the tape's band"),
    opt("low", "Low Band deck"),
    opt("high", "High Band deck (PAL BVU: also plays Low Band)"),
    opt("sp", "SP deck (plays Low Band; on PAL, High Band too)"),
];

const EIGHT_MM_DECKS: &[EnumOption] = &[
    opt("video8", "Video8 deck"),
    opt("hi8", "Hi8 deck (in Video8 mode)"),
];

const TAPES: &[EnumOption] = &[
    opt("svhs", "S-VHS tape"),
    opt(
        "vhs",
        "VHS tape (S-VHS ET: noisier, more dropouts, lower white clip)",
    ),
];

const EIGHT_MM_TAPES: &[EnumOption] = &[
    opt("mp", "MP (metal particle)"),
    opt(
        "me",
        "ME (metal evaporated: quieter, sheds more as it ages)",
    ),
];

const PICTURES: &[EnumOption] = &[
    opt("auto", "The deck's (normal)"),
    opt("edit", "Edit (flat, for dubbing)"),
    opt("soft", "Soft"),
    opt("normal", "Normal"),
    opt("sharp", "Sharp"),
];

const SEPARATIONS: &[EnumOption] = &[
    opt("auto", "The deck's"),
    opt("notch", "Notch"),
    opt("comb_2line", "1H comb"),
    opt("comb_3line", "2H comb"),
];

const SWITCHES: &[EnumOption] = &[
    opt("auto", "The deck's"),
    opt("on", "On"),
    opt("off", "Off"),
];

const NRS: &[EnumOption] = &[
    opt("auto", "The deck's"),
    opt("off", "Off"),
    opt("low", "Low"),
    opt("high", "High"),
];

const TBCS: &[EnumOption] = &[
    opt("auto", "The deck's"),
    opt("none", "None"),
    opt("line", "Line"),
    opt("full", "Full"),
];

const LINK_TBCS: &[EnumOption] = &[
    opt("none", "None"),
    opt("line", "Line"),
    opt("full", "Full"),
];

const LINKS: &[EnumOption] = &[
    opt("composite", "Composite"),
    opt("svideo", "S-Video (S-VHS decks; hypothetical on VHS decks)"),
];

const VIDEO8_LINKS: &[EnumOption] = &[
    opt("composite", "Composite"),
    opt(
        "svideo",
        "S-Video (Hi8 decks; hypothetical on Video8 decks)",
    ),
];

const BETA_LINKS: &[EnumOption] = &[
    opt("composite", "Composite"),
    opt(
        "svideo",
        "S-Video (ED Beta decks; hypothetical on Betamax decks)",
    ),
];

const UMATIC_LINKS: &[EnumOption] = &[
    opt("composite", "Composite"),
    opt("svideo", "S-Video (hypothetical: U-matic decks had none)"),
    opt("dub", "Dub (Y/688 kHz): the chroma stays under"),
];

const YC_LINKS: &[EnumOption] = &[opt("composite", "Composite"), opt("svideo", "S-Video")];

const AUDIO_OUTPUTS: &[EnumOption] = &[
    opt("hifi", "Hi-Fi (the linear track where the carrier is lost)"),
    opt("normal", "Normal (the linear track)"),
    opt("mix", "Mix (both)"),
];

const AUDIO_TRACKS: &[EnumOption] = &[
    opt("mono", "Mono (one track)"),
    opt("stereo", "Stereo (two tracks, Dolby B)"),
];

/// How many of the tape's dropouts reach the linear audio track at its edge: its wavelengths are
/// hundreds of times the video's, so most specks pass unheard.
const AUDIO_DROPOUT_SHARE: f64 = 0.05;
/// The tape speed the dropout rate stands for on the linear track, m/s (NTSC VHS SP). The
/// track's flaws are lengths of tape, so they pass a slower tape less often; the video's
/// writing speed is the drum's, so its rate stays per second.
const AUDIO_DROPOUT_REF_M_S: f64 = 0.033_35;

/// The module's defaults for the tape's condition: a used tape on a decent deck. S-VHS, Hi8 and
/// ED Beta decks were the better-built ones, and their sharper verticals show jitter more: their
/// transport defaults are the transport scale's "Good deck" level (VHS's, Video8's and
/// Betamax's are "Ordinary"). U-matic's heavier transport has its own "Ordinary"
/// ([`UMATIC_TRANSPORT_ROWS`]): jitter and wow at a good home deck's level, the head-switch
/// skew a home deck's, so its flagging and tearing without a TBC stay part of its look.
pub(crate) fn typical(family: Family) -> Condition {
    let vhs = Condition {
        dropouts_per_s: 2.0,
        dropout_us: 15.0,
        edge_damage: 0.0,
        jitter_ns: 25.0,
        wow_us: 1.0,
        switch_skew_us: 1.0,
        switch_transient_us: 0.3,
        tension_us: 0.0,
        tracking: 0.0,
        tracking_slant: 0.0,
        head_wear: 0.0,
        clog: 0.0,
    };
    match family {
        Family::Vhs | Family::Video8 | Family::Betamax => vhs,
        Family::Umatic => Condition {
            jitter_ns: 10.0,
            wow_us: 0.5,
            ..vhs
        },
        Family::Svhs | Family::Hi8 | Family::EdBeta => Condition {
            jitter_ns: 10.0,
            wow_us: 0.5,
            switch_skew_us: 0.5,
            ..vhs
        },
    }
}

/// A consumer deck's chroma delay, ns: the colour lands a little right of the luma.
const CHROMA_DELAY_NS: f64 = 100.0;

pub(crate) fn params(family: Family) -> Vec<ParamSpec> {
    const TAPE: &str = "Tape";
    const TRANSPORT: &str = "Transport";
    const HEADS: &str = "Heads";
    const DECK: &str = "Deck";
    const DUB: &str = "Dubbing";
    const AUDIO: &str = "Audio";
    let d = DeckSettings::default();
    let t = typical(family);
    let yc = family.yc();
    let (tapes, tape) = family.tapes();
    let mut p = vec![
        choice(
            "speed",
            "Tape speed",
            "Slower speeds pack narrower tracks: more noise and more crosstalk from the \
             neighbouring tracks.",
            TAPE,
            family.speeds(),
            family.default_speed(),
        ),
        choice(
            "band",
            "Band",
            "The luma band: Low Band, the original; High Band (BVU, PAL), its carriers 1 MHz \
             higher, for sharper detail; or SP, higher still on better tape. On 525 lines \
             (NTSC) High Band needs hypothetical.",
            TAPE,
            UMATIC_BANDS,
            "low",
        ),
        choice(
            "tape_type",
            "Tape type",
            if family.eight_mm() {
                "Metal particle (MP) or metal evaporated (ME) tape: ME is about 1.5 dB quieter, \
                 but its thin coating sheds as it ages: it has three times the dropouts set \
                 below."
            } else {
                "S-VHS tape, or ordinary VHS tape (S-VHS ET): ET is noisier, its white clip is \
                 lower, and it has twice the dropouts set below."
            },
            TAPE,
            tapes,
            tape,
        ),
        boolean(
            "superbeta",
            "SuperBeta",
            "SuperBeta recording (Sony, 1985): the luma carrier raised about 1 MHz, for \
             sharper detail (about 290 lines against 250). Played on a SuperBeta deck. On 625 \
             lines (PAL) it needs hypothetical.",
            TAPE,
            false,
        ),
        float(
            "dropouts",
            "Dropouts",
            "Dropouts per second: specks of oxide missing from the tape, white and black streaks \
             where the RF is lost.",
            TAPE,
            (0.0, 500.0, Unit::None),
            t.dropouts_per_s,
        ),
        float(
            "dropout_length",
            "Dropout length",
            "The median dropout's length (they vary about tenfold either way).",
            TAPE,
            (0.5, 500.0, Unit::Microseconds),
            t.dropout_us,
        ),
        float(
            "edge_damage",
            "Edge damage",
            "Extra dropouts at the tape's edges (the top and bottom of the picture), as a \
             multiple of the dropout rate; on the linear audio track, a slow, uneven loss of \
             treble.",
            TAPE,
            (0.0, 20.0, Unit::Multiplier),
            t.edge_damage,
        ),
        advanced(float(
            "noise",
            "Tape noise",
            "Scales the RF noise off the tape (0: none, 1: the format's).",
            TAPE,
            (0.0, 10.0, Unit::None),
            d.noise,
        )),
        advanced(float(
            "crosstalk",
            "Track crosstalk",
            if family == Family::Umatic {
                "Scales what the head picks up from the neighbouring tracks: nothing on \
                 U-matic, whose guard bands keep them apart (off-track heads still read the \
                 neighbour: see the tracking error)."
            } else {
                "Scales what the head picks up from the neighbouring tracks (0: none)."
            },
            TAPE,
            (0.0, 4.0, Unit::None),
            d.crosstalk,
        )),
        advanced(float(
            "afm",
            "AFM carrier level",
            match family {
                Family::Vhs | Family::Svhs => {
                    "Scales the Hi-Fi audio carriers (1.3–1.8 MHz) recorded deep under the \
                     video (1: nominal; less: more hiss, and the sound mutes sooner off track; \
                     0: none). Only with VHS Hi-Fi on."
                }
                Family::Betamax => {
                    "Scales the Beta Hi-Fi deck's AFM audio carriers (1.38–1.83 MHz) recorded \
                     under the luma FM (1: nominal; more: a deck recording them too hot, \
                     leaking into the picture; less: more hiss, and the sound mutes sooner; 0: \
                     none). Only with Beta Hi-Fi on."
                }
                Family::EdBeta => {
                    "Scales the Beta Hi-Fi AFM audio carriers (1.38–1.83 MHz) every ED Beta \
                     deck recorded under the luma FM (1: nominal; more: a deck recording them \
                     too hot, leaking into the picture; less: more hiss, and the sound mutes \
                     sooner; 0: none)."
                }
                _ => {
                    "Scales the AFM audio carriers (1.5 MHz, and 1.7 MHz for stereo) recorded \
                     under the luma FM (1: nominal; more: a deck recording them too hot, \
                     leaking into the picture; less: more hiss, and the sound mutes sooner; 0: \
                     none)."
                }
            },
            TAPE,
            (0.0, 4.0, Unit::None),
            d.afm,
        )),
        advanced(float(
            "atf",
            "ATF pilot level",
            "Scales the ATF tracking pilots (101–163 kHz, one per track) recorded under the \
             colour (1: nominal; more: a deck recording them too hot; 0: none). The playback \
             chroma band-pass takes them out, so even too hot they hardly show.",
            TAPE,
            (0.0, 4.0, Unit::None),
            d.atf,
        )),
        float(
            "tracking",
            "Tracking error",
            if family.eight_mm() {
                "How far the heads run off their tracks, in track widths: noise grows, and near \
                 1 a band of noise crosses the picture. 8 mm decks hold the track with ATF \
                 pilots, so any error here is the servo losing its lock."
            } else {
                "How far the heads run off their tracks, in track widths: noise grows, and near \
                 1 a band of noise crosses the picture."
            },
            TRANSPORT,
            (-1.0, 1.0, Unit::None),
            t.tracking,
        ),
        float(
            "tracking_slant",
            "Tracking slant",
            "How much the tracking error changes from the middle to the top and bottom of the \
             picture (a tape recorded on another deck): one end gets the noise band first.",
            TRANSPORT,
            (0.0, 1.0, Unit::None),
            t.tracking_slant,
        ),
        float(
            "jitter",
            "Jitter",
            "Line-to-line timing jitter of the drum, r.m.s.: wavy verticals without a TBC.",
            TRANSPORT,
            (0.0, 1000.0, Unit::Nanoseconds),
            t.jitter_ns,
        ),
        float(
            "wow",
            "Wow and flutter",
            "The tape speed's wander as a timing error, peak: slow sideways drift.",
            TRANSPORT,
            (0.0, 50.0, Unit::Microseconds),
            t.wow_us,
        ),
        float(
            "switch_skew",
            "Head-switch skew",
            "The timing jump at the head switch, at the bottom of the picture.",
            TRANSPORT,
            (-20.0, 20.0, Unit::Microseconds),
            t.switch_skew_us,
        ),
        advanced(float(
            "switch_transient",
            "Head-switch transient",
            "How long the RF is lost while the heads change.",
            TRANSPORT,
            (0.0, 5.0, Unit::Microseconds),
            t.switch_transient_us,
        )),
        float(
            "tension",
            "Tape tension error",
            "The timing error that builds along each field from a tension mismatch (skew): \
             the top of the picture bends on a TV.",
            TRANSPORT,
            (-20.0, 20.0, Unit::Microseconds),
            t.tension_us,
        ),
        float(
            "head_wear",
            "Head wear",
            "0 new, 1 worn out: the heads lose the high frequencies the equaliser expects \
             (softer, noisier).",
            HEADS,
            (0.0, 1.0, Unit::None),
            t.head_wear,
        ),
        float(
            "clog",
            "Head clog",
            "The share of the time one head is clogged. A clog lasts about half a second, and \
             meanwhile every other field turns to snow.",
            HEADS,
            (0.0, 1.0, Unit::None),
            t.clog,
        ),
        choice(
            "deck",
            "Deck format",
            if family.eight_mm() {
                "A Video8 deck, or a Hi8 deck playing the Video8 tape: a Hi8 deck has an S-Video \
                 output and link, and takes the Hi8 deck class's Y/C split and noise reduction."
            } else if family.beta() {
                "A Betamax deck, or an ED Beta deck playing the Beta tape: an ED Beta deck has an \
                 S-Video output and link, and takes the ED Beta deck class's Y/C split and noise \
                 reduction."
            } else if family == Family::Umatic {
                "The deck that plays the final tape (earlier dub generations play on decks of the \
                 tape's band). High Band and SP decks switch down to play Low Band, and PAL SP \
                 decks (BVU-950P) play High Band too. A Low Band deck plays a High Band tape in \
                 black and white: its demodulator is clamped to the sync tip, but it finds no \
                 colour-under where it looks, and its low-pass and de-emphasis are Low Band's. \
                 SP on a Low or High Band deck is hypothetical."
            } else {
                "A VHS deck, or an S-VHS deck playing the VHS tape: an S-VHS deck has an S-Video \
                 output and link, and takes the S-VHS deck class's Y/C split and noise \
                 reduction."
            },
            DECK,
            family.decks(),
            family.decks()[0].id,
        ),
        choice(
            "tier",
            "Deck",
            match family {
                Family::Vhs => {
                    "The deck's class, which sets its Y/C split, DOC, TBC and noise reduction \
                     (an S-VHS deck's classes as on format.svhs)."
                }
                Family::Video8 => {
                    "The deck's class, which sets its Y/C split, DOC, TBC and noise reduction (a \
                     Hi8 deck's classes as on format.hi8)."
                }
                Family::Betamax => {
                    "The deck's class, which sets its Y/C split, DOC, TBC and noise reduction \
                     (an ED Beta deck's classes as on format.ed_beta)."
                }
                Family::Svhs | Family::Hi8 | Family::EdBeta | Family::Umatic => {
                    "The deck's class, which sets its Y/C split, DOC, TBC and noise reduction."
                }
            },
            DECK,
            family.tiers(),
            "consumer",
        ),
        choice(
            "picture",
            "Picture control",
            "The playback's sharpness.",
            DECK,
            PICTURES,
            "auto",
        ),
        if family == Family::Betamax {
            boolean(
                "hifi",
                "Beta Hi-Fi deck",
                "A Beta Hi-Fi deck: it records the sound as FM carriers (1.38–1.83 MHz) under \
                 the luma as well as on the linear track, and on NTSC moves the luma carrier up \
                 0.2–0.4 MHz to make room. Near-CD sound, with a buzz at the head switch and \
                 hiss and muting off track; the carriers leak into the picture a little (see \
                 the AFM carrier level).",
                DECK,
                false,
            )
        } else {
            boolean(
                "hifi",
                "VHS Hi-Fi deck",
                "A VHS Hi-Fi deck: a second pair of heads records the sound as FM carriers (1.3 \
                 and 1.7 MHz on 525 lines, 1.4 and 1.8 MHz on 625) deep in the tape under the \
                 video, as well as on the linear track. Near-CD sound, with a buzz at the head \
                 switch and hiss and muting off track.",
                DECK,
                family == Family::Svhs,
            )
        },
        boolean(
            "afm_stereo",
            "AFM stereo",
            "Stereo AFM sound: L+R on the 1.5 MHz carrier and L−R on a 1.7 MHz one (off: mono \
             on 1.5 MHz). Hi8 decks recorded stereo, most Video8 ones mono.",
            AUDIO,
            family == Family::Hi8,
        ),
        choice(
            "audio_output",
            "Audio output",
            "What the Hi-Fi deck plays, and what a copy records: the Hi-Fi sound (switching to \
             the linear track where the carrier is lost), the linear track, or the two mixed.",
            AUDIO,
            AUDIO_OUTPUTS,
            "hifi",
        ),
        boolean(
            "hq",
            "VHS HQ",
            "JVC's HQ circuits: the white clip raised (brighter edges keep their detail), a \
             detail enhancer on record, and line-recursive luma and chroma noise reduction on \
             playback. HQ tapes play on any deck.",
            DECK,
            false,
        ),
        float(
            "chroma_delay",
            "Chroma delay",
            "How late the colour comes out against the luma: positive bleeds it to the right.",
            DECK,
            (-500.0, 500.0, Unit::Nanoseconds),
            CHROMA_DELAY_NS,
        ),
        choice(
            "output",
            "Output",
            "The deck's video output.",
            DECK,
            family.outputs(),
            if yc { "svideo" } else { "composite" },
        ),
        boolean(
            "hypothetical",
            "Hypothetical",
            match family {
                Family::Vhs => {
                    "Allows what real VHS never did: EP on PAL, an S-Video output or link on a \
                     VHS deck, and colour systems VHS didn't record (PAL-60, NTSC-4.43 and the \
                     like)."
                }
                Family::Svhs => {
                    "Allows what real S-VHS never did: EP on PAL, and colour systems S-VHS \
                     didn't record (PAL-60, NTSC-4.43 and the like)."
                }
                Family::Video8 => {
                    "Allows what real Video8 never did: an S-Video output or link on a Video8 \
                     deck, and colour systems Video8 didn't record (PAL-M, PAL-N, SECAM, PAL-60 \
                     and the like)."
                }
                Family::Hi8 => {
                    "Allows what real Hi8 never did: colour systems Hi8 didn't record (PAL-M, \
                     PAL-N, SECAM, PAL-60 and the like)."
                }
                Family::Betamax => {
                    "Allows what real Betamax never did: Beta I and Beta III on PAL, SuperBeta \
                     on PAL, an S-Video output or link on a Betamax deck, and colour systems \
                     Betamax didn't record (PAL-60, NTSC-4.43 and the like)."
                }
                Family::EdBeta => {
                    "Allows what real ED Beta never did: 625 lines (PAL, SECAM, PAL-N), Beta I \
                     on PAL, and colour systems ED Beta didn't record (PAL-M, PAL-60, NTSC-4.43 \
                     and the like)."
                }
                Family::Umatic => {
                    "Allows what real U-matic never did: High Band on NTSC, an S-Video output \
                     or link, and colour systems U-matic didn't record (PAL-60, NTSC-4.43 and \
                     the like)."
                }
            },
            DECK,
            false,
        ),
        advanced(choice(
            "separation",
            "Y/C split",
            "How a composite input is split before recording.",
            DECK,
            SEPARATIONS,
            "auto",
        )),
        advanced(choice(
            "doc",
            "Dropout compensator",
            "Fills flagged dropouts from an earlier line.",
            DECK,
            SWITCHES,
            "auto",
        )),
        advanced(choice(
            "tbc",
            "Built-in TBC",
            "The deck's own time-base corrector.",
            DECK,
            TBCS,
            "auto",
        )),
        advanced(choice(
            "nr",
            "Noise reduction",
            "Field-recursive luma noise reduction (smears what moves slowly).",
            DECK,
            NRS,
            "auto",
        )),
        advanced(boolean(
            "comb",
            "Playback comb",
            "The chroma comb that cancels the neighbouring track's colour crosstalk (and halves \
             the vertical chroma resolution).",
            DECK,
            d.comb,
        )),
        choice(
            "audio_track",
            "Audio track",
            "The linear audio track: one wide mono track, or two narrow stereo ones in the same \
             space, with Dolby B (each half as wide: about 4.5 dB more hiss before the Dolby).",
            AUDIO,
            AUDIO_TRACKS,
            "mono",
        ),
        boolean(
            "audio_nr",
            "Audio noise reduction",
            "The stereo track's Dolby B, both ways (off: the hiss comes up, the top end stays \
             flat).",
            AUDIO,
            true,
        ),
        float(
            "audio_flutter",
            "Audio flutter",
            "The linear track's wow and flutter, weighted peak (the sound moves with the \
             tape's speed; the video's wow above is the same fluctuation's timing error).",
            AUDIO,
            (0.0, 10.0, Unit::Percent),
            family.audio_flutter(),
        ),
        advanced(float(
            "audio_azimuth",
            "Audio head azimuth",
            "The audio head's tilt against the one that recorded the tape: the top end cancels \
             across the track's width (a wide mono track loses more than a narrow stereo one).",
            AUDIO,
            (0.0, 60.0, Unit::ArcMinutes),
            0.0,
        )),
        boolean(
            "audio_alc",
            "Audio ALC",
            "The automatic level control: it rides the record level to hold the loudest peaks a \
             few dB under the track's maximum output level (off: the record level below sets \
             it by hand).",
            AUDIO,
            family.audio_alc(),
        ),
        float(
            "audio_level",
            "Record level",
            "The manual record level: a trim ahead of the record chain, 0 dB putting line-up \
             (0 dBu) at the track's reference level.",
            AUDIO,
            (-20.0, 20.0, Unit::Db),
            0.0,
        ),
        advanced(float(
            "audio_alc_attack",
            "ALC attack",
            "How fast the ALC turns the level down when the sound gets louder.",
            AUDIO,
            (0.1, 200.0, Unit::Milliseconds),
            ALC.attack_s * 1e3,
        )),
        advanced(float(
            "audio_alc_release",
            "ALC release",
            "How fast the ALC turns the level back up when the sound gets quieter.",
            AUDIO,
            (0.05, 20.0, Unit::Seconds),
            ALC.release_s,
        )),
        advanced(float(
            "audio_alc_target",
            "ALC target",
            "The peak level the ALC holds, re the track's maximum output level.",
            AUDIO,
            (-20.0, 0.0, Unit::Db),
            ALC.target_db,
        )),
        integer(
            "generations",
            "Generations",
            "1: the recording itself; 2: a copy of it; and so on (each copy recorded from the \
             last one's playback on the same kind of deck).",
            DUB,
            (1, 10, Unit::None),
            1,
        ),
        choice(
            "dub_link",
            "Dubbing link",
            "How each copy is fed.",
            DUB,
            family.links(),
            "composite",
        ),
        choice(
            "dub_tbc",
            "Dubbing TBC",
            "A TBC between the decks.",
            DUB,
            LINK_TBCS,
            "none",
        ),
    ];
    // VHS has HQ; VHS, Video8 and Betamax the deck format; S-VHS and 8 mm the tape type;
    // Betamax SuperBeta and the Hi-Fi deck (ED Beta always records the Hi-Fi carriers);
    // U-matic its band, no speed (it had one) and no playback comb.
    let only = |id: &str| match id {
        "speed" => family != Family::Umatic,
        "band" => family == Family::Umatic,
        "tape_type" => !matches!(family, Family::Vhs | Family::Umatic) && !family.beta(),
        "hq" => family == Family::Vhs,
        // U-matic's guard bands leave no colour crosstalk for a comb to cancel.
        "comb" => family != Family::Umatic,
        "afm" => family.hifi_capable(),
        "atf" => family.eight_mm(),
        "superbeta" => family == Family::Betamax,
        "hifi" => family.hifi_optional(),
        "afm_stereo" => family.eight_mm(),
        // 8 mm has no linear track to switch to.
        "audio_output" => family.hifi_capable() && family.linear_audio(),
        "deck" => family.yc_name().is_some() || family == Family::Umatic,
        "audio_track" | "audio_nr" => family.audio_layouts(),
        "audio_flutter" | "audio_azimuth" => family.linear_audio(),
        _ => true,
    };
    p.retain(|s| only(s.id));
    p
}

/// Simple mode's scales (#142): the tape, the transport and the heads, 0 pristine to 7
/// ruined, in the value guides' words. Level 2, 2 and 0 are the defaults.
pub(crate) fn macros(family: Family) -> Vec<Macro> {
    vec![
        Macro {
            id: "tape",
            name: "Tape condition",
            description: "The tape's wear: dropouts, their length, damage at its edges and its noise.",
            levels: levels([
                (
                    "Pristine",
                    "A fresh premium tape: no dropouts, cleaner than usual.",
                ),
                (
                    "Fresh",
                    "A new tape: a dropout streak every couple of seconds.",
                ),
                (
                    "Used",
                    "A used tape: a few dropouts a second, the format's own grain.",
                ),
                (
                    "Well used",
                    "A few streaks a second, some at the top and bottom; a little grainier.",
                ),
                (
                    "Worn",
                    "A worn tape: a streak every few frames, the edges flickering, grainier.",
                ),
                (
                    "Shedding",
                    "A streak in most frames, the edges chewed; visibly grainy.",
                ),
                (
                    "Badly shedding",
                    "Two streaks in most frames, some across the picture; blotchy colour.",
                ),
                (
                    "Ruined",
                    "Several streaks in every frame, the edges a band of them; heavy grain.",
                ),
            ]),
            params: TAPE_MACRO,
            values: |p, level| {
                const ROWS: [[f64; 4]; 8] = [
                    [0.0, 5.0, 0.0, 0.5],
                    [0.5, 10.0, 0.0, 0.75],
                    [2.0, 15.0, 0.0, 1.0],
                    [5.0, 20.0, 1.0, 1.5],
                    [10.0, 25.0, 2.0, 2.0],
                    [25.0, 35.0, 4.0, 3.0],
                    [50.0, 50.0, 8.0, 4.0],
                    [150.0, 80.0, 15.0, 7.0],
                ];
                row(p, TAPE_MACRO, &ROWS[level])
            },
        },
        Macro {
            id: "transport",
            name: "Transport",
            description: if family.linear_audio() {
                "The deck's mechanics: jitter, wow and flutter, head-switch skew, tape tension, \
                 tracking and the sound's flutter."
            } else {
                "The deck's mechanics: jitter, wow and flutter, head-switch skew, tape tension and \
                 tracking."
            },
            levels: levels([
                (
                    "Studio",
                    "A broadcast transport: straight verticals, a steady picture.",
                ),
                (
                    "Good deck",
                    "A good deck: straight verticals, no visible sway.",
                ),
                if family == Family::Umatic {
                    (
                        "Ordinary",
                        "An ordinary deck: steady verticals, the last line ragged.",
                    )
                } else {
                    (
                        "Ordinary",
                        "An ordinary deck: a faint shimmer on verticals, the last line ragged.",
                    )
                },
                (
                    "Tired",
                    "Verticals shimmer, a slight lean; the tracking a little off, not yet visible.",
                ),
                (
                    "Worn",
                    "Ragged verticals, a slow sway, the top of the picture bending a little.",
                ),
                (
                    "Poor",
                    "Ragged verticals, a sway, a bend at the top and a band of noise at the bottom.",
                ),
                (
                    "Bad",
                    "Ragged verticals with streaks of wrong colour, a clear bend at the top, the \
                     bottom torn.",
                ),
                (
                    "Ruined",
                    "Frayed verticals, the colour in streaks of wrong hue, bent hard at the top, the \
                     bottom third torn.",
                ),
            ]),
            params: if family.linear_audio() {
                TRANSPORT_AUDIO_MACRO
            } else {
                TRANSPORT_MACRO
            },
            values: if family == Family::Umatic {
                |p, level| row(p, TRANSPORT_AUDIO_MACRO, &UMATIC_TRANSPORT_ROWS[level])
            } else if family.linear_audio() {
                |p, level| row(p, TRANSPORT_AUDIO_MACRO, &TRANSPORT_ROWS[level])
            } else {
                |p, level| {
                    row(
                        p,
                        TRANSPORT_MACRO,
                        &TRANSPORT_ROWS[level][..TRANSPORT_MACRO.len()],
                    )
                }
            },
        },
        Macro {
            id: "heads",
            name: "Heads",
            description: "The video heads: their wear, clogging and the crosstalk they pick up.",
            levels: levels([
                ("New", "New heads: nothing to see."),
                ("Run in", "Run-in heads: no visible change."),
                ("Well used", "A well-used deck: hardly visible."),
                (
                    "Dirty",
                    "A snowy burst about once a minute as a head clogs and clears.",
                ),
                (
                    "Worn",
                    "Slightly grainier and softer; a snowy burst about every 10 s.",
                ),
                ("Clogging", "A snowy, colourless burst about every 5 s."),
                (
                    "Badly clogged",
                    "Snowy a third of the time, in bursts every couple of seconds.",
                ),
                ("Ruined", "Grainy and soft, snowy more often than not."),
            ]),
            params: HEADS_MACRO,
            values: |p, level| {
                const ROWS: [[f64; 3]; 8] = [
                    [0.0, 0.0, 1.0],
                    [0.1, 0.0, 1.0],
                    [0.3, 0.0, 1.0],
                    [0.4, 0.01, 1.2],
                    [0.6, 0.05, 1.5],
                    [0.7, 0.1, 2.0],
                    [0.85, 0.3, 3.0],
                    [1.0, 0.6, 4.0],
                ];
                row(p, HEADS_MACRO, &ROWS[level])
            },
        },
    ]
}

const TAPE_MACRO: &[&str] = &["dropouts", "dropout_length", "edge_damage", "noise"];
const TRANSPORT_MACRO: &[&str] = &[
    "jitter",
    "wow",
    "switch_skew",
    "tension",
    "tracking",
    "tracking_slant",
];
/// The transport macro on a deck with a linear audio track: its flutter too.
const TRANSPORT_AUDIO_MACRO: &[&str] = &[
    "jitter",
    "wow",
    "switch_skew",
    "tension",
    "tracking",
    "tracking_slant",
    "audio_flutter",
];
/// The transport macro's levels: [`TRANSPORT_AUDIO_MACRO`]'s values.
const TRANSPORT_ROWS: [[f64; 7]; 8] = [
    [5.0, 0.2, 0.3, 0.0, 0.0, 0.0, 0.05],
    [10.0, 0.5, 0.5, 0.0, 0.0, 0.0, 0.2],
    [25.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.3],
    [40.0, 2.0, 2.0, 1.0, 0.3, 0.1, 0.5],
    [60.0, 4.0, 3.0, 2.0, 0.5, 0.2, 0.8],
    [80.0, 7.0, 5.0, 4.0, 0.7, 0.3, 1.2],
    [100.0, 12.0, 8.0, 8.0, 0.75, 0.35, 2.0],
    [200.0, 20.0, 12.0, 15.0, 0.8, 0.4, 3.0],
];
/// U-matic's transport levels: the bigger drum and heavier transport keep a healthy deck's
/// jitter, wow and flutter at a good home deck's level, but not its head-switch skew (the long
/// U-wrap). Worn decks are as worn as home decks.
const UMATIC_TRANSPORT_ROWS: [[f64; 7]; 8] = [
    TRANSPORT_ROWS[0],
    [10.0, 0.5, 0.5, 0.0, 0.0, 0.0, 0.1],
    [10.0, 0.5, 1.0, 0.0, 0.0, 0.0, 0.15],
    TRANSPORT_ROWS[3],
    TRANSPORT_ROWS[4],
    TRANSPORT_ROWS[5],
    TRANSPORT_ROWS[6],
    TRANSPORT_ROWS[7],
];
const HEADS_MACRO: &[&str] = &["head_wear", "clog", "crosstalk"];

/// The tape a recording is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tape {
    /// The format's own tape (VHS on `format.vhs`, S-VHS on `format.svhs`, Beta on
    /// `format.betamax` and `format.ed_beta`).
    Standard,
    /// VHS tape on `format.svhs` (S-VHS ET).
    Et,
    /// 8 mm metal particle tape.
    Mp,
    /// 8 mm metal evaporated tape.
    Me,
}

impl Tape {
    fn eight_mm(self) -> EightMmTape {
        if self == Tape::Me {
            EightMmTape::Me
        } else {
            EightMmTape::Mp
        }
    }

    /// How much more the tape sheds than the dropouts set: ET's VHS tape at S-VHS's shorter
    /// wavelengths, and ME's thin coating as it ages.
    fn dropout_scale(self) -> f64 {
        match self {
            Tape::Et => 2.0,
            Tape::Me => 3.0,
            Tape::Standard | Tape::Mp => 1.0,
        }
    }
}

/// What the module's parameters describe.
#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub family: Family,
    /// Whether the deck is the Y/C format's (an S-VHS, Hi8 or ED Beta deck; always on
    /// `format.svhs`, `format.hi8` and `format.ed_beta`): S-Video out and link, and that format's deck classes.
    pub yc_deck: bool,
    pub tape: Tape,
    pub speed: String,
    pub svideo_out: bool,
    pub hypothetical: bool,
    /// VHS HQ: the format's raised white clip and detail enhancer, and the deck's YNR and CNR.
    pub hq: bool,
    /// Betamax's SuperBeta and Hi-Fi deck.
    pub beta: BetaRecording,
    /// U-matic's band.
    pub band: UmaticBand,
    /// The band of the U-matic deck that plays the final tape (`None`: the tape's).
    pub umatic_deck: Option<UmaticBand>,
    pub settings: DeckSettings,
    pub deck: DeckSpec,
    pub dub: DubSpec,
    /// The deck's sound.
    pub audio: AudioSpec,
}

/// The deck's sound: its linear track (`None`: the format has none) and its Hi-Fi / AFM
/// carriers (`None`: not recorded), at least one of the two, and what it plays.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioSpec {
    pub linear: Option<(Layout, AudioCondition)>,
    pub hifi: Option<HiFiSpec>,
    pub output: AudioOutput,
}

/// The Hi-Fi / AFM carriers' settings: 8 mm's stereo, and the condition.
#[derive(Debug, Clone, PartialEq)]
pub struct HiFiSpec {
    pub stereo: bool,
    pub condition: HiFiCondition,
}

impl AudioSpec {
    /// The tracks the deck records on `lines` at `speed`.
    fn tracks(&self, family: Family, lines: u32, speed: &crate::colour_under::Speed) -> DeckTracks {
        DeckTracks {
            linear: self.linear.as_ref().map(|(layout, condition)| {
                let track = match family {
                    Family::Umatic => LinearTrack::umatic(lines, speed),
                    Family::Betamax | Family::EdBeta => LinearTrack::betamax(lines, speed, *layout),
                    _ => LinearTrack::vhs(lines, speed, *layout),
                };
                (track, condition.clone())
            }),
            hifi: self.hifi.as_ref().map(|h| {
                let track = match family {
                    Family::Video8 | Family::Hi8 => HiFiTrack::eight_mm(lines, h.stereo),
                    Family::Betamax | Family::EdBeta => HiFiTrack::beta(lines),
                    _ => HiFiTrack::vhs(lines),
                };
                (track, h.condition.clone())
            }),
            output: self.output,
        }
    }
}

fn tbc_mode(id: &str) -> TbcMode {
    match id {
        "line" => TbcMode::Line,
        "full" => TbcMode::Full,
        _ => TbcMode::None,
    }
}

pub fn spec(family: Family, params: &Params) -> Spec {
    let tier = match params.enum_id("tier") {
        "prosumer" => Tier::Prosumer,
        "pro" => Tier::Pro,
        _ => Tier::Consumer,
    };
    let yc_deck = family.yc()
        || (family.yc_name().is_some()
            && matches!(params.enum_id("deck"), "svhs" | "hi8" | "ed_beta"));
    let tape = match family {
        Family::Vhs | Family::Betamax | Family::EdBeta | Family::Umatic => Tape::Standard,
        _ => match params.enum_id("tape_type") {
            "vhs" => Tape::Et,
            "mp" => Tape::Mp,
            "me" => Tape::Me,
            _ => Tape::Standard,
        },
    };
    let hq = family == Family::Vhs && params.bool("hq");
    let mut deck = if yc_deck { tier.yc_deck() } else { tier.deck() };
    match params.enum_id("picture") {
        "edit" => deck.picture = Picture::Edit,
        "soft" => deck.picture = Picture::Soft,
        "normal" => deck.picture = Picture::Normal,
        "sharp" => deck.picture = Picture::Sharp,
        _ => {}
    }
    match params.enum_id("separation") {
        "notch" => deck.separation = Separation::Notch,
        "comb_2line" => deck.separation = Separation::Comb2Line,
        "comb_3line" => deck.separation = Separation::Comb3Line,
        _ => {}
    }
    match params.enum_id("doc") {
        "on" => deck.doc = true,
        "off" => deck.doc = false,
        _ => {}
    }
    match params.enum_id("tbc") {
        "auto" => {}
        other => deck.tbc = tbc_mode(other),
    }
    match params.enum_id("nr") {
        "off" => deck.luma_nr = 0.0,
        "low" => deck.luma_nr = NR_LOW,
        "high" => deck.luma_nr = NR_HIGH,
        _ => {}
    }
    deck.ynr |= hq;
    let dropout_scale = tape.dropout_scale();
    // The recorded tones' levels (8 mm's AFM and ATF, Beta Hi-Fi's AFM; VHS has none).
    let tone_level = |id: &str| match params.get(id) {
        Some(ParamValue::Float(v)) => *v,
        _ => 1.0,
    };
    let record_level_db = params.f64("audio_level");
    let alc = params.bool("audio_alc").then(|| AlcSettings {
        attack_s: params.f64("audio_alc_attack") / 1e3,
        release_s: params.f64("audio_alc_release"),
        target_db: params.f64("audio_alc_target"),
    });
    let linear = family.linear_audio().then(|| {
        let layout = match params.get("audio_track") {
            Some(ParamValue::Enum(id)) if id == "stereo" => Layout::Stereo,
            _ => Layout::Mono,
        };
        let condition = AudioCondition {
            flutter: params.f64("audio_flutter") / 100.0,
            azimuth_arcmin: params.f64("audio_azimuth"),
            edge_flaws_per_m: params.f64("dropouts") * dropout_scale * AUDIO_DROPOUT_SHARE
                / AUDIO_DROPOUT_REF_M_S,
            edge_damage: params.f64("edge_damage"),
            nr: !matches!(params.get("audio_nr"), Some(ParamValue::Bool(false))),
            record_level_db,
            alc,
        };
        (layout, condition)
    });
    let condition = Condition {
        dropouts_per_s: params.f64("dropouts") * dropout_scale,
        dropout_us: params.f64("dropout_length"),
        edge_damage: params.f64("edge_damage"),
        jitter_ns: params.f64("jitter"),
        wow_us: params.f64("wow"),
        switch_skew_us: params.f64("switch_skew"),
        switch_transient_us: params.f64("switch_transient"),
        tension_us: params.f64("tension"),
        tracking: params.f64("tracking"),
        tracking_slant: params.f64("tracking_slant"),
        head_wear: params.f64("head_wear"),
        clog: params.f64("clog"),
    };
    let hifi_on = family.hifi_capable() && (!family.hifi_optional() || params.bool("hifi"));
    let audio = AudioSpec {
        linear,
        hifi: hifi_on.then(|| HiFiSpec {
            stereo: family.eight_mm() && params.bool("afm_stereo"),
            condition: HiFiCondition {
                afm_level: tone_level("afm"),
                record_level_db,
                alc,
                ..HiFiCondition::from_video(&condition)
            },
        }),
        output: match params.get("audio_output") {
            Some(ParamValue::Enum(id)) if id == "normal" => AudioOutput::Normal,
            Some(ParamValue::Enum(id)) if id == "mix" => AudioOutput::Mix,
            _ => AudioOutput::HiFi,
        },
    };
    Spec {
        family,
        yc_deck,
        tape,
        speed: if family == Family::Umatic {
            "std".to_owned()
        } else {
            params.enum_id("speed").to_owned()
        },
        svideo_out: params.enum_id("output") == "svideo",
        hypothetical: params.bool("hypothetical"),
        hq,
        beta: BetaRecording {
            superbeta: family == Family::Betamax && params.bool("superbeta"),
            hifi: family == Family::Betamax && params.bool("hifi"),
        },
        band: match family {
            Family::Umatic => match params.enum_id("band") {
                "high" => UmaticBand::High,
                "sp" => UmaticBand::Sp,
                _ => UmaticBand::Low,
            },
            _ => UmaticBand::Low,
        },
        umatic_deck: match family {
            Family::Umatic => match params.enum_id("deck") {
                "low" => Some(UmaticBand::Low),
                "high" => Some(UmaticBand::High),
                "sp" => Some(UmaticBand::Sp),
                _ => None,
            },
            _ => None,
        },
        settings: DeckSettings {
            comb: family != Family::Umatic && params.bool("comb"),
            noise: params.f64("noise"),
            crosstalk: params.f64("crosstalk"),
            condition,
            tbc: deck.tbc,
            cnr: deck.ynr,
            chroma_delay_s: params.f64("chroma_delay") * 1e-9,
            afm: tone_level("afm"),
            atf: tone_level("atf"),
            ..DeckSettings::default()
        },
        deck,
        dub: DubSpec {
            generations: params.i64("generations").clamp(1, 10) as u32,
            link: match params.enum_id("dub_link") {
                "svideo" => DubLink::SVideo,
                "dub" => DubLink::Dub,
                _ => DubLink::Composite,
            },
            tbc: tbc_mode(params.enum_id("dub_tbc")),
        },
        audio,
    }
}

pub(crate) fn factory(family: Family, params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(DeckModule {
        spec: spec(family, params),
        machine: None,
        audio_in: false,
        audio_out: false,
        audio: None,
        drive: false,
        held: VecDeque::new(),
        notices: Vec::new(),
        audio_limits: Vec::new(),
    }))
}

/// The deck for `input`, and the tracks it records the sound on.
/// The machine for `input`, the deck's sound tracks, and whether the deck's sound drives AFM tones
/// in the picture's RF (the recording has Hi-Fi / AFM tones at a level above 0).
fn machine(input: AnalogFormat, spec: &Spec) -> Result<(Machine, DeckTracks, bool), ModuleError> {
    let refuse = |why: String| Err(ModuleError::InvalidInput(why));
    let name = spec.family.name();
    if !matches!(input.form, SignalForm::Composite | SignalForm::SVideo) {
        return refuse(format!(
            "{name} records composite or S-Video, not {:?} (encode it first)",
            input.form
        ));
    }
    if !spec.family.real_system(input.color_system) && !spec.hypothetical {
        return refuse(format!(
            "{name} recorded {} here, not {:?} (set hypothetical to allow it)",
            spec.family.real_systems(),
            input.color_system
        ));
    }
    let lines = match input.line_standard {
        LineStandard::Sd525 | LineStandard::P240 { .. } => 525,
        LineStandard::Sd625 | LineStandard::P288 { .. } => 625,
        _ => 0,
    };
    let format = match spec.family {
        Family::Vhs => vhs(lines, input.color_system, spec.hq),
        Family::Svhs => svhs(
            lines,
            input.color_system,
            if spec.tape == Tape::Et {
                SvhsTape::Et
            } else {
                SvhsTape::Svhs
            },
        ),
        Family::Video8 => video8(lines, input.color_system, spec.tape.eight_mm()),
        Family::Hi8 => hi8(lines, input.color_system, spec.tape.eight_mm()),
        Family::Betamax => {
            if spec.beta.superbeta && lines == 625 && !spec.hypothetical {
                return refuse(
                    "Betamax had no SuperBeta on 625 lines (set hypothetical to allow it)".into(),
                );
            }
            betamax(lines, input.color_system, spec.beta)
        }
        Family::EdBeta => ed_beta(lines, input.color_system),
        Family::Umatic => {
            if spec.band == UmaticBand::High && lines == 525 && !spec.hypothetical {
                return refuse(
                    "U-matic had no High Band on 525 lines (set hypothetical to allow it)".into(),
                );
            }
            umatic(lines, input.color_system, spec.band)
        }
    };
    let Some(mut format) = format else {
        return refuse(format!(
            "{name} records standard definition, not {:?}",
            input.line_standard
        ));
    };
    if matches!(spec.family, Family::Vhs | Family::Svhs) && spec.audio.hifi.is_some() {
        format.tones.extend(hifi_residue(lines));
    }
    if spec.audio.hifi.as_ref().is_some_and(|h| h.stereo) {
        format.tones.push(afm_difference(lines));
    }
    let drives_tones = spec.audio.hifi.is_some()
        && spec.settings.afm > 0.0
        && format.tones.iter().any(|t| t.carrier.is_some());
    let played = match spec.family {
        Family::Umatic => {
            let band = umatic_played(spec.band, spec.umatic_deck, lines, spec.hypothetical)
                .map_err(ModuleError::InvalidInput)?;
            umatic(lines, input.color_system, band).expect("the tape's line count")
        }
        _ => format.clone(),
    };
    let speed = speed_of(&format, spec)?;
    // The recording's format has S-Video (S-VHS, Hi8, ED Beta), or its Y/C format's deck plays it.
    let svideo = format.svideo_out || spec.yc_deck || spec.hypothetical;
    let allow = match spec.family.yc_name() {
        Some(yc_name) => format!("set deck to {yc_name}, or hypothetical, to allow it"),
        None => "set hypothetical to allow it".to_owned(),
    };
    if spec.svideo_out && !svideo {
        return refuse(format!("{name} decks had no S-Video output ({allow})"));
    }
    let dubbing = spec.dub.generations > 1;
    if dubbing && spec.dub.link == DubLink::SVideo && !svideo {
        return refuse(format!(
            "{name} decks had no S-Video link to dub over ({allow})"
        ));
    }
    if dubbing && spec.dub.link == DubLink::Dub {
        if spec.family != Family::Umatic {
            return refuse(format!("{name} decks had no dub link (U-matic's Y/688)"));
        }
        if spec.dub.tbc != TbcMode::None {
            return refuse(
                "a TBC can't take the dub link's Y/688 (set the dubbing TBC to none, or dub over \
                 composite)"
                    .into(),
            );
        }
    }
    let output = if spec.svideo_out {
        SignalForm::SVideo
    } else {
        SignalForm::Composite
    };
    let machine = Machine::new(
        input,
        &format,
        &played,
        speed,
        &spec.settings,
        &spec.deck,
        &spec.dub,
        output,
    )?;
    let tracks = spec.audio.tracks(spec.family, lines, speed);
    Ok((machine, tracks, drives_tones))
}

/// The band a U-matic deck of band `deck` (`None`: the tape's) plays a `tape` band recording
/// in on `lines`: High Band and SP decks switch down to Low Band, and an SP deck plays High Band
/// (PAL's BVU-950P); a Low Band deck plays High Band as Low Band (in B/W). SP on a Low or High
/// Band deck, and a High Band deck on 525 lines, are refused unless `hypothetical`.
fn umatic_played(
    tape: UmaticBand,
    deck: Option<UmaticBand>,
    lines: u32,
    hypothetical: bool,
) -> Result<UmaticBand, String> {
    let Some(deck) = deck else {
        return Ok(tape);
    };
    if deck == UmaticBand::High && lines == 525 && !hypothetical {
        return Err(
            "U-matic had no High Band decks on 525 lines (set hypothetical to allow it)".into(),
        );
    }
    use UmaticBand::{High, Low, Sp};
    Ok(match (tape, deck) {
        (Low, _) => Low,
        (High, Low) => Low,
        (High, _) => High,
        (Sp, Sp) => Sp,
        (Sp, deck) if hypothetical => deck,
        (Sp, _) => {
            return Err(
                "U-matic SP tapes don't play on Low or High Band decks (set \
                        hypothetical to allow it)"
                    .into(),
            );
        }
    })
}

fn speed_of<'a>(
    format: &'a ColourUnderFormat,
    spec: &Spec,
) -> Result<&'a crate::colour_under::Speed, ModuleError> {
    let name = spec.family.name();
    let speed = format
        .speed(&spec.speed)
        .ok_or_else(|| ModuleError::InvalidInput(format!("no {name} speed {}", spec.speed)))?;
    if !speed.real && !spec.hypothetical {
        return Err(ModuleError::InvalidInput(format!(
            "{name} had no {} on {} lines (set hypothetical to allow it)",
            speed.name, format.lines
        )));
    }
    Ok(speed)
}

/// The sample rate a deck plays its sound at when no audio is wired in.
const SILENCE_RATE: u32 = 48_000;

struct DeckModule {
    spec: Spec,
    machine: Option<Machine>,
    /// Whether audio is wired in, and whether anything takes the deck's.
    audio_in: bool,
    audio_out: bool,
    /// The sound, when its output is taken or it drives the picture's AFM tones.
    audio: Option<AudioMachine>,
    /// Whether the sound wired in drives the picture's AFM tones: each field then waits in
    /// `held` until every generation's sound reaches its end (see [`Machine::drive_covers`]),
    /// so the picture doesn't depend on how the two inputs' units interleave.
    drive: bool,
    held: VecDeque<AnalogField>,
    notices: Vec<String>,
    audio_limits: Vec<AudioLimit>,
}

/// The deck parameters' ALC defaults.
const ALC: AlcSettings = AlcSettings::TYPICAL;

/// The notice for audio from a DAC at `alignment` on a consumer deck recording `tracks`: a
/// broadcast alignment puts digital full scale far over the maximum output level of the track
/// it plays (#202). With the ALC on, the hot level is compressed, not clipped: no notice.
fn alignment_notice(family: Family, tracks: &DeckTracks, alignment: Alignment) -> Option<String> {
    if family == Family::Umatic || !alignment.is_broadcast() {
        return None;
    }
    let (name, mol_db, record_level_db, alc) = match (tracks.plays(), &tracks.linear, &tracks.hifi)
    {
        (AudioOutput::Normal, Some((t, c)), _) => {
            (t.name, t.mol_db, c.record_level_db, c.alc.is_some())
        }
        (_, _, Some((t, c))) => (t.name, MAX_LEVEL_DBU, c.record_level_db, c.alc.is_some()),
        _ => return None,
    };
    let full_scale = alignment.full_scale_dbu() + record_level_db;
    if alc || full_scale <= mol_db {
        return None;
    }
    Some(format!(
        "the audio comes from a DAC at {alignment}: full scale reaches {full_scale:+.0} dBu \
         on the tape at this record level, {:.0} dB over the {} track's maximum output level \
         ({:+.0} dBu), so a digital source mastered near 0 dBFS clips on the tape; a consumer \
         source is the DAC's Consumer alignment (2 V r.m.s.)",
        full_scale - mol_db,
        name,
        mol_db
    ))
}

/// The levels the deck's audio overloads at: each track's maximum output level (MOL), at the
/// audio input for every track recorded with the ALC off (the ALC compresses a hot input
/// instead), shifted by its record level, and at the audio output for what plays back at unity.
/// In the mix of both tracks, the output overloads with the track whose MOL is lower.
fn audio_limits(tracks: &DeckTracks) -> Vec<AudioLimit> {
    let peak = |dbu: f64| dbu_to_volts(dbu) * std::f64::consts::SQRT_2;
    let linear = tracks
        .linear
        .as_ref()
        .map(|(t, c)| (t.name, t.mol_db, c.record_level_db, c.alc.is_some()));
    let hifi = tracks
        .hifi
        .as_ref()
        .map(|(t, c)| (t.name, MAX_LEVEL_DBU, c.record_level_db, c.alc.is_some()));
    let mut limits: Vec<AudioLimit> = [linear, hifi]
        .into_iter()
        .flatten()
        .filter(|&(.., alc)| !alc)
        .map(|(name, mol, record, _)| AudioLimit {
            port: PortRef::Input(1),
            peak: peak(mol - record),
            name: format!("{name} MOL at this record level"),
        })
        .collect();
    let plays = match tracks.plays() {
        AudioOutput::Normal => linear,
        AudioOutput::HiFi => hifi,
        AudioOutput::Mix => [linear, hifi]
            .into_iter()
            .flatten()
            .min_by(|a, b| a.1.total_cmp(&b.1)),
    };
    limits.extend(plays.map(|(name, mol, ..)| AudioLimit {
        port: PortRef::Output(1),
        peak: peak(mol),
        name: format!("{name} MOL"),
    }));
    limits
}

impl Module for DeckModule {
    fn ports(&self) -> Ports {
        let mut ports = Ports {
            inputs: vec![PortSpec::new("in", SignalKind::AnalogVideo)],
            outputs: vec![PortSpec::new("out", SignalKind::AnalogVideo)],
        };
        ports
            .inputs
            .push(PortSpec::optional("audio", SignalKind::AnalogAudio));
        ports
            .outputs
            .push(PortSpec::new("audio", SignalKind::AnalogAudio));
        ports
    }

    fn setup(&mut self, setup: &Setup) {
        self.spec.settings.rf_multiplier = setup.quality.multiplier(RF_MULTIPLIER);
    }

    fn connect(&mut self, connections: &Connections) {
        self.audio_in = connections.input(1);
        self.audio_out = connections.output(1);
    }

    fn notices(&self) -> Vec<String> {
        self.notices.clone()
    }

    fn audio_limits(&self) -> Vec<AudioLimit> {
        self.audio_limits.clone()
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let (input, audio) = match inputs {
            [SignalFormat::AnalogVideo(input)] if !self.audio_in => (input, None),
            [
                video @ SignalFormat::AnalogVideo(input),
                audio @ SignalFormat::AnalogAudio(a),
            ] if self.audio_in => {
                check_av_formats(video, audio)?;
                (input, Some(*a))
            }
            _ => {
                return Err(ModuleError::InvalidInput(
                    "an [ANALOG-VIDEO] input (composite or S-Video), and [ANALOG-AUDIO] on \
                     the audio input if wired"
                        .into(),
                ));
            }
        };
        let (m, tracks, drives_tones) = machine(*input, &self.spec)?;
        let output = m.format();
        self.machine = Some(m);
        let mut outputs = vec![SignalFormat::AnalogVideo(output)];
        self.notices.clear();
        let alignment = audio.and_then(|a| a.alignment);
        self.notices
            .extend(alignment.and_then(|a| alignment_notice(self.spec.family, &tracks, a)));
        self.audio_limits = audio_limits(&tracks);
        let clock = audio.map(|a| a.clock).unwrap_or_else(|| {
            AudioClock::new(
                SILENCE_RATE,
                ChannelLayout::Mono,
                input.line_standard.field_rate(),
            )
        });
        let a = AudioMachine::new(
            &tracks,
            self.spec.dub.generations,
            audio.map(|a| a.clock.layout),
            clock,
        )
        .with_alignment(alignment);
        outputs.push(SignalFormat::AnalogAudio(a.format()));
        self.drive = self.audio_in && drives_tones;
        self.held.clear();
        self.audio = if self.drive {
            Some(a.with_drives())
        } else {
            self.audio_out.then_some(a)
        };
        Ok(outputs)
    }

    fn process(
        &mut self,
        port: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        if port == 1 {
            let Signal::AnalogAudio(block) = &*input else {
                return Err(ModuleError::InvalidInput(
                    "expected an [ANALOG-AUDIO] block".into(),
                ));
            };
            if let Some(audio) = &mut self.audio {
                let blocks = audio.push(block.block_index(), block.channels(), &ctx.seeder)?;
                if self.audio_out {
                    for b in blocks {
                        out.push(1, Signal::AnalogAudio(b));
                    }
                }
            }
            return self.record_held(out, ctx, false);
        }
        let Signal::AnalogVideo(field) = Arc::unwrap_or_clone(input) else {
            return Err(ModuleError::InvalidInput(
                "expected an [ANALOG-VIDEO] field".into(),
            ));
        };
        let index = field.field_index();
        if self.drive {
            self.held.push_back(field);
            return self.record_held(out, ctx, false);
        }
        let machine = self.machine.as_mut().expect("configured");
        for f in machine.push(field, &ctx.seeder)? {
            out.push(0, Signal::AnalogVideo(f));
        }
        // Nothing wired in: the deck records silence, a block per field.
        if !self.audio_in
            && let Some(audio) = &mut self.audio
        {
            for b in audio.push(index, &[], &ctx.seeder)? {
                out.push(1, Signal::AnalogAudio(b));
            }
        }
        Ok(())
    }

    fn finish(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        // The sound first: what it plays out reaches the last fields' AFM tones.
        if let Some(audio) = &mut self.audio {
            let blocks = audio.finish(&ctx.seeder)?;
            if self.audio_out {
                for b in blocks {
                    out.push(1, Signal::AnalogAudio(b));
                }
            }
        }
        self.record_held(out, ctx, true)?;
        let machine = self.machine.as_mut().expect("configured");
        for f in machine.finish(&ctx.seeder)? {
            out.push(0, Signal::AnalogVideo(f));
        }
        Ok(())
    }
}

impl DeckModule {
    /// Hands the sound's new Hi-Fi drives to the decks, then records the held fields the
    /// sound now reaches on every generation (`all`: every one, at the end).
    fn record_held(
        &mut self,
        out: &mut Outputs,
        ctx: &Context,
        all: bool,
    ) -> Result<(), ModuleError> {
        if !self.drive {
            return Ok(());
        }
        let machine = self.machine.as_mut().expect("configured");
        if let Some(audio) = &mut self.audio {
            let fs = f64::from(audio.format().clock.sample_rate);
            for d in audio.take_drives() {
                machine.drive(d.generation, fs, d.lead, &d.modulation);
            }
        }
        while let Some(field) = self.held.front() {
            if !all && !machine.drive_covers(field) {
                break;
            }
            let field = self.held.pop_front().expect("a field");
            for f in machine.push(field, &ctx.seeder)? {
                out.push(0, Signal::AnalogVideo(f));
            }
        }
        Ok(())
    }
}

/// The speed (U-matic's band) and the deck's class are the key modes; the dubbing settings
/// apply to copies; the typical ranges of real tapes and decks.
pub(crate) fn hints(p: &mut [ParamSpec]) {
    // U-matic has a band instead of a speed.
    let speed = if p.iter().any(|s| s.id == "band") {
        "band"
    } else {
        "speed"
    };
    hint(p, &[speed, "tier", "generations"], |s| s.key());
    hint(p, &["dub_link", "dub_tbc"], |s| {
        s.only_when(When::Above("generations", 1.0))
    });
    hint(p, &["dropouts"], |s| s.typical(0.1, 20.0));
    hint(p, &["dropout_length"], |s| s.typical(3.0, 60.0));
    hint(p, &["edge_damage"], |s| s.typical(0.0, 3.0));
    hint(p, &["noise"], |s| s.special(0.0, "none").typical(0.5, 2.0));
    hint(p, &["crosstalk"], |s| {
        s.special(0.0, "none").typical(0.5, 1.5)
    });
    hint(p, &["tracking"], |s| s.typical(-0.3, 0.3));
    hint(p, &["jitter"], |s| s.typical(5.0, 100.0));
    hint(p, &["wow"], |s| s.typical(0.2, 5.0));
    hint(p, &["switch_skew"], |s| s.typical(-5.0, 5.0));
    hint(p, &["tension"], |s| s.typical(-3.0, 3.0));
    hint(p, &["head_wear"], |s| s.typical(0.0, 0.5));
    hint(p, &["clog"], |s| s.typical(0.0, 0.1));
    hint(p, &["chroma_delay"], |s| s.typical(0.0, 200.0));
    if p.iter().any(|s| s.id == "audio_track") {
        hint(p, &["audio_nr"], |s| {
            s.only_when(When::Is("audio_track", &["stereo"]))
        });
    }
    if p.iter().any(|s| s.id == "audio_flutter") {
        hint(p, &["audio_flutter"], |s| s.typical(0.05, 1.0));
        hint(p, &["audio_azimuth"], |s| {
            s.special(0.0, "none").typical(0.0, 10.0)
        });
    }
    if p.iter().any(|s| s.id == "audio_alc") {
        hint(p, &["audio_level"], |s| {
            s.only_when(When::Is("audio_alc", &["false"]))
                .typical(-6.0, 6.0)
        });
        hint(
            p,
            &["audio_alc_attack", "audio_alc_release", "audio_alc_target"],
            |s| s.only_when(When::Is("audio_alc", &["true"])),
        );
        hint(p, &["audio_alc_attack"], |s| s.typical(2.0, 50.0));
        hint(p, &["audio_alc_release"], |s| s.typical(0.5, 5.0));
        hint(p, &["audio_alc_target"], |s| s.typical(-8.0, -2.0));
    }
    // VHS, S-VHS and Betamax record the AFM only on a Hi-Fi deck.
    if p.iter().any(|s| s.id == "hifi") {
        hint(p, &["afm", "audio_output"], |s| {
            s.only_when(When::Is("hifi", &["true"]))
        });
    }
    guide(p);
}

/// The damage parameters' guide: what each looks like, its cause, and what some values look
/// like (on a 576i or 480i picture through an ADC; a TV shows the same).
fn guide(p: &mut [ParamSpec]) {
    hint(p, &["dropouts"], |s| {
        s.looks_like(
            "Short horizontal streaks, white or black, flashing up for one field at a random \
             place. The deck's dropout compensator fills those it detects with the line above, \
             so many show as a short step in the picture instead.",
        )
        .cause(
            "Specks of oxide missing from the tape (shed, scratched off or never coated) and \
             dirt between tape and head: the head loses contact and the FM signal drops out.",
        )
        .guide(&[
            (0.5, "a streak every couple of seconds: a good tape"),
            (2.0, "a few a second: a used tape"),
            (10.0, "one every few frames: a worn tape"),
            (50.0, "two in most frames: a badly shedding tape"),
            (200.0, "several streaks in every frame"),
        ])
    });
    hint(p, &["dropout_length"], |s| {
        s.looks_like(
            "How long the dropouts' streaks are, from specks to bands across several lines.",
        )
        .cause("The size of the flaw: a speck of dust, a scratch, a patch of shed oxide.")
        .guide(&[
            (3.0, "specks"),
            (15.0, "dashes, a quarter of the picture's width"),
            (50.0, "streaks the width of the picture"),
            (200.0, "bands over several lines"),
        ])
    });
    hint(p, &["edge_damage"], |s| {
        s.looks_like(
            "Dropouts crowding into the top and bottom few lines of the picture, mostly in the \
             overscan a TV hides.",
        )
        .cause(
            "The tape's edges wear first: creased, stretched or chewed by a deck's transport, \
             and rubbed by its guides.",
        )
        .guide(&[
            (0.5, "a few more at the edges"),
            (2.0, "the top and bottom lines flicker with streaks"),
            (5.0, "a chewed edge: streaks in every field there"),
            (15.0, "the edges a band of streaks"),
        ])
    });
    hint(p, &["noise"], |s| {
        s.looks_like(
            "Grain over the whole picture, moving from field to field, with coloured blotches \
             in flat areas.",
        )
        .cause(
            "The tape's own noise (its oxide's grain) and the playback head and amplifier's: \
             cheap or old tape is noisier, premium grades quieter.",
        )
        .guide(&[
            (0.5, "a premium tape: cleaner than usual"),
            (1.0, "the format's own grain (more at the slower speeds)"),
            (2.0, "a little grainier"),
            (4.0, "visibly grainy, colour blotches in flat areas"),
            (8.0, "heavy grain, blotchy colour, noisy blacks"),
        ])
    });
    hint(p, &["crosstalk"], |s| {
        s.looks_like(
            "A faint mix of the neighbouring track's picture into this one. The neighbour holds \
             the next lines, so on a still or slow picture it hardly shows; it shows on motion \
             and fine detail, and as colour from the other field where the deck's comb can't \
             cancel it.",
        )
        .cause(
            "The head also reads the neighbouring tracks, which the slower speeds record \
             narrower than the head; the heads' azimuth rejects it well at high frequencies, \
             less at low ones.",
        )
        .guide(&[
            (0.5, "less than the format's"),
            (1.0, "the format's own: invisible on a still picture"),
            (2.0, "still hard to see: faint, on motion"),
            (4.0, "a faint mix of lines on moving detail"),
        ])
    });
    // The Hi-Fi / AFM decks.
    if p.iter().any(|s| s.id == "afm") {
        hint(p, &["afm"], |s| {
            s.looks_like(
                "A very fine pattern in the luma, about as strong as the tape's grain at most, \
                 so it hides in it. In the sound: below 1, more hiss, and it mutes sooner off \
                 track.",
            )
            .cause(
                "The FM sound's carriers sit at 1.3–1.8 MHz, below the luma carrier: on the \
                 picture's own track (Beta, 8 mm) or recorded deep under it by their own heads \
                 (VHS Hi-Fi). What the filters leave of them beats with the luma carrier; a \
                 weaker carrier leaves the sound noisier.",
            )
            .guide(&[
                (1.0, "the format's own: invisible"),
                (2.0, "still invisible"),
                (4.0, "hidden in the grain on a still picture"),
            ])
        });
    }
    // 8 mm only.
    if p.iter().any(|s| s.id == "atf") {
        hint(p, &["atf"], |s| {
            s.looks_like(
                "Nothing to speak of: at most a trace of fine diagonal colour stripes, far \
                 below the tape's colour noise.",
            )
            .cause(
                "The tracking pilots are recorded on the same track as the picture, below the \
                 colour-under; the playback chroma band-pass takes them out before the colour \
                 is converted up, and what it leaves comes out as colour.",
            )
            .guide(&[
                (1.0, "the format's own: invisible"),
                (2.0, "still invisible"),
                (4.0, "invisible on a still picture"),
            ])
        });
    }
    hint(p, &["tracking"], |s| {
        s.looks_like(
            "The picture gets noisier as the heads run off their tracks; past halfway, streaks \
             of noise and then a band of snow appear where they read the neighbouring track \
             instead.",
        )
        .cause(
            "A tape recorded on another deck, whose tracks lie a little differently, or the \
             tracking control set wrong; the deck's auto-tracking finds the best spot, not a \
             perfect one.",
        )
        .guide(&[
            (
                0.3,
                "no visible change: FM holds the picture until most of the signal is gone",
            ),
            (0.7, "a little noisier"),
            (0.85, "grainy, streaks in the dark areas"),
            (0.9, "snow and torn lines, the colour gone"),
        ])
    });
    hint(p, &["tracking_slant"], |s| {
        s.typical(0.0, 0.3)
            .looks_like(
                "The tracking error is worse at the top or the bottom of the picture: that edge \
                 gets noisy, or grows a band of noise, before the rest.",
            )
            .cause(
                "A tape recorded on a deck whose head drum or tape guides are set a little \
                 differently: its tracks are slanted against the playing deck's path.",
            )
            .guide(&[
                (0.3, "no visible change on its own"),
                (
                    0.6,
                    "on its own, still none: it adds to the tracking error, most at the bottom",
                ),
                (0.9, "the colour fading at the bottom"),
                (1.0, "the bottom of the picture washed out and torn"),
            ])
    });
    hint(p, &["jitter"], |s| {
        s.looks_like(
            "Vertical edges go ragged: each line sits a little left or right of the next, so \
             verticals shimmer. A TBC takes it out. The colour-under chroma keeps part of it as \
             hue error, so strong jitter streaks the colour from line to line.",
        )
        .cause(
            "The head drum's speed wobbling from line to line (its motor and bearings), and \
             the tape's slip-stick over the drum.",
        )
        .guide(&[
            (10.0, "straight verticals: a good deck"),
            (25.0, "a faint shimmer on verticals: an ordinary deck"),
            (
                100.0,
                "ragged verticals, thin streaks of wrong colour from line to line (more on NTSC: \
                 PAL's delay line hides most)",
            ),
            (
                300.0,
                "verticals frayed by several pixels, the colour in streaks of wrong hue",
            ),
        ])
    });
    hint(p, &["wow"], |s| {
        s.looks_like(
            "The picture's timing wanders slowly (a few times a second): on a TV the lines \
             follow it, so it mostly shows as a gentle sway or bend; a TBC takes it out.",
        )
        .cause(
            "The tape's speed varying: the capstan and its servo hunting, a worn pinch roller, \
             a stretched or sticky tape.",
        )
        .guide(&[
            (0.5, "invisible: a good transport"),
            (1.0, "an ordinary deck: hardly visible"),
            (5.0, "a slow sway of the picture's edges"),
            (20.0, "the picture swaying and bending sideways"),
        ])
    });
    hint(p, &["switch_skew"], |s| {
        s.looks_like(
            "At the bottom of the picture, where the heads change, the lines jump sideways and \
             the TV pulls them back over the next lines: a hook or tear at the bottom edge \
             (usually in the overscan).",
        )
        .cause(
            "The two heads' timing differs a little (their positions on the drum, the tape's \
             tension): every field's last lines come from the other head than the rest.",
        )
        .guide(&[
            (-5.0, "the last few lines pulled left"),
            (1.0, "an ordinary deck: the last line or two ragged"),
            (3.0, "the last few lines pulled right"),
            (10.0, "the last few lines torn to the right"),
        ])
    });
    hint(p, &["switch_transient"], |s| {
        s.typical(0.1, 1.0)
            .looks_like(
                "A short burst of noise on the line where the heads change, near the bottom.",
            )
            .cause(
                "The playback switching from one head to the other: for a moment neither \
                 reads the tape cleanly.",
            )
            .guide(&[
                (0.3, "a speck in the overscan: an ordinary deck"),
                (2.0, "a noisy dash at the bottom"),
                (5.0, "a noisy line at the bottom"),
            ])
    });
    hint(p, &["tension"], |s| {
        s.looks_like(
            "The timing drifts along each field and jumps back at its start: verticals lean, \
             and bend sharply at the top of the picture (flagging) where a TV catches up.",
        )
        .cause(
            "The tape's tension differing from the recording's (a worn tension band, a \
             stretched tape, another deck): the tracks are read longer or shorter than written.",
        )
        .guide(&[
            (1.0, "a slight lean"),
            (3.0, "the top of the picture bends a little"),
            (8.0, "a clear bend at the top"),
            (20.0, "the top quarter bent hard sideways"),
        ])
    });
    hint(p, &["head_wear"], |s| {
        s.looks_like(
            "The picture gets softer and noisier: the heads lose the high frequencies, the \
             fine detail and the FM carrier's top.",
        )
        .cause(
            "Thousands of hours of tape running over the heads wear their tips down, widening \
             the gap and the spacing to the tape.",
        )
        .guide(&[
            (0.1, "no visible change"),
            (0.3, "hardly visible: a well-used deck"),
            (0.6, "slightly grainier and softer"),
            (1.0, "grainy and soft"),
        ])
    });
    hint(p, &["clog"], |s| {
        s.looks_like(
            "Bursts of about half a second in which one head reads almost nothing: every other \
             field is snow and the colour drops out, so the picture flickers in black and white \
             behind a veil of noisy streaks, then clears.",
        )
        .cause(
            "Oxide shed from the tape building up on a head (old or cheap tapes, a dirty deck); \
             it comes and goes, and a head-cleaning tape clears it.",
        )
        .guide(&[
            (0.01, "a snowy burst about once a minute"),
            (0.05, "about every 10 s"),
            (0.1, "about every 5 s"),
            (0.3, "every couple of seconds: snowy a third of the time"),
            (0.7, "mostly snowy, with clear moments"),
        ])
    });
    if !p.iter().any(|s| s.id == "audio_alc") {
        return;
    }
    hint(p, &["audio_alc"], |s| {
        s.looks_like(
            "Every source comes off the tape at about the same loudness, but squashed: the \
             level pumps down on each loud sound and the background breathes back up behind \
             it, and in pauses the hiss and the source's own noise rise until something louder \
             comes along.",
        )
        .cause(
            "The consumer decks had no record level control: a peak-reading ALC turned the \
             level down quickly when the sound got loud and let it back up slowly when it got \
             quiet, so a hot source never overloaded the tape.",
        )
    });
    hint(p, &["audio_level"], |s| {
        s.looks_like(
            "Set too hot, the loud passages turn dull and gritty as the tape saturates (the top \
             end goes first, then the peaks distort); set too low, the hiss sits close under \
             the programme.",
        )
        .cause(
            "A manual record level: the operator set it by the deck's meters, and a source much \
             hotter or quieter than line-up wasn't always caught.",
        )
        .guide(&[
            (-12.0, "far too low: hiss over quiet passages"),
            (-6.0, "a little low: a touch more hiss"),
            (0.0, "line-up: peaks well under the tape's maximum"),
            (6.0, "hot: loud peaks start to saturate"),
            (12.0, "far too hot: dull, distorted peaks"),
        ])
    });
}

#[cfg(test)]
mod tests {
    use super::super::vhs::TYPE_ID;
    use super::*;
    use mrvs_core::module::{Category, ParamValue, Registry};

    #[test]
    fn parameters_map_to_the_spec() {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        assert_eq!(r.get(TYPE_ID).unwrap().category, Category::Format);
        let p = r.params_for(TYPE_ID, None, &[]).unwrap();
        assert_eq!(
            spec(Family::Vhs, &p),
            Spec {
                family: Family::Vhs,
                yc_deck: false,
                tape: Tape::Standard,
                speed: "sp".into(),
                svideo_out: false,
                hypothetical: false,
                hq: false,
                beta: BetaRecording::default(),
                band: UmaticBand::Low,
                umatic_deck: None,
                settings: DeckSettings {
                    condition: typical(Family::Vhs),
                    chroma_delay_s: CHROMA_DELAY_NS * 1e-9,
                    ..DeckSettings::default()
                },
                deck: Tier::Consumer.deck(),
                dub: DubSpec::default(),
                audio: AudioSpec {
                    linear: Some((
                        Layout::Mono,
                        AudioCondition {
                            flutter: 0.003,
                            azimuth_arcmin: 0.0,
                            edge_flaws_per_m: 2.0 * AUDIO_DROPOUT_SHARE / AUDIO_DROPOUT_REF_M_S,
                            edge_damage: 0.0,
                            nr: true,
                            record_level_db: 0.0,
                            alc: Some(AlcSettings::TYPICAL),
                        },
                    )),
                    hifi: None,
                    output: AudioOutput::HiFi,
                },
            }
        );
        let e = |s: &str| ParamValue::Enum(s.into());
        let p = r
            .params_for(
                TYPE_ID,
                None,
                &[
                    ("speed", e("ep")),
                    ("output", e("svideo")),
                    ("hypothetical", ParamValue::Bool(true)),
                    ("comb", ParamValue::Bool(false)),
                    ("noise", ParamValue::Float(0.5)),
                    ("crosstalk", ParamValue::Float(2.0)),
                    ("tier", e("pro")),
                    ("tbc", e("line")),
                    ("nr", e("off")),
                    ("picture", e("edit")),
                    ("tracking", ParamValue::Float(0.4)),
                    ("generations", ParamValue::Int(3)),
                    ("dub_link", e("svideo")),
                    ("dub_tbc", e("full")),
                    ("hq", ParamValue::Bool(true)),
                    ("chroma_delay", ParamValue::Float(-50.0)),
                    ("audio_track", e("stereo")),
                    ("audio_nr", ParamValue::Bool(false)),
                    ("audio_flutter", ParamValue::Float(0.5)),
                    ("audio_azimuth", ParamValue::Float(4.0)),
                    ("audio_alc", ParamValue::Bool(false)),
                    ("audio_level", ParamValue::Float(3.0)),
                    ("hifi", ParamValue::Bool(true)),
                    ("audio_output", e("mix")),
                ],
            )
            .unwrap();
        assert_eq!(
            spec(Family::Vhs, &p),
            Spec {
                family: Family::Vhs,
                yc_deck: false,
                tape: Tape::Standard,
                speed: "ep".into(),
                svideo_out: true,
                hypothetical: true,
                hq: true,
                beta: BetaRecording::default(),
                band: UmaticBand::Low,
                umatic_deck: None,
                settings: DeckSettings {
                    comb: false,
                    noise: 0.5,
                    crosstalk: 2.0,
                    condition: Condition {
                        tracking: 0.4,
                        ..typical(Family::Vhs)
                    },
                    tbc: TbcMode::Line,
                    cnr: true,
                    chroma_delay_s: -50.0 * 1e-9,
                    rf_multiplier: RF_MULTIPLIER,
                    afm: 1.0,
                    atf: 1.0,
                },
                deck: DeckSpec {
                    tbc: TbcMode::Line,
                    luma_nr: 0.0,
                    ynr: true,
                    picture: Picture::Edit,
                    ..Tier::Pro.deck()
                },
                dub: DubSpec {
                    generations: 3,
                    link: DubLink::SVideo,
                    tbc: TbcMode::Full,
                },
                audio: AudioSpec {
                    linear: Some((
                        Layout::Stereo,
                        AudioCondition {
                            flutter: 0.005,
                            azimuth_arcmin: 4.0,
                            edge_flaws_per_m: 2.0 * AUDIO_DROPOUT_SHARE / AUDIO_DROPOUT_REF_M_S,
                            edge_damage: 0.0,
                            nr: false,
                            record_level_db: 3.0,
                            alc: None,
                        },
                    )),
                    hifi: Some(HiFiSpec {
                        stereo: false,
                        condition: HiFiCondition {
                            tracking: 0.4,
                            record_level_db: 3.0,
                            alc: None,
                            ..HiFiCondition::from_video(&typical(Family::Vhs))
                        },
                    }),
                    output: AudioOutput::Mix,
                },
            }
        );
        // An S-VHS deck playing VHS: its classes, HQ's CNR and YNR as the tier gives them.
        let p = r
            .params_for(
                TYPE_ID,
                None,
                &[("deck", e("svhs")), ("tier", e("prosumer"))],
            )
            .unwrap();
        let s = spec(Family::Vhs, &p);
        assert!(s.yc_deck && !s.hq && s.settings.cnr);
        assert_eq!(s.deck, Tier::Prosumer.yc_deck());
        assert_eq!(s.settings.tbc, TbcMode::Line);
    }
    #[test]
    fn each_family_records_its_sound_on_its_tracks() {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        // (family, module, linear track, Hi-Fi by default, stereo AFM, has the switch)
        let cases = [
            (Family::Vhs, "format.vhs", true, false, false, true),
            (Family::Svhs, "format.svhs", true, true, false, true),
            (Family::Betamax, "format.betamax", true, false, false, true),
            (Family::EdBeta, "format.ed_beta", true, true, false, true),
            (Family::Video8, "format.video8", false, true, false, false),
            (Family::Hi8, "format.hi8", false, true, true, false),
            (Family::Umatic, "format.umatic", true, false, false, false),
        ];
        for (family, id, linear, hifi, stereo, switch) in cases {
            let p = r.params_for(id, None, &[]).unwrap();
            let s = spec(family, &p);
            assert_eq!(s.audio.linear.is_some(), linear, "{id}");
            assert_eq!(s.audio.hifi.is_some(), hifi, "{id}");
            assert_eq!(
                s.audio.hifi.as_ref().is_some_and(|h| h.stereo),
                stereo,
                "{id}"
            );
            let names: Vec<&str> = r.get(id).unwrap().params.iter().map(|s| s.id).collect();
            assert_eq!(names.contains(&"audio_output"), switch, "{id}");
            assert!(names.contains(&"audio_alc"), "{id}");
            let m = factory(family, &p).unwrap();
            assert_eq!(m.ports().inputs.len(), 2, "{id}: the audio input");
            assert_eq!(m.ports().outputs.len(), 2, "{id}: the audio output");
        }
        // The Hi-Fi decks share the video's mechanics and take the AFM level.
        let p = r
            .params_for(
                "format.vhs",
                None,
                &[
                    ("hifi", ParamValue::Bool(true)),
                    ("tracking", ParamValue::Float(0.3)),
                    ("afm", ParamValue::Float(0.5)),
                ],
            )
            .unwrap();
        let h = spec(Family::Vhs, &p).audio.hifi.unwrap().condition;
        assert_eq!((h.tracking, h.afm_level), (0.3, 0.5));
        assert_eq!(h.alc, Some(AlcSettings::TYPICAL));
    }
}
