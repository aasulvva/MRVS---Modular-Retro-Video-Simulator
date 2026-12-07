//! The DV decks (SPEC §2.4), around the DV engine ([`crate::dv`]): the recording, the tape's
//! errors and the deck's concealment.
//! - `format.minidv` and `format.digital8`: consumer DV25. Digital8 records the same bitstream
//!   as miniDV on Hi8/Video8 tape, and adds a preset for an old Video8 tape.
//! - `format.dvcam`: Sony's professional DV25, on wider tracks.
//! - `format.dvcpro`, `format.dvcpro50` and `format.dvcpro_hd`: Panasonic's DVCPRO (25 Mbit/s
//!   4:1:1), DVCPRO50 (50 Mbit/s 4:2:2) and DVCPRO HD (100 Mbit/s, anamorphic 1080i or 720p).
//!
//! They share their settings; the professional formats default to a cleaner tape.

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, EnumOption, Macro, Module, ModuleDescriptor, ModuleError, Outputs,
    ParamSpec, ParamValue, Params, PortSpec, Ports, Preset, Unit, When, hint, levels, row,
};
use mrvs_core::signal::{Signal, SignalFormat, SignalKind};
use mrvs_video::modules::opt;
use mrvs_video::modules::settings::{advanced, boolean, choice, float};

use crate::dv::conceal::{Concealment, DeckSpec, TotalLoss};
use crate::dv::tape::{SECTOR_BLOCKS, TapeSpec};
use crate::dv::{Aspect, DvEngine, DvSpec, Played};
use crate::formats::dv25::{DvKind, DvSystem, HdRaster};

pub const MINIDV: &str = "format.minidv";
pub const DIGITAL8: &str = "format.digital8";
pub const DVCAM: &str = "format.dvcam";
pub const DVCPRO: &str = "format.dvcpro";
pub const DVCPRO50: &str = "format.dvcpro50";
pub const DVCPRO_HD: &str = "format.dvcpro_hd";

const AUTO_STANDARD: EnumOption = opt("auto", "Auto (625/50 for 25 and 50 Hz input, else 525/60)");
const DV25_STANDARDS: &[EnumOption] = &[
    AUTO_STANDARD,
    opt("525", "525/60 (720×480, 4:1:1)"),
    opt("625", "625/50 (720×576, 4:2:0)"),
];
const DVCPRO_STANDARDS: &[EnumOption] = &[
    AUTO_STANDARD,
    opt("525", "525/60 (720×480, 4:1:1)"),
    opt("625", "625/50 (720×576, 4:1:1)"),
];
const DVCPRO50_STANDARDS: &[EnumOption] = &[
    AUTO_STANDARD,
    opt("525", "525/60 (720×480, 4:2:2)"),
    opt("625", "625/50 (720×576, 4:2:2)"),
];

const HD_STANDARDS: &[EnumOption] = &[
    opt("auto", "Auto (50 Hz for 25 and 50 Hz input, else 59.94 Hz)"),
    opt("59.94", "59.94 Hz (1080i 1280×1080, 720p 960×720)"),
    opt("50", "50 Hz (1080i 1440×1080, 720p 960×720)"),
];

/// The line systems, with the sampling each bitstream uses on them.
fn standards(kind: DvKind) -> &'static [EnumOption] {
    match kind {
        DvKind::Dv25 => DV25_STANDARDS,
        DvKind::Dvcpro25 => DVCPRO_STANDARDS,
        DvKind::Dvcpro50 => DVCPRO50_STANDARDS,
        DvKind::DvcproHd(_) => HD_STANDARDS,
    }
}

const HD_RASTERS: &[EnumOption] = &[
    opt(
        "auto",
        "Auto (720p for progressive input at 50 Hz or more, else 1080i)",
    ),
    opt("1080i", "1080i (1280×1080 or 1440×1080, top field first)"),
    opt("720p", "720p (960×720)"),
];

const ASPECTS: &[EnumOption] = &[
    opt("auto", "Auto (16:9 for wide input, else 4:3)"),
    opt("4_3", "4:3"),
    opt("16_9", "16:9 (squeezed, flagged wide)"),
];

const CONCEALMENTS: &[EnumOption] = &[
    opt("previous", "Previous frame (as decks do)"),
    opt("grey", "None: errors flagged, shown as grey blocks"),
    opt("none", "None: errors flagged, decoded as they are"),
];

const TOTAL_LOSS: &[EnumOption] = &[
    opt("freeze", "Freeze the last picture"),
    opt("blue", "Blue screen"),
    opt("black", "Black screen"),
];

const RECORDING: &str = "Recording";
const TAPE: &str = "Tape";
const HEADS: &str = "Heads";
const DECK: &str = "Deck";

/// The module's default condition: a used tape, the odd error getting past the correction
/// (a few blocks every few seconds). The professional formats' wider tracks fail less: their
/// default is a burst every few seconds, mostly corrected (the Tape condition scale's level 1).
fn typical(pro: bool) -> TapeSpec {
    let (errors_per_s, burst_blocks) = if pro { (0.3, 4.0) } else { (1.0, 6.0) };
    TapeSpec {
        errors_per_s,
        burst_blocks,
        ..TapeSpec::default()
    }
}

fn params(kind: DvKind, pro: bool) -> Vec<ParamSpec> {
    let t = typical(pro);
    let mut p = vec![
        choice(
            "standard",
            "Standard",
            "The line system. Input at another raster or rate is converted to it first.",
            RECORDING,
            standards(kind),
            "auto",
        ),
        if matches!(kind, DvKind::DvcproHd(_)) {
            choice(
                "raster",
                "Raster",
                "1080 lines interlaced or 720 progressive, both recorded with fewer samples a \
                 line than they show (anamorphic) and always 16:9.",
                RECORDING,
                HD_RASTERS,
                "auto",
            )
        } else {
            choice(
                "aspect",
                "Aspect ratio",
                "The picture's shape. 16:9 is recorded anamorphically and flagged in the stream.",
                RECORDING,
                ASPECTS,
                "auto",
            )
        },
        float(
            "errors",
            "Tape errors",
            "Error bursts per second: dropouts, scratches and dirt along the tracks. Short \
             bursts are corrected; longer ones lose blocks, which the deck conceals.",
            TAPE,
            (0.0, 1000.0, Unit::None),
            t.errors_per_s,
        ),
        float(
            "burst_length",
            "Burst length",
            "The median burst, in sync blocks along a track (they vary about tenfold either \
             way). The deck corrects up to 11 lost sync blocks per track.",
            TAPE,
            (1.0, SECTOR_BLOCKS as f64, Unit::None),
            t.burst_blocks,
        ),
        float(
            "clog",
            "Head clog",
            "The share of the time a head is clogged: its tracks are lost (every other \
             track, every fourth on DVCPRO50 and HD): bands across the picture stale.",
            HEADS,
            (0.0, 1.0, Unit::None),
            t.clog,
        ),
        advanced(float(
            "clog_both",
            "Both heads",
            "The share of clogs that take both heads: the whole frame is lost.",
            HEADS,
            (0.0, 1.0, Unit::None),
            t.clog_both,
        )),
        choice(
            "concealment",
            "Concealment",
            "What the deck does with blocks it can't read.",
            DECK,
            CONCEALMENTS,
            "previous",
        ),
        choice(
            "total_loss",
            "Total loss",
            "What the deck shows when a whole frame is lost.",
            DECK,
            TOTAL_LOSS,
            "freeze",
        ),
        advanced(boolean(
            "ecc",
            "Error correction",
            "The deck's outer (C2) error correction, which fills short bursts.",
            DECK,
            t.ecc,
        )),
    ];
    hints(&mut p);
    p
}

/// Simple mode's scales (#142): the tape's errors and the heads' clogging, 0 pristine to 7
/// ruined, in the value guides' words. Level 2 (1 on the professional formats) and 0 are the
/// defaults.
fn macros() -> Vec<Macro> {
    vec![
        Macro {
            id: "tape",
            name: "Tape condition",
            description: "The tape's errors: how many, and how long their bursts are.",
            levels: levels([
                ("Pristine", "No errors."),
                (
                    "Fresh",
                    "A burst of stale squares now and then, most of them corrected.",
                ),
                (
                    "Used",
                    "A used tape: a burst of stale squares every few seconds.",
                ),
                ("Well used", "Stale squares about once a second."),
                ("Worn", "A worn tape: squares every few frames."),
                ("Poor", "Squares in most frames."),
                ("Bad", "Squares in every frame, some in large patches."),
                (
                    "Ruined",
                    "A mosaic of stale squares, the picture lagging behind itself.",
                ),
            ]),
            params: TAPE_MACRO,
            values: |p, level| {
                const ROWS: [[f64; 2]; 8] = [
                    [0.0, 3.0],
                    [0.3, 4.0],
                    [1.0, 6.0],
                    [5.0, 8.0],
                    [20.0, 10.0],
                    [60.0, 14.0],
                    [150.0, 25.0],
                    [500.0, 40.0],
                ];
                row(p, TAPE_MACRO, &ROWS[level])
            },
        },
        Macro {
            id: "heads",
            name: "Heads",
            description: "Clogging heads: how often, and how often both heads clog at once.",
            levels: levels([
                ("Clean", "Clean heads: no clogs."),
                (
                    "Dusty",
                    "A short clog every few minutes: bands across the picture go stale.",
                ),
                ("Dirty", "A clog about once a minute."),
                ("Clogging", "A clog every half minute or so."),
                (
                    "Clogged",
                    "A clog about every 10 s, now and then freezing the picture.",
                ),
                ("Badly clogged", "A clog every few seconds."),
                ("Bad", "Broken up much of the time, often frozen."),
                ("Ruined", "Broken up most of the time, frozen half of it."),
            ]),
            params: HEADS_MACRO,
            values: |p, level| {
                // Both heads only when there are clogs.
                const ROWS: [[f64; 2]; 8] = [
                    [0.0, f64::NAN],
                    [0.005, 0.1],
                    [0.01, 0.1],
                    [0.03, 0.15],
                    [0.05, 0.2],
                    [0.15, 0.3],
                    [0.3, 0.4],
                    [0.6, 0.6],
                ];
                row(p, HEADS_MACRO, &ROWS[level])
            },
        },
    ]
}

const TAPE_MACRO: &[&str] = &["errors", "burst_length"];
const HEADS_MACRO: &[&str] = &["clog", "clog_both"];

fn presets(extra: Option<Preset>) -> Vec<Preset> {
    let f = ParamValue::Float;
    let e = |id: &str| ParamValue::Enum(id.into());
    let mut presets = vec![
        Preset {
            id: "fresh",
            name: "Fresh tape, clean heads",
            description: "A new tape on a clean deck: an error now and then, all hidden by the error correction.",
            values: vec![
                ("errors", f(0.1)),
                ("burst_length", f(3.0)),
                ("clog", f(0.0)),
            ],
        },
        Preset {
            id: "used",
            name: "Used tape",
            description: "A tape that has been recorded and played a few times: the odd concealed block.",
            values: vec![
                ("errors", f(1.0)),
                ("burst_length", f(6.0)),
                ("clog", f(0.0)),
            ],
        },
        Preset {
            id: "worn",
            name: "Worn tape: frequent blocks",
            description: "A tape recorded over and over: frequent blocks, some of them visibly concealed from the last frame.",
            values: vec![
                ("errors", f(12.0)),
                ("burst_length", f(14.0)),
                ("clog", f(0.0)),
            ],
        },
        Preset {
            id: "clogged_head",
            name: "Clogging head",
            description: "Oxide building up on a head: now and then the picture breaks into blocks for a moment, sometimes freezing.",
            values: vec![
                ("errors", f(2.0)),
                ("burst_length", f(8.0)),
                ("clog", f(0.15)),
                ("clog_both", f(0.1)),
            ],
        },
        Preset {
            id: "dying",
            name: "Dying tape on a dirty deck, errors shown grey",
            description: "A shedding tape on a dirty deck, with the errors shown as grey blocks and lost frames as blue, as a deck's error display does.",
            values: vec![
                ("errors", f(60.0)),
                ("burst_length", f(30.0)),
                ("clog", f(0.3)),
                ("clog_both", f(0.4)),
                ("concealment", e("grey")),
                ("total_loss", e("blue")),
            ],
        },
    ];
    presets.extend(extra);
    presets
}

/// One DV deck's module.
fn deck(
    type_id: &'static str,
    name: &'static str,
    description: &'static str,
    kind: DvKind,
    pro: bool,
    extra: Option<Preset>,
    factory: fn(&Params) -> Result<Box<dyn Module>, ModuleError>,
) -> ModuleDescriptor {
    ModuleDescriptor {
        type_id,
        name,
        category: Category::Format,
        description,
        params: params(kind, pro),
        presets: presets(extra),
        macros: macros(),
        factory,
    }
}

/// The miniDV module.
pub fn minidv() -> ModuleDescriptor {
    deck(
        MINIDV,
        "miniDV",
        "A miniDV deck (IEC 61834, DV25) recording its input and playing it back: FFmpeg's \
         dvvideo encoder (intra-frame DCT with adaptive 2-4-8 field coding, segment-based \
         fixed-rate quantisation) at 720×480 4:1:1 or 720×576 4:2:0 with DV's line-sequential \
         chroma, 4:3 or 16:9. Outputs the decoded picture and the DIF stream (.dv). The tape \
         loses blocks in bursts along its tracks and to clogged heads; the deck corrects short \
         bursts and conceals the rest with the previous frame's macroblocks, scattered by DV's \
         shuffling.",
        DvKind::Dv25,
        false,
        None,
        |p| factory(p, DvKind::Dv25, "miniDV"),
    )
}

/// The Digital8 module.
pub fn digital8() -> ModuleDescriptor {
    deck(
        DIGITAL8,
        "Digital8",
        "A Digital8 deck: the DV25 bitstream of miniDV (IEC 61834) recorded on Hi8/Video8 tape, \
         at 720×480 4:1:1 or 720×576 4:2:0, 4:3 or 16:9, with the same tape errors, head clogs, \
         error correction and concealment. Outputs the decoded picture and the DIF stream (.dv).",
        DvKind::Dv25,
        false,
        Some(Preset {
            id: "old_video8",
            name: "Recorded on an old Video8 tape",
            description: "Digital8 recorded on a Video8 tape (as the format allowed): its thicker tracks and older oxide give more errors.",
            values: vec![
                ("errors", ParamValue::Float(6.0)),
                ("burst_length", ParamValue::Float(10.0)),
                ("clog", ParamValue::Float(0.02)),
            ],
        }),
        |p| factory(p, DvKind::Dv25, "Digital8"),
    )
}

/// The DVCAM module.
pub fn dvcam() -> ModuleDescriptor {
    deck(
        DVCAM,
        "DVCAM",
        "A DVCAM deck (Sony's professional DV): the DV25 bitstream of miniDV (IEC 61834) at \
         720×480 4:1:1 or 720×576 4:2:0, 4:3 or 16:9, on 15 µm tracks instead of miniDV's 10 \
         (the tape runs half as fast again), so a tape fails less: the default tape is cleaner. \
         The same tape errors, head clogs, error correction and concealment. Outputs the decoded \
         picture and the DIF stream (.dv).",
        DvKind::Dv25,
        true,
        None,
        |p| factory(p, DvKind::Dv25, "DVCAM"),
    )
}

/// The DVCPRO module.
pub fn dvcpro() -> ModuleDescriptor {
    deck(
        DVCPRO,
        "DVCPRO",
        "A DVCPRO deck (Panasonic, SMPTE 314M, D-7): DV at 25 Mbit/s, but 4:1:1 on both \
         systems (720×480 and 720×576: on 625 it keeps DV's vertical colour detail and halves \
         the horizontal instead), 4:3 or 16:9, on 18 µm tracks of metal-particle tape, so a tape \
         fails less: the default tape is cleaner. The same tape errors, head clogs, error \
         correction and concealment as miniDV. Outputs the decoded picture and the DIF stream \
         (.dv).",
        DvKind::Dvcpro25,
        true,
        None,
        |p| factory(p, DvKind::Dvcpro25, "DVCPRO"),
    )
}

/// The DVCPRO50 module.
pub fn dvcpro50() -> ModuleDescriptor {
    deck(
        DVCPRO50,
        "DVCPRO50",
        "A DVCPRO50 deck (Panasonic, SMPTE 314M): DV at 50 Mbit/s, 4:2:2 at 720×480 or \
         720×576, 4:3 or 16:9: two DV channels a frame, so twice DVCPRO's bits, half its \
         compression and full studio colour. The tape runs twice as fast past four heads, so a \
         clogged head loses every fourth track; otherwise the same tape errors, error \
         correction and concealment as DVCPRO. Outputs the decoded picture and the DIF stream \
         (.dv).",
        DvKind::Dvcpro50,
        true,
        None,
        |p| factory(p, DvKind::Dvcpro50, "DVCPRO50"),
    )
}

/// The DVCPRO HD module.
pub fn dvcpro_hd() -> ModuleDescriptor {
    deck(
        DVCPRO_HD,
        "DVCPRO HD",
        "A DVCPRO HD deck (Panasonic, SMPTE 370M, D-12): DV at 100 Mbit/s, 4:2:2 BT.709, the HD \
         picture subsampled horizontally before coding: 1080i as 1280×1080 (59.94 Hz) or \
         1440×1080 (50 Hz), top field first, and 720p as 960×720 (59.94 or 50 frames/s), shown \
         at 16:9. A third of 1080i59.94's and 720p's horizontal detail is gone, a quarter of \
         1080i50's: much of its look. Four DV channels a frame on 1080i, two on 720p; four \
         heads, so a clogged head loses every fourth track; otherwise the same tape errors, \
         error correction and concealment as DVCPRO. Outputs the decoded picture (at the \
         recorded width, its pixel aspect stretching it to 16:9) and the DIF stream (.dv).",
        DvKind::DvcproHd(HdRaster::I1080),
        true,
        None,
        |p| factory(p, DvKind::DvcproHd(HdRaster::I1080), "DVCPRO HD"),
    )
}

/// What the parameters ask for, recording `kind`. For DVCPRO HD, the raster parameter picks the
/// raster; on auto it is 1080i here, and the module picks it from its input.
pub fn dv_spec(kind: DvKind, params: &Params) -> DvSpec {
    let hd = matches!(kind, DvKind::DvcproHd(_));
    DvSpec {
        kind: if hd {
            DvKind::DvcproHd(match params.enum_id("raster") {
                "720p" => HdRaster::P720,
                _ => HdRaster::I1080,
            })
        } else {
            kind
        },
        system: match params.enum_id("standard") {
            "525" | "59.94" => Some(DvSystem::Sys525),
            "625" | "50" => Some(DvSystem::Sys625),
            _ => None,
        },
        aspect: if hd {
            Aspect::Wide
        } else {
            match params.enum_id("aspect") {
                "4_3" => Aspect::Standard,
                "16_9" => Aspect::Wide,
                _ => Aspect::Auto,
            }
        },
        tape: TapeSpec {
            errors_per_s: params.f64("errors"),
            burst_blocks: params.f64("burst_length"),
            clog: params.f64("clog"),
            clog_both: params.f64("clog_both"),
            ecc: params.bool("ecc"),
        },
        deck: DeckSpec {
            concealment: match params.enum_id("concealment") {
                "grey" => Concealment::Grey,
                "none" => Concealment::None,
                _ => Concealment::PreviousFrame,
            },
            total_loss: match params.enum_id("total_loss") {
                "blue" => TotalLoss::Blue,
                "black" => TotalLoss::Black,
                _ => TotalLoss::Freeze,
            },
        },
    }
}

fn factory(
    params: &Params,
    kind: DvKind,
    name: &'static str,
) -> Result<Box<dyn Module>, ModuleError> {
    let auto_raster = matches!(kind, DvKind::DvcproHd(_)) && params.enum_id("raster") == "auto";
    Ok(Box::new(DvModule {
        name,
        spec: dv_spec(kind, params),
        auto_raster,
        engine: None,
    }))
}

struct DvModule {
    name: &'static str,
    spec: DvSpec,
    /// DVCPRO HD with its raster picked from the input.
    auto_raster: bool,
    engine: Option<DvEngine>,
}

fn emit(played: Vec<Played>, out: &mut Outputs) {
    for p in played {
        out.push(0, Signal::DigitalVideo(p.frame));
        out.push(1, Signal::RawVideo(p.packet));
    }
}

impl Module for DvModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("video", SignalKind::DigitalVideo)],
            outputs: vec![
                PortSpec::new("video", SignalKind::DigitalVideo),
                PortSpec::new("dv", SignalKind::RawVideo),
            ],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::DigitalVideo(input)] = inputs else {
            return Err(ModuleError::InvalidInput(format!(
                "{} records one [DIGITAL-VIDEO] input",
                self.name
            )));
        };
        if self.auto_raster {
            self.spec.kind = DvKind::DvcproHd(HdRaster::for_input(input));
        }
        let engine = DvEngine::new(*input, &self.spec)?;
        let outputs = vec![
            SignalFormat::DigitalVideo(engine.output()),
            SignalFormat::RawVideo(engine.stream().clone()),
        ];
        self.engine = Some(engine);
        Ok(outputs)
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        let engine = self.engine.as_mut().expect("configured");
        let Signal::DigitalVideo(frame) = Arc::unwrap_or_clone(input) else {
            return Err(ModuleError::InvalidInput(
                "expected a [DIGITAL-VIDEO] frame".into(),
            ));
        };
        emit(engine.push(frame, &ctx.seeder)?, out);
        Ok(())
    }

    fn finish(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        let engine = self.engine.as_mut().expect("configured");
        emit(engine.finish(&ctx.seeder)?, out);
        Ok(())
    }
}

/// Both heads' clogs only with clogs; the standard is the key mode.
fn hints(p: &mut [ParamSpec]) {
    hint(p, &["standard"], |s| s.key());
    hint(p, &["clog_both"], |s| s.only_when(When::Above("clog", 0.0)));
    hint(p, &["errors"], |s| s.typical(0.0, 20.0));
    hint(p, &["clog"], |s| s.typical(0.0, 0.05));
    guide(p);
}

/// The damage parameters' guide: what each looks like, its cause, and what some values look
/// like.
fn guide(p: &mut [ParamSpec]) {
    hint(p, &["errors"], |s| {
        s.looks_like(
            "Nothing, until a burst is longer than the deck can correct: then a dozen or more \
             macroblocks, scattered over the picture by DV's shuffling, are concealed with the \
             previous frame's, which shows as small stale squares where things move.",
        )
        .cause(
            "Dropouts, scratches and dirt along the tape's tracks, as on any tape; the narrower \
             the tracks, the touchier: miniDV's are 10 µm, DVCAM's 15, DVCPRO's 18.",
        )
        .guide(&[
            (
                1.0,
                "a burst of stale squares every few seconds: a used tape",
            ),
            (5.0, "about one a second"),
            (20.0, "every few frames: a worn tape"),
            (100.0, "in every frame"),
            (
                500.0,
                "a mosaic of stale squares, the picture lagging behind itself",
            ),
        ])
    });
    hint(p, &["burst_length"], |s| {
        s.typical(3.0, 30.0)
            .looks_like(
                "How many errors get through: the deck corrects up to 11 lost sync blocks a \
                 track, so short bursts vanish and long ones lose a block of the picture for \
                 every sync block.",
            )
            .cause("The size of the flaw on the tape: a speck, a scratch, a crease.")
            .guide(&[
                (3.0, "almost every burst corrected"),
                (6.0, "a quarter of the bursts get through: a used tape"),
                (14.0, "most get through"),
                (
                    40.0,
                    "every one gets through, with a large patch of squares",
                ),
            ])
    });
    hint(p, &["clog"], |s| {
        s.looks_like(
            "Bursts of about half a second in which one head reads nothing: its tracks are lost \
             (every other track; every fourth on the four heads of DVCPRO50 and HD), and a track \
             holds a \
             band across the picture: those bands are concealed (stale on motion, or grey); \
             when both heads clog, the picture freezes whole.",
        )
        .cause(
            "Oxide and dirt building up on a head; DV's tiny heads clog easily, from a dirty \
             deck or tape brands with different lubricants. A cleaning tape clears it.",
        )
        .guide(&[
            (0.01, "a burst about once a minute"),
            (0.05, "about every 10 s"),
            (0.15, "every few seconds"),
            (0.5, "broken up half the time"),
        ])
    });
    hint(p, &["clog_both"], |s| {
        s.typical(0.1, 0.4)
            .looks_like(
                "Of the clogs, the share that take both heads: the whole picture freezes (or \
                 goes blue or black, per Total loss) instead of breaking into a half mosaic.",
            )
            .cause("A heavier build-up, or a deck dirty enough that both heads clog at once.")
            .guide(&[
                (0.1, "now and then a clog freezes the picture"),
                (0.5, "half the clogs freeze it"),
                (1.0, "every clog freezes it"),
            ])
    });
    hint(p, &["concealment"], |s| {
        s.looks_like(
            "What lost blocks look like: the previous frame's (invisible on a still picture, \
             stale squares on motion), grey squares, or garbage decoded as it is (squares of \
             coloured noise).",
        )
        .cause(
            "Decks always conceal from the previous frame; capture software and some decks' \
             error displays show the errors instead.",
        )
    });
    hint(p, &["total_loss"], |s| {
        s.looks_like("What a frame with nothing readable shows: the last picture frozen, blue or black.")
            .cause("Decks freeze the last picture; some camcorders and capture programs show blue or black.")
    });
    hint(p, &["ecc"], |s| {
        s.looks_like("Off, every error burst shows, however short.")
            .cause(
                "The deck's outer Reed-Solomon code (C2), which fills up to 11 lost sync blocks a \
                 track; turning it off shows how much it hides.",
            )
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
        for (id, kind, pro) in [
            (MINIDV, DvKind::Dv25, false),
            (DIGITAL8, DvKind::Dv25, false),
            (DVCAM, DvKind::Dv25, true),
            (DVCPRO, DvKind::Dvcpro25, true),
            (DVCPRO50, DvKind::Dvcpro50, true),
        ] {
            assert_eq!(r.get(id).unwrap().category, Category::Format);
            let p = r.params_for(id, None, &[]).unwrap();
            assert_eq!(
                dv_spec(kind, &p),
                DvSpec {
                    kind,
                    tape: typical(pro),
                    ..DvSpec::default()
                }
            );
            let e = |s: &str| ParamValue::Enum(s.into());
            let f = ParamValue::Float;
            let p = r
                .params_for(
                    id,
                    None,
                    &[
                        ("standard", e("625")),
                        ("aspect", e("16_9")),
                        ("errors", f(5.0)),
                        ("burst_length", f(20.0)),
                        ("clog", f(0.1)),
                        ("clog_both", f(0.5)),
                        ("ecc", ParamValue::Bool(false)),
                        ("concealment", e("grey")),
                        ("total_loss", e("blue")),
                    ],
                )
                .unwrap();
            assert_eq!(
                dv_spec(kind, &p),
                DvSpec {
                    kind,
                    system: Some(DvSystem::Sys625),
                    aspect: Aspect::Wide,
                    tape: TapeSpec {
                        errors_per_s: 5.0,
                        burst_blocks: 20.0,
                        clog: 0.1,
                        clog_both: 0.5,
                        ecc: false,
                    },
                    deck: DeckSpec {
                        concealment: Concealment::Grey,
                        total_loss: TotalLoss::Blue,
                    },
                }
            );
        }
    }

    #[test]
    fn dvcpro_hd_parameters_map_to_the_spec() {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        let e = |s: &str| ParamValue::Enum(s.into());
        let hd = DvKind::DvcproHd(HdRaster::I1080);
        let p = r.params_for(DVCPRO_HD, None, &[]).unwrap();
        assert!(p.get("aspect").is_none());
        assert_eq!(
            dv_spec(hd, &p),
            DvSpec {
                kind: hd,
                aspect: Aspect::Wide,
                tape: typical(true),
                ..DvSpec::default()
            }
        );
        for (raster, standard, kind, system) in [
            ("1080i", "50", HdRaster::I1080, DvSystem::Sys625),
            ("720p", "59.94", HdRaster::P720, DvSystem::Sys525),
        ] {
            let p = r
                .params_for(
                    DVCPRO_HD,
                    None,
                    &[("raster", e(raster)), ("standard", e(standard))],
                )
                .unwrap();
            let spec = dv_spec(hd, &p);
            assert_eq!(
                (spec.kind, spec.system),
                (DvKind::DvcproHd(kind), Some(system))
            );
        }
    }
}
