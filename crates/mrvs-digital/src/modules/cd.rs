//! What `format.vcd` and `format.svcd` share: the CD and its damage (scratches, rot, CIRC), the
//! encoder's effort, the player's output and its behaviour on read errors, the disc's simple-mode scale and
//! presets, and the module around the MPEG engine playing from the disc.

use std::sync::Arc;

use mrvs_core::module::{
    Context, EnumOption, Flow, Macro, Module, ModuleError, Outputs, ParamSpec, ParamValue, Params,
    PortSpec, Ports, Preset, Unit, When, hint, levels, row,
};
use mrvs_core::signal::{FrameFormat, Signal, SignalFormat, SignalKind};
use mrvs_video::modules::opt;
use mrvs_video::modules::settings::{advanced, boolean, choice, float, integer};

use super::dvd::emit;
use crate::dvd::disc::CD;
use crate::dvd::layout::PackFormat;
use crate::dvd::{Condition, Direction, DiscMedium};
use crate::mpeg::{Effort, MpegEngine, MpegSpec, OnError, PlayerOutput};

pub(crate) const ENCODERS: &[EnumOption] = &[
    opt("authoring", "Authoring (careful, as a pressed disc's)"),
    opt(
        "realtime",
        "Real-time (a capture card's or a quick conversion's)",
    ),
];

const DIRECTIONS: &[EnumOption] = &[
    opt("radial", "Radial (wiped from the centre out)"),
    opt("random", "Any way (handling marks)"),
    opt("circular", "Along the track (wiped round the disc)"),
];

const PLAYERS: &[EnumOption] = &[
    opt(
        "tv",
        "TV (480i / 576i at 720 samples, as a player sends it; film through 2:3)",
    ),
    opt(
        "decoded",
        "As decoded (a computer's player: the disc's own raster; film at 23.976)",
    ),
];

pub(crate) const ON_ERROR: &[EnumOption] = &[
    opt(
        "skip",
        "Skip: decode what was read; blocks smear until the next I-picture",
    ),
    opt(
        "freeze",
        "Freeze: hold the last good picture until a clean I-picture",
    ),
];

pub(crate) const RECORDING: &str = "Recording";
pub(crate) const ENCODING: &str = "Encoding";
const DISC: &str = "Disc";
pub(crate) const PLAYER: &str = "Player";

/// The encoding parameters both discs have: two passes, GOP, B-pictures, closed GOPs and the
/// encoder. `gop_help` names the auto GOP.
pub(crate) fn encoding_params(gop_help: &'static str) -> Vec<ParamSpec> {
    vec![
        boolean(
            "two_pass",
            "Two passes",
            "Analyse the whole programme first, then encode it. The converted frames are kept \
             in a temporary file and the output comes at the end.",
            ENCODING,
            false,
        ),
        integer(
            "gop",
            "GOP length",
            gop_help,
            ENCODING,
            (0, 18, Unit::None),
            0,
        ),
        integer(
            "b_frames",
            "B-pictures",
            "B-pictures between references (M − 1); pressed discs usually have two.",
            ENCODING,
            (0, 3, Unit::None),
            2,
        ),
        advanced(boolean(
            "closed_gops",
            "Closed GOPs",
            "Each GOP decodes on its own (needed at entry points).",
            ENCODING,
            true,
        )),
        advanced(choice(
            "encoder",
            "Encoder",
            "How hard the encoder works: an authoring encoder's careful decisions, or a \
             real-time one's, which block sooner.",
            ENCODING,
            ENCODERS,
            "authoring",
        )),
    ]
}

/// The disc's parameters, and the player's output and behaviour on read errors.
pub(crate) fn disc_params() -> Vec<ParamSpec> {
    vec![
        integer(
            "scratches",
            "Scratches",
            "Scratches on the read side deep enough to disturb the laser, over the whole disc. \
             A CD's laser spot is wider at the surface than a DVD's (0.8 mm), and CIRC, all \
             the correction a (Super) Video CD's sectors have, fills only 2.4 mm of erased \
             track in each 17.6 mm: scratches a DVD shrugs off break the disc up once enough \
             of them cross the track close together.",
            DISC,
            (0, 200, Unit::None),
            3,
        ),
        choice(
            "direction",
            "Scratch direction",
            "Which way the scratches run across the track.",
            DISC,
            DIRECTIONS,
            "radial",
        ),
        advanced(float(
            "scratch_width",
            "Scratch width",
            "The median scratch's width.",
            DISC,
            (0.01, 3.0, Unit::Millimetres),
            0.2,
        )),
        float(
            "rot",
            "Disc rot",
            "Spots where the reflective layer has gone, more towards the rim.",
            DISC,
            (0.0, 1.0, Unit::None),
            0.0,
        ),
        advanced(boolean(
            "ecc",
            "Error correction",
            "The drive's CIRC error correction, which fills up to 2.4 mm of erased track within \
             each 17.6 mm it interleaves (Mode 2 Form 2 sectors have no second layer). Off, \
             any erased sector is lost.",
            DISC,
            true,
        )),
        advanced(float(
            "position",
            "Position on disc",
            "Where the track starts, as a share of the disc from the centre: rot is worse \
             towards the rim.",
            DISC,
            (0.0, 100.0, Unit::Percent),
            0.0,
        )),
        choice(
            "player",
            "Player output",
            "What the player sends out. A disc player scales the picture to a TV's full raster \
             (720 samples a line) and sends it interlaced: a Video CD's SIF lines each go to \
             both fields, so its lines show doubled, and film goes through 2:3 pulldown. A \
             computer's player shows the pictures as decoded.",
            PLAYER,
            PLAYERS,
            "tv",
        ),
        choice(
            "on_error",
            "On read errors",
            "What the player does with pictures it couldn't read whole.",
            PLAYER,
            ON_ERROR,
            "skip",
        ),
    ]
}

const DISC_MACRO: &[&str] = &["scratches", "scratch_width", "rot"];

/// Simple mode's disc scale: the disc's wear, 0 mint to 7 ruined, in the value guides' words.
/// Level 1 is the default. A CD breaks up sooner than a DVD, so its levels have fewer
/// scratches for the same words (from the share of GOPs broken over 20 discs, two minutes from
/// the start).
pub(crate) fn disc_macro() -> Macro {
    Macro {
        id: "disc",
        name: "Disc condition",
        description: "The disc's wear: its scratches, how wide they are, and rot.",
        levels: levels([
            ("Mint", "No scratches."),
            ("Handled", "A handled disc: nothing visible."),
            (
                "Used",
                "Light scratches, all corrected: still nothing visible.",
            ),
            ("Scratched", "The odd breakup, on some discs."),
            ("Rental", "A rental disc: breakups now and then."),
            ("Worn", "Frequent breakups, more towards the end."),
            ("Damaged", "A disc that breaks up much of the time."),
            ("Ruined", "Breaking up nearly all the time."),
        ]),
        params: DISC_MACRO,
        values: |p, level| {
            const ROWS: [[f64; 3]; 8] = [
                [0.0, 0.2, 0.0],
                [3.0, 0.2, 0.0],
                [8.0, 0.2, 0.0],
                [12.0, 0.3, 0.05],
                [15.0, 0.3, 0.05],
                [20.0, 0.3, 0.1],
                [25.0, 0.35, 0.1],
                [40.0, 0.5, 0.2],
            ];
            row(p, DISC_MACRO, &ROWS[level])
        },
    }
}

/// The disc's presets, setting only its damage so they combine with the encoding's.
pub(crate) fn disc_presets() -> Vec<Preset> {
    let f = ParamValue::Float;
    let e = |id: &str| ParamValue::Enum(id.into());
    let disc = |id, name, description, scratches: i64, direction: &str, width, rot| Preset {
        id,
        name,
        description,
        values: vec![
            ("scratches", ParamValue::Int(scratches)),
            ("direction", e(direction)),
            ("scratch_width", f(width)),
            ("rot", f(rot)),
        ],
    };
    vec![
        disc(
            "pristine",
            "Pristine disc",
            "A new disc without a mark: it plays perfectly.",
            0,
            "radial",
            0.2,
            0.0,
        ),
        disc(
            "played",
            "Played disc (a few fine scratches, all corrected)",
            "A disc that has been handled: a few fine scratches CIRC corrects completely.",
            3,
            "radial",
            0.2,
            0.0,
        ),
        disc(
            "rental",
            "Rental disc (scratches every way)",
            "A rental disc handled by many: scratches in every direction; on many discs, \
             stretches that break up into blocks or freeze.",
            15,
            "random",
            0.3,
            0.0,
        ),
        disc(
            "scratched",
            "Badly scratched (wiped round and round)",
            "A disc wiped in circles: scratches along the track, which CIRC can't spread out, \
             so whole stretches break up.",
            10,
            "circular",
            0.3,
            0.0,
        ),
        disc(
            "rotting",
            "Disc rot",
            "An old disc whose reflective layer is corroding: breakups throughout, growing \
             towards the edge (the end of the disc).",
            3,
            "radial",
            0.2,
            0.8,
        ),
    ]
}

/// What the shared parameters ask for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CdSettings {
    /// 0: auto.
    pub gop: u32,
    pub b_frames: u32,
    pub closed: bool,
    pub two_pass: bool,
    pub effort: Effort,
    pub player: PlayerOutput,
    pub on_error: OnError,
    pub disc: Condition,
    /// Where the track starts, 0 … 1 of the disc.
    pub position: f64,
}

pub(crate) fn cd_settings(params: &Params) -> CdSettings {
    CdSettings {
        gop: params.i64("gop") as u32,
        b_frames: params.i64("b_frames") as u32,
        closed: params.bool("closed_gops"),
        two_pass: params.bool("two_pass"),
        effort: match params.enum_id("encoder") {
            "realtime" => Effort::Realtime,
            _ => Effort::Authoring,
        },
        player: match params.enum_id("player") {
            "decoded" => PlayerOutput::Progressive,
            _ => PlayerOutput::Tv,
        },
        on_error: match params.enum_id("on_error") {
            "freeze" => OnError::Freeze,
            _ => OnError::Skip,
        },
        disc: Condition {
            scratches: params.i64("scratches") as u32,
            direction: match params.enum_id("direction") {
                "random" => Direction::Random,
                "circular" => Direction::Circular,
                _ => Direction::Radial,
            },
            width_mm: params.f64("scratch_width"),
            rot: params.f64("rot"),
            ecc: params.bool("ecc"),
        },
        position: params.f64("position") / 100.0,
    }
}

/// The engine's spec for an input.
pub(crate) type SpecFn = Box<dyn Fn(&FrameFormat) -> Result<MpegSpec, ModuleError> + Send>;

/// A (Super) Video CD and its player: the MPEG engine from `spec`, playing from a CD laid out
/// in `pack`.
pub(crate) struct CdModule {
    pub name: &'static str,
    pub spec: SpecFn,
    pub pack: &'static PackFormat,
    pub disc: Condition,
    pub position: f64,
    pub engine: Option<MpegEngine>,
    /// Whether the engine plays back from the disc yet (it needs the seeder).
    pub disc_in: bool,
}

impl CdModule {
    pub fn new(
        name: &'static str,
        pack: &'static PackFormat,
        settings: &CdSettings,
        spec: impl Fn(&FrameFormat) -> Result<MpegSpec, ModuleError> + Send + 'static,
    ) -> CdModule {
        CdModule {
            name,
            spec: Box::new(spec),
            pack,
            disc: settings.disc,
            position: settings.position,
            engine: None,
            disc_in: false,
        }
    }

    /// The engine, playing from the disc.
    fn engine(&mut self, ctx: &Context) -> &mut MpegEngine {
        let engine = self.engine.as_mut().expect("configured");
        if !self.disc_in {
            let time_base = engine.stream().time_base;
            engine.set_medium(Box::new(DiscMedium::on(
                &CD,
                self.pack,
                self.disc,
                self.position,
                time_base,
                &ctx.seeder,
            )));
            self.disc_in = true;
        }
        engine
    }
}

impl Module for CdModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("video", SignalKind::DigitalVideo)],
            outputs: vec![
                PortSpec::new("video", SignalKind::DigitalVideo),
                PortSpec::new("mpg", SignalKind::RawVideo),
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
        let spec = (self.spec)(input)?;
        let engine = MpegEngine::new(*input, &spec, None)?;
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
        let engine = self.engine(ctx);
        let Signal::DigitalVideo(frame) = Arc::unwrap_or_clone(input) else {
            return Err(ModuleError::InvalidInput(
                "expected a [DIGITAL-VIDEO] frame".into(),
            ));
        };
        emit(engine.push(frame)?, out);
        Ok(())
    }

    fn finish(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        let engine = self.engine(ctx);
        emit(engine.finish()?, out);
        Ok(())
    }

    fn drain(&mut self, out: &mut Outputs, ctx: &Context) -> Result<Flow, ModuleError> {
        let engine = self.engine(ctx);
        Ok(match engine.drain()? {
            Some(played) => {
                emit(played, out);
                Flow::Continue
            }
            None => Flow::Done,
        })
    }
}

/// The disc's hints and guide: what each parameter looks like, its cause, and what some values
/// look like (each with the others at their defaults, over a two-minute title at the disc's
/// start).
pub(crate) fn disc_hints(p: &mut [ParamSpec]) {
    hint(p, &["direction", "scratch_width"], |s| {
        s.only_when(When::Above("scratches", 0.0))
    });
    hint(p, &["scratches"], |s| s.typical(0.0, 30.0));
    hint(p, &["scratches"], |s| {
        s.looks_like(
            "Nothing while CIRC keeps up; past it, a moment of blocks: part of a picture lost, \
             then smeared or stuck (or the picture freezing) until the next I-picture, about \
             half a second later. Scratches that beat it do so at every turn they cross \
             together, so the breakups then come for minutes at a time; a title whose first \
             I-picture is lost starts blank.",
        )
        .cause(
            "Handling: fingers, cases, tables and wiping. Each crossing of the track costs a \
             scratch's width and half the laser spot; CIRC fills 2.4 mm of that in each \
             17.6 mm of track, so a few scratches crossing close together beat it.",
        )
        .guide(&[
            (3.0, "a handled disc: nothing visible"),
            (15.0, "across the track, still nothing"),
            (
                30.0,
                "some discs break up for minutes at a time, others still play",
            ),
            (60.0, "breaking up nearly all the time"),
        ])
    });
    hint(p, &["direction"], |s| {
        s.looks_like(
            "Across the track (radial), a few scratches are never seen; along it, two or three \
             break the picture up.",
        )
        .cause(
            "How the disc was wiped or handled: from the centre out (as the makers advise), \
             any way, or round and round.",
        )
    });
    hint(p, &["scratch_width"], |s| {
        s.typical(0.05, 0.5)
            .looks_like(
                "Wider scratches lose more track each turn: hairlines are corrected, a deep \
                 scratch or a gouge breaks the picture up for long stretches.",
            )
            .cause("What made them: a fingernail, grit under the disc, a key.")
            .guide(&[
                (0.05, "hairlines: always corrected"),
                (0.5, "still corrected"),
                (1.0, "deep scratches: now and then long stretches break up"),
                (2.5, "gouges: long stretches break up on many discs"),
            ])
    });
    hint(p, &["rot"], |s| {
        s.typical(0.0, 0.3)
            .looks_like(
                "Breakups that grow towards the end of the disc (its rim), where the reflective \
                 layer has gone in spots. A CD shows them sooner than a DVD: CIRC can't fill a \
                 3 mm spot.",
            )
            .cause(
                "The disc's lacquer failing with age, heat or a bad pressing (or a CD-R's dye \
                 fading): the aluminium corrodes from the edge in.",
            )
            .guide(&[
                (0.02, "an early sign: the odd breakup, more near the rim"),
                (0.1, "near the rim, breakups a few times a minute"),
                (0.3, "near the rim, a breakup every few seconds"),
                (1.0, "near the rim, broken up a third of the time"),
            ])
    });
    hint(p, &["ecc"], |s| {
        s.looks_like("Off, every scratch and spot shows as a breakup.")
            .cause(
                "The drive's CIRC, which fills up to 2.4 mm of lost track in each 17.6 mm it \
                 interleaves; turning it off shows how much it hides.",
            )
    });
    hint(p, &["position"], |s| {
        s.looks_like("Where on the disc the track plays from: rot is worse towards the rim.")
            .cause(
                "A disc is read from the centre out, so the end of a film (or the second disc's \
                 worth of it on the first) lies near the rim.",
            )
            .guide(&[
                (0.0, "the start of the disc: the least rot"),
                (50.0, "halfway out"),
                (90.0, "near the rim: the most rot"),
            ])
    });
    hint(p, &["on_error"], |s| {
        s.looks_like(
            "What a damaged picture looks like: decoded through the damage (wrong or stuck \
             blocks smearing with motion until the next I-picture), or the last good picture \
             frozen.",
        )
        .cause("Players differ: most decode through, some hold the last good picture.")
    });
}
