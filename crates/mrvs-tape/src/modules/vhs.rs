//! `format.vhs`: a VHS deck recording its input and playing it back (SPEC §2.4), around the
//! colour-under engine and the shared deck ([`crate::deck`]): the tape's condition, the deck's
//! tier, VHS HQ, VHS on an S-VHS deck, and generations of dubbing; NTSC, PAL, PAL-M, PAL-N and
//! MESECAM. The same implementation serves `format.svhs` ([`super::svhs`]) through [`Family`].

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, EnumOption, Macro, Module, ModuleDescriptor, ModuleError, Outputs,
    ParamSpec, ParamValue, Params, PortSpec, Ports, Preset, Setup, Unit, When, hint, levels, row,
};
use mrvs_core::signal::{AnalogFormat, Signal, SignalForm, SignalFormat, SignalKind};
use mrvs_core::standards::{ColorSystem, LineStandard};
use mrvs_video::decode::Separation;
use mrvs_video::modules::opt;
use mrvs_video::modules::settings::{advanced, boolean, choice, float, integer};
use mrvs_video::tbc::TbcMode;

use crate::colour_under::{ColourUnderFormat, Condition, DeckSettings, RF_MULTIPLIER};
use crate::deck::{DeckSpec, DubSpec, Machine, NR_HIGH, NR_LOW, Picture, Tier};
use crate::formats::svhs::{SvhsTape, svhs};
use crate::formats::vhs::vhs;

pub const TYPE_ID: &str = "format.vhs";

const SPEEDS: &[EnumOption] = &[
    opt("sp", "SP (standard play)"),
    opt("lp", "LP (long play: PAL's usual long speed, rare on NTSC)"),
    opt("ep", "EP / SLP (extended play, NTSC only)"),
];

/// The format family a deck module records: VHS (`format.vhs`) or S-VHS (`format.svhs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Vhs,
    Svhs,
}

impl Family {
    pub fn name(self) -> &'static str {
        match self {
            Family::Vhs => "VHS",
            Family::Svhs => "S-VHS",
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

const SVHS_OUTPUTS: &[EnumOption] = &[
    opt("composite", "Composite"),
    opt("svideo", "S-Video (S-VHS decks' main output)"),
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

const DECKS: &[EnumOption] = &[
    opt("vhs", "VHS deck"),
    opt("svhs", "S-VHS deck (in VHS mode)"),
];

const TAPES: &[EnumOption] = &[
    opt("svhs", "S-VHS tape"),
    opt(
        "vhs",
        "VHS tape (S-VHS ET: noisier, more dropouts, lower white clip)",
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

const SVHS_LINKS: &[EnumOption] = &[opt("composite", "Composite"), opt("svideo", "S-Video")];

/// The module's defaults for the tape's condition: a used tape on a decent deck. S-VHS decks
/// were the better-built ones, and S-VHS's sharper verticals show jitter more: its transport
/// defaults are the transport scale's "Good deck" level (VHS's are "Ordinary").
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
        Family::Vhs => vhs,
        Family::Svhs => Condition {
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
    let d = DeckSettings::default();
    let t = typical(family);
    let svhs = family == Family::Svhs;
    let mut p = vec![
        choice(
            "speed",
            "Tape speed",
            "Slower speeds pack narrower tracks: more noise and more crosstalk from the \
             neighbouring tracks.",
            TAPE,
            SPEEDS,
            "sp",
        ),
        choice(
            "tape_type",
            "Tape type",
            "S-VHS tape, or ordinary VHS tape (S-VHS ET): ET is noisier, its white clip is lower, \
             and it has twice the dropouts set below.",
            TAPE,
            TAPES,
            "svhs",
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
             multiple of the dropout rate.",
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
            "Scales what the head picks up from the neighbouring tracks (0: none).",
            TAPE,
            (0.0, 4.0, Unit::None),
            d.crosstalk,
        )),
        float(
            "tracking",
            "Tracking error",
            "How far the heads run off their tracks, in track widths: noise grows, and near 1 a \
             band of noise crosses the picture.",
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
            "A VHS deck, or an S-VHS deck playing the VHS tape: an S-VHS deck has an S-Video \
             output and link, and takes the S-VHS deck class's Y/C split and noise reduction.",
            DECK,
            DECKS,
            "vhs",
        ),
        choice(
            "tier",
            "Deck",
            if svhs {
                "The deck's class, which sets its Y/C split, DOC, TBC and noise reduction."
            } else {
                "The deck's class, which sets its Y/C split, DOC, TBC and noise reduction (an \
                 S-VHS deck's classes as on format.svhs)."
            },
            DECK,
            if svhs { SVHS_TIERS } else { TIERS },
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
            if svhs { SVHS_OUTPUTS } else { OUTPUTS },
            if svhs { "svideo" } else { "composite" },
        ),
        boolean(
            "hypothetical",
            "Hypothetical",
            if svhs {
                "Allows what real S-VHS never did: EP on PAL, and colour systems S-VHS didn't \
                 record (PAL-60, NTSC-4.43 and the like)."
            } else {
                "Allows what real VHS never did: EP on PAL, an S-Video output or link on a VHS \
                 deck, and colour systems VHS didn't record (PAL-60, NTSC-4.43 and the like)."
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
            if svhs { SVHS_LINKS } else { LINKS },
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
    // VHS has HQ and the deck format; S-VHS the tape type.
    let only = |id: &str| match id {
        "tape_type" => svhs,
        "hq" | "deck" => !svhs,
        _ => true,
    };
    p.retain(|s| only(s.id));
    p
}

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "VHS",
        category: Category::Format,
        description: "A VHS deck (IEC 60774) recording its input and playing it back: luma \
                      FM-modulated with level-dependent emphasis, chroma heterodyned down to \
                      the colour-under carrier with the 90°-per-line phase shift, the tape's \
                      head losses, track crosstalk, noise and dropouts, the transport's timing \
                      errors, tracking, head wear and clogging, and playback through the \
                      crosstalk-cancelling comb, DOC, TBC and noise reduction by deck class. \
                      SP, LP and EP on NTSC and PAL-M (525) and PAL, PAL-N and MESECAM (625), \
                      the HQ option, up to 10 generations.",
        params: {
            let mut p = params(Family::Vhs);
            hints(&mut p);
            p
        },
        presets: presets(),
        macros: macros(),
        factory: |p| factory(Family::Vhs, p),
    }
}

/// Simple mode's scales (#142): the tape, the transport and the heads, 0 pristine to 7
/// ruined, in the value guides' words. Level 2, 2 and 0 are the defaults.
pub(crate) fn macros() -> Vec<Macro> {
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
            description: "The deck's mechanics: jitter, wow and flutter, head-switch skew, tape \
                          tension and tracking.",
            levels: levels([
                (
                    "Studio",
                    "A broadcast transport: straight verticals, a steady picture.",
                ),
                (
                    "Good deck",
                    "A good deck: straight verticals, no visible sway.",
                ),
                (
                    "Ordinary",
                    "An ordinary deck: a faint shimmer on verticals, the last line ragged.",
                ),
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
            params: TRANSPORT_MACRO,
            values: |p, level| {
                const ROWS: [[f64; 6]; 8] = [
                    [5.0, 0.2, 0.3, 0.0, 0.0, 0.0],
                    [10.0, 0.5, 0.5, 0.0, 0.0, 0.0],
                    [25.0, 1.0, 1.0, 0.0, 0.0, 0.0],
                    [40.0, 2.0, 2.0, 1.0, 0.3, 0.1],
                    [60.0, 4.0, 3.0, 2.0, 0.5, 0.2],
                    [80.0, 7.0, 5.0, 4.0, 0.7, 0.3],
                    [100.0, 12.0, 8.0, 8.0, 0.75, 0.35],
                    [200.0, 20.0, 12.0, 15.0, 0.8, 0.4],
                ];
                row(p, TRANSPORT_MACRO, &ROWS[level])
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
const HEADS_MACRO: &[&str] = &["head_wear", "clog", "crosstalk"];

fn presets() -> Vec<Preset> {
    let f = ParamValue::Float;
    let e = |id: &str| ParamValue::Enum(id.into());
    vec![
        Preset {
            id: "studio_sp",
            name: "Fresh SP tape on a professional deck",
            description: "A new tape recorded and played at SP on an edit deck with a TBC: about as good as VHS gets.",
            values: vec![
                ("speed", e("sp")),
                ("tier", e("pro")),
                ("dropouts", f(0.2)),
                ("jitter", f(10.0)),
                ("wow", f(0.3)),
                ("switch_skew", f(0.3)),
                ("chroma_delay", f(0.0)),
            ],
        },
        Preset {
            id: "home_sp",
            name: "Home recording, SP",
            description: "An off-air recording at SP on an ordinary home deck: soft, a little noisy, the odd dropout.",
            values: vec![("speed", e("sp")), ("tier", e("consumer"))],
        },
        Preset {
            id: "home_ep",
            name: "Home recording, EP (NTSC)",
            description: "A six-hour EP recording on a home deck: noisier and softer, with more crosstalk and dropouts.",
            values: vec![
                ("speed", e("ep")),
                ("tier", e("consumer")),
                ("dropouts", f(4.0)),
            ],
        },
        Preset {
            id: "hq_sp",
            name: "VHS HQ deck, SP",
            description: "An SP recording on a better HQ deck: crisper edges and less noise than a plain deck.",
            values: vec![
                ("speed", e("sp")),
                ("tier", e("prosumer")),
                ("hq", ParamValue::Bool(true)),
            ],
        },
        Preset {
            id: "rental",
            name: "Rental tape (a duplicate, played many times)",
            description: "A high-street rental: a duplicated copy, played many times on many decks: dropouts, damaged edges, worn heads and a slightly off tracking.",
            values: vec![
                ("speed", e("sp")),
                ("tier", e("consumer")),
                ("generations", ParamValue::Int(2)),
                ("dropouts", f(10.0)),
                ("edge_damage", f(2.0)),
                ("head_wear", f(0.3)),
                ("tracking", f(0.1)),
                ("tracking_slant", f(0.2)),
            ],
        },
        Preset {
            id: "worn_ep",
            name: "Worn EP copy (NTSC)",
            description: "A copy of an EP recording, worn from use: dropouts everywhere, wobbly verticals, bent top and noisy tracking.",
            values: vec![
                ("speed", e("ep")),
                ("tier", e("consumer")),
                ("generations", ParamValue::Int(2)),
                ("dropouts", f(40.0)),
                ("dropout_length", f(20.0)),
                ("edge_damage", f(4.0)),
                ("head_wear", f(0.5)),
                ("tracking", f(0.1)),
                ("tracking_slant", f(0.3)),
                ("jitter", f(40.0)),
                ("wow", f(3.0)),
                ("switch_skew", f(3.0)),
                ("tension", f(2.0)),
            ],
        },
        Preset {
            id: "nth_generation",
            name: "Fifth-generation copy",
            description: "A copy of a copy of a copy, each over composite on a home deck: smeared colour, soft and noisy.",
            values: vec![
                ("speed", e("sp")),
                ("tier", e("consumer")),
                ("generations", ParamValue::Int(5)),
                ("dub_link", e("composite")),
            ],
        },
        Preset {
            id: "clogged_head",
            name: "Clogging head",
            description: "A deck with a dirty head: every ten seconds or so, for half a second, \
                          every other field turns to snow.",
            values: vec![
                ("speed", e("sp")),
                ("tier", e("consumer")),
                ("clog", f(0.05)),
            ],
        },
        Preset {
            id: "bad_tracking",
            name: "Bad tracking",
            description: "A tape recorded on another deck, the tracking off: the colour fading \
                          down the picture and a band of noise across the bottom.",
            values: vec![
                ("speed", e("sp")),
                ("tier", e("consumer")),
                ("tracking", f(0.7)),
                ("tracking_slant", f(0.3)),
            ],
        },
        Preset {
            id: "stretched_tape",
            name: "Stretched tape",
            description: "A tape stretched by a jam or heat: the picture sways and wobbles, its \
                          top bends and the head switch tears at the bottom.",
            values: vec![
                ("speed", e("sp")),
                ("tier", e("consumer")),
                ("wow", f(8.0)),
                ("jitter", f(80.0)),
                ("tension", f(5.0)),
                ("switch_skew", f(4.0)),
            ],
        },
        Preset {
            id: "played_to_death",
            name: "Played to death",
            description: "A tape played hundreds of times on tired decks: shedding oxide, chewed \
                          edges, worn heads, crosstalk, noise and off tracking.",
            values: vec![
                ("speed", e("sp")),
                ("tier", e("consumer")),
                ("dropouts", f(40.0)),
                ("dropout_length", f(25.0)),
                ("edge_damage", f(5.0)),
                ("noise", f(1.5)),
                ("crosstalk", f(1.5)),
                ("head_wear", f(0.6)),
                ("tracking", f(0.25)),
                ("tracking_slant", f(0.2)),
                ("jitter", f(50.0)),
                ("wow", f(2.0)),
            ],
        },
        Preset {
            id: "camcorder",
            name: "Camcorder tape",
            description: "A home camcorder's recording (VHS or VHS-C) played on a home deck: the \
                          camcorder's small transport leaves more wobble and a bigger \
                          head-switch skew.",
            values: vec![
                ("speed", e("sp")),
                ("tier", e("consumer")),
                ("dropouts", f(3.0)),
                ("jitter", f(45.0)),
                ("wow", f(2.5)),
                ("switch_skew", f(2.5)),
            ],
        },
        Preset {
            id: "svhs_deck",
            name: "VHS tape on an S-VHS deck",
            description: "An SP recording played on a JVC-style S-VHS editing deck: comb Y/C, \
                          line TBC, digital noise reduction, out over S-Video.",
            values: vec![
                ("speed", e("sp")),
                ("deck", e("svhs")),
                ("tier", e("prosumer")),
                ("output", e("svideo")),
            ],
        },
    ]
}

/// What the module's parameters describe.
#[derive(Debug, Clone, PartialEq)]
pub struct VhsSpec {
    pub family: Family,
    /// Whether the deck is an S-VHS deck (always on `format.svhs`): S-Video out and link, and
    /// the S-VHS deck classes.
    pub svhs_deck: bool,
    /// The tape `format.svhs` records on.
    pub tape: SvhsTape,
    pub speed: String,
    pub svideo_out: bool,
    pub hypothetical: bool,
    /// VHS HQ: the format's raised white clip and detail enhancer, and the deck's YNR and CNR.
    pub hq: bool,
    pub settings: DeckSettings,
    pub deck: DeckSpec,
    pub dub: DubSpec,
}

fn tbc_mode(id: &str) -> TbcMode {
    match id {
        "line" => TbcMode::Line,
        "full" => TbcMode::Full,
        _ => TbcMode::None,
    }
}

pub fn spec(family: Family, params: &Params) -> VhsSpec {
    let tier = match params.enum_id("tier") {
        "prosumer" => Tier::Prosumer,
        "pro" => Tier::Pro,
        _ => Tier::Consumer,
    };
    let (svhs_deck, tape, hq) = match family {
        Family::Vhs => (
            params.enum_id("deck") == "svhs",
            SvhsTape::Svhs,
            params.bool("hq"),
        ),
        Family::Svhs => (
            true,
            if params.enum_id("tape_type") == "vhs" {
                SvhsTape::Et
            } else {
                SvhsTape::Svhs
            },
            false,
        ),
    };
    let mut deck = if svhs_deck {
        tier.svhs_deck()
    } else {
        tier.deck()
    };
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
    // ET's VHS tape sheds more at S-VHS's shorter wavelengths.
    let dropout_scale = if tape == SvhsTape::Et { 2.0 } else { 1.0 };
    VhsSpec {
        family,
        svhs_deck,
        tape,
        speed: params.enum_id("speed").to_owned(),
        svideo_out: params.enum_id("output") == "svideo",
        hypothetical: params.bool("hypothetical"),
        hq,
        settings: DeckSettings {
            comb: params.bool("comb"),
            noise: params.f64("noise"),
            crosstalk: params.f64("crosstalk"),
            condition: Condition {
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
            },
            tbc: deck.tbc,
            cnr: deck.ynr,
            chroma_delay_s: params.f64("chroma_delay") * 1e-9,
            ..DeckSettings::default()
        },
        deck,
        dub: DubSpec {
            generations: params.i64("generations").clamp(1, 10) as u32,
            link: if params.enum_id("dub_link") == "svideo" {
                SignalForm::SVideo
            } else {
                SignalForm::Composite
            },
            tbc: tbc_mode(params.enum_id("dub_tbc")),
        },
    }
}

pub(crate) fn factory(family: Family, params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(VhsModule {
        spec: spec(family, params),
        machine: None,
    }))
}

/// The colour systems real VHS and S-VHS recorded here (SECAM as MESECAM, on PAL decks).
fn real_system(system: Option<ColorSystem>) -> bool {
    matches!(
        system,
        Some(
            ColorSystem::NtscM
                | ColorSystem::NtscJ
                | ColorSystem::Pal
                | ColorSystem::PalM
                | ColorSystem::PalN
                | ColorSystem::Secam
                | ColorSystem::Mono525
                | ColorSystem::Mono625
        )
    )
}

fn machine(input: AnalogFormat, spec: &VhsSpec) -> Result<Machine, ModuleError> {
    let refuse = |why: String| Err(ModuleError::InvalidInput(why));
    let name = spec.family.name();
    if !matches!(input.form, SignalForm::Composite | SignalForm::SVideo) {
        return refuse(format!(
            "{name} records composite or S-Video, not {:?} (encode it first)",
            input.form
        ));
    }
    if !real_system(input.color_system) && !spec.hypothetical {
        return refuse(format!(
            "{name} recorded NTSC, PAL, PAL-M, PAL-N, SECAM (MESECAM) and B/W here, not {:?} \
             (set hypothetical to allow it)",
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
        Family::Svhs => svhs(lines, input.color_system, spec.tape),
    };
    let Some(format) = format else {
        return refuse(format!(
            "{name} records standard definition, not {:?}",
            input.line_standard
        ));
    };
    let speed = speed_of(&format, spec)?;
    // The recording's format has S-Video (S-VHS), or an S-VHS deck plays it.
    let svideo = format.svideo_out || spec.svhs_deck || spec.hypothetical;
    if spec.svideo_out && !svideo {
        return refuse(
            "VHS decks had no S-Video output (set deck to S-VHS, or hypothetical, to allow it)"
                .into(),
        );
    }
    if spec.dub.generations > 1 && spec.dub.link == SignalForm::SVideo && !svideo {
        return refuse(
            "VHS decks had no S-Video link to dub over (set deck to S-VHS, or hypothetical, to \
             allow it)"
                .into(),
        );
    }
    let output = if spec.svideo_out {
        SignalForm::SVideo
    } else {
        SignalForm::Composite
    };
    Ok(Machine::new(
        input,
        &format,
        speed,
        &spec.settings,
        &spec.deck,
        &spec.dub,
        output,
    )?)
}

fn speed_of<'a>(
    format: &'a ColourUnderFormat,
    spec: &VhsSpec,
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

struct VhsModule {
    spec: VhsSpec,
    machine: Option<Machine>,
}

impl Module for VhsModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::AnalogVideo)],
            outputs: vec![PortSpec::new("out", SignalKind::AnalogVideo)],
        }
    }

    fn setup(&mut self, setup: &Setup) {
        self.spec.settings.rf_multiplier = setup.quality.multiplier(RF_MULTIPLIER);
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::AnalogVideo(input)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "one [ANALOG-VIDEO] input (composite or S-Video)".into(),
            ));
        };
        let m = machine(*input, &self.spec)?;
        let output = m.format();
        self.machine = Some(m);
        Ok(vec![SignalFormat::AnalogVideo(output)])
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        let machine = self.machine.as_mut().expect("configured");
        let Signal::AnalogVideo(field) = Arc::unwrap_or_clone(input) else {
            return Err(ModuleError::InvalidInput(
                "expected an [ANALOG-VIDEO] field".into(),
            ));
        };
        for f in machine.push(field, &ctx.seeder)? {
            out.push(0, Signal::AnalogVideo(f));
        }
        Ok(())
    }

    fn finish(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        let machine = self.machine.as_mut().expect("configured");
        for f in machine.finish(&ctx.seeder)? {
            out.push(0, Signal::AnalogVideo(f));
        }
        Ok(())
    }
}

/// The speed and the deck's class are the key modes; the dubbing settings apply to copies; the
/// typical ranges of real tapes and decks.
pub(crate) fn hints(p: &mut [ParamSpec]) {
    hint(p, &["speed", "tier", "generations"], |s| s.key());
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
            (1.0, "the format's own grain (more on LP and EP)"),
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
            "The head also reads the neighbouring tracks, which LP and EP record narrower than \
             the head; the heads' azimuth rejects it well at high frequencies, less at low ones.",
        )
        .guide(&[
            (0.5, "less than the format's"),
            (1.0, "the format's own: invisible on a still picture"),
            (2.0, "still hard to see: faint, on motion"),
            (4.0, "a faint mix of lines on moving detail"),
        ])
    });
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::module::Registry;

    #[test]
    fn parameters_map_to_the_spec() {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        assert_eq!(r.get(TYPE_ID).unwrap().category, Category::Format);
        let p = r.params_for(TYPE_ID, None, &[]).unwrap();
        assert_eq!(
            spec(Family::Vhs, &p),
            VhsSpec {
                family: Family::Vhs,
                svhs_deck: false,
                tape: SvhsTape::Svhs,
                speed: "sp".into(),
                svideo_out: false,
                hypothetical: false,
                hq: false,
                settings: DeckSettings {
                    condition: typical(Family::Vhs),
                    chroma_delay_s: CHROMA_DELAY_NS * 1e-9,
                    ..DeckSettings::default()
                },
                deck: Tier::Consumer.deck(),
                dub: DubSpec::default(),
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
                ],
            )
            .unwrap();
        assert_eq!(
            spec(Family::Vhs, &p),
            VhsSpec {
                family: Family::Vhs,
                svhs_deck: false,
                tape: SvhsTape::Svhs,
                speed: "ep".into(),
                svideo_out: true,
                hypothetical: true,
                hq: true,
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
                    link: SignalForm::SVideo,
                    tbc: TbcMode::Full,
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
        assert!(s.svhs_deck && !s.hq && s.settings.cnr);
        assert_eq!(s.deck, Tier::Prosumer.svhs_deck());
        assert_eq!(s.settings.tbc, TbcMode::Line);
    }
}
