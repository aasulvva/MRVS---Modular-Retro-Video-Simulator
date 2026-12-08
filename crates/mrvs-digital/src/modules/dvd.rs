//! `format.dvd`: DVD-Video (SPEC §2.4), around the MPEG engine ([`crate::mpeg`]): MPEG-2 MP@ML
//! under the DVD-Video Book's rules ([`crate::formats::dvd`]), the encoder of a disc's maker
//! (an authoring house or a recorder), the disc's damage ([`crate::dvd`]), and the player.

use std::sync::Arc;

use mrvs_core::Rational;
use mrvs_core::module::{
    Category, Context, EnumOption, Flow, Macro, Module, ModuleDescriptor, ModuleError, Outputs,
    ParamSpec, ParamValue, Params, PortSpec, Ports, Preset, Unit, When, hint, levels, row,
};
use mrvs_core::signal::{
    CodecId, ContainerHint, FieldOrder, FrameFormat, Scan, Signal, SignalFormat, SignalKind,
};
use mrvs_video::digital::Fit;
use mrvs_video::digital::aspect::{ParConvention, aspect_of};
use mrvs_video::modules::opt;
use mrvs_video::modules::settings::{advanced, boolean, choice, float, integer};

use crate::dvd::{Condition, Direction, DiscMedium};
use crate::formats::dvd::{Coding, DvdStandard, MAX_VIDEO_BITRATE, Resolution, VBV_BITS, native};
use crate::mpeg::{
    BitrateMode, Effort, Gop, MpegEngine, MpegSpec, OnError, Played, PlayerOutput, RateControl,
};

pub const DVD: &str = "format.dvd";

const STANDARDS: &[EnumOption] = &[
    opt("auto", "Auto (625/50 for 25 and 50 Hz input, else 525/60)"),
    opt("525", "525/60 (NTSC: 480 lines, 29.97 frames/s)"),
    opt("625", "625/50 (PAL: 576 lines, 25 frames/s)"),
];

const RESOLUTIONS: &[EnumOption] = &[
    opt("720", "720 (full D1)"),
    opt("704", "704 (the nominal picture alone)"),
    opt("352", "352 (half D1, recorders' LP and EP)"),
    opt(
        "352_sif",
        "352 × 240/288 (SIF, progressive, recorders' SLP)",
    ),
];

const ASPECTS: &[EnumOption] = &[
    opt(
        "auto",
        "Auto (16:9 for wide input at 720 and 704, else 4:3)",
    ),
    opt("4_3", "4:3"),
    opt("16_9", "16:9 (anamorphic; 720 and 704 only)"),
];

const FILM: &[EnumOption] = &[
    opt(
        "auto",
        "Auto: soft 2:3 pulldown for 23.976 and 24 frames/s on 525",
    ),
    opt("off", "Off: converted to 29.97 frames/s interlaced first"),
];

const RATE_CONTROL: &[EnumOption] = &[opt("vbr", "Variable (VBR)"), opt("cbr", "Constant (CBR)")];

const ENCODERS: &[EnumOption] = &[
    opt(
        "authoring",
        "Authoring (careful, as a disc's mastering house)",
    ),
    opt("realtime", "Real-time (a DVD recorder's hardware encoder)"),
];

const PLAYERS: &[EnumOption] = &[
    opt(
        "interlaced",
        "Interlaced (480i/576i; film through 2:3 pulldown)",
    ),
    opt(
        "progressive",
        "Progressive scan (pictures as decoded; film at 23.976)",
    ),
];

const DIRECTIONS: &[EnumOption] = &[
    opt("radial", "Radial (wiped from the centre out)"),
    opt("random", "Any way (handling marks)"),
    opt("circular", "Along the track (wiped round the disc)"),
];

const ON_ERROR: &[EnumOption] = &[
    opt(
        "skip",
        "Skip: decode what was read; blocks smear until the next I-picture",
    ),
    opt(
        "freeze",
        "Freeze: hold the last good picture until a clean I-picture",
    ),
];

const RECORDING: &str = "Recording";
const ENCODING: &str = "Encoding";
const DISC: &str = "Disc";
const PLAYER: &str = "Player";

fn params() -> Vec<ParamSpec> {
    vec![
        choice(
            "standard",
            "Standard",
            "The line system. Input at another raster or rate is converted to it first.",
            RECORDING,
            STANDARDS,
            "auto",
        ),
        choice(
            "resolution",
            "Resolution",
            "The coded raster's width (and, for SIF, half the lines).",
            RECORDING,
            RESOLUTIONS,
            "720",
        ),
        choice(
            "aspect",
            "Aspect ratio",
            "The picture's shape. 16:9 is recorded anamorphically and flagged in the stream.",
            RECORDING,
            ASPECTS,
            "auto",
        ),
        choice(
            "film",
            "Film",
            "How 23.976 and 24 frames/s progressive input goes on a 525-line disc: as film \
             DVDs do it (24 pictures a second, flagged for the player's 2:3 pulldown), or \
             converted to interlaced video first.",
            RECORDING,
            FILM,
            "auto",
        ),
        choice(
            "rate_control",
            "Rate control",
            "Variable bit rate spends bits where the picture needs them, up to the maximum; \
             constant gives every second the same.",
            ENCODING,
            RATE_CONTROL,
            "vbr",
        ),
        float(
            "bitrate",
            "Bit rate",
            "The average (VBR) or constant (CBR) video bit rate. A single-layer disc holds two \
             hours at about 4.5 Mbit/s.",
            ENCODING,
            (0.5, MAX_VIDEO_BITRATE as f64 / 1e6, Unit::MbitPerSecond),
            6.0,
        ),
        float(
            "max_bitrate",
            "Maximum bit rate",
            "The peak video rate (VBR). DVD allows 9.8 Mbit/s.",
            ENCODING,
            (0.5, MAX_VIDEO_BITRATE as f64 / 1e6, Unit::MbitPerSecond),
            9.8,
        ),
        boolean(
            "two_pass",
            "Two passes",
            "Analyse the whole programme first, then encode it, as discs are mastered. The \
             converted frames are kept in a temporary file (about 0.9 GB a minute) and the \
             output comes at the end.",
            ENCODING,
            false,
        ),
        integer(
            "gop",
            "GOP length",
            "Pictures from one I-picture to the next. 0 is auto: 15 on 525, 12 on 625 and for \
             film. DVD allows 18 (525) or 15 (625), fewer for film's repeated fields.",
            ENCODING,
            (0, 18, Unit::None),
            0,
        ),
        integer(
            "b_frames",
            "B-pictures",
            "B-pictures between references (M − 1); DVDs usually have two.",
            ENCODING,
            (0, 3, Unit::None),
            2,
        ),
        advanced(boolean(
            "closed_gops",
            "Closed GOPs",
            "Each GOP decodes on its own (needed at chapter and cell boundaries).",
            ENCODING,
            true,
        )),
        advanced(choice(
            "encoder",
            "Encoder",
            "How hard the encoder works: an authoring encoder's careful decisions, or a \
             recorder's real-time ones, which block sooner at low rates.",
            ENCODING,
            ENCODERS,
            "authoring",
        )),
        integer(
            "scratches",
            "Scratches",
            "Scratches on the read side deep enough to disturb the laser, over the whole disc. \
             The drive's error correction hides each one where it crosses the track at a \
             steep angle; one along the track loses whole blocks of sectors every turn.",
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
            "The drive's RS-PC error correction, which fills up to 6.35 mm of erased track in \
             each 16-sector block. Off, any erased sector is lost.",
            DISC,
            true,
        )),
        advanced(float(
            "position",
            "Position on disc",
            "Where the title starts, as a share of the disc from the centre: rot is worse \
             towards the rim.",
            DISC,
            (0.0, 100.0, Unit::Percent),
            0.0,
        )),
        choice(
            "on_error",
            "On read errors",
            "What the player does with pictures it couldn't read whole.",
            PLAYER,
            ON_ERROR,
            "skip",
        ),
        choice(
            "player",
            "Output",
            "What the player outputs.",
            PLAYER,
            PLAYERS,
            "interlaced",
        ),
    ]
}

/// Simple mode's scale (#142): the disc's wear, 0 mint to 7 ruined, in the value guides'
/// words. Level 1 is the default.
fn macros() -> Vec<Macro> {
    vec![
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
                ("Scratched", "The odd breakup."),
                (
                    "Rental",
                    "A rental disc: breakups now and then, the odd one near the rim.",
                ),
                ("Worn", "Frequent breakups, more towards the end."),
                ("Damaged", "A disc that skips and breaks up often."),
                (
                    "Ruined",
                    "Breaking up all the time, much of the outer disc unreadable.",
                ),
            ]),
            params: DISC_MACRO,
            values: |p, level| {
                const ROWS: [[f64; 3]; 8] = [
                    [0.0, 0.2, 0.0],
                    [3.0, 0.2, 0.0],
                    [10.0, 0.2, 0.0],
                    [25.0, 0.3, 0.05],
                    [50.0, 0.4, 0.1],
                    [80.0, 0.5, 0.2],
                    [120.0, 0.7, 0.4],
                    [180.0, 1.0, 0.7],
                ];
                row(p, DISC_MACRO, &ROWS[level])
            },
        },
        Macro {
            id: "compression",
            name: "Compression",
            description: "The video bit rate, from a recorder's best mode down to a starved \
                          disc. Levels 0, 1, 3 and 6 are the XP recorder's, a film disc's, the SP \
                          and the LP recorder's rates.",
            levels: levels([
                ("XP", "Close to the source: grain and fine detail kept."),
                (
                    "Film disc",
                    "Practically clean: grain kept, the odd soft dark scene.",
                ),
                ("Standard", "Clean on calm scenes; grain a little thinned."),
                ("SP", "Grain thinned; fast action blocks a little."),
                ("Long play", "Grain smoothed away, fine detail softer."),
                (
                    "Starved",
                    "Grain gone, flat areas smooth; moving edges ragged.",
                ),
                (
                    "LP",
                    "Blocks around moving edges, detail smeared in motion.",
                ),
                (
                    "Ruined",
                    "Blocky in motion, edges smeared and ringing; still scenes soft.",
                ),
            ]),
            params: &["bitrate"],
            values: |p, level| {
                const RATES: [f64; 8] = [9.0, 7.0, 6.0, 5.0, 4.0, 3.0, 2.5, 1.5];
                row(p, &["bitrate"], &[RATES[level]])
            },
        },
    ]
}

const DISC_MACRO: &[&str] = &["scratches", "scratch_width", "rot"];

fn presets() -> Vec<Preset> {
    let f = ParamValue::Float;
    let e = |id: &str| ParamValue::Enum(id.into());
    let b = ParamValue::Bool;
    let preset = |id,
                  name,
                  description,
                  resolution: &str,
                  mode: &str,
                  rate,
                  max,
                  two_pass,
                  encoder: &str| {
        Preset {
            id,
            name,
            description,
            values: vec![
                ("resolution", e(resolution)),
                ("rate_control", e(mode)),
                ("bitrate", f(rate)),
                ("max_bitrate", f(max)),
                ("two_pass", b(two_pass)),
                ("encoder", e(encoder)),
            ],
        }
    };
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
        preset(
            "hollywood",
            "Hollywood DVD (7 Mbit/s two-pass VBR)",
            "A commercial film disc, carefully encoded in two passes: clean, with the odd soft dark scene.",
            "720",
            "vbr",
            7.0,
            9.8,
            true,
            "authoring",
        ),
        preset(
            "xp_recorder",
            "Recorder, XP (1 hour: 9 Mbit/s)",
            "A home DVD recorder's best mode: close to the source, encoded in real time.",
            "720",
            "vbr",
            9.0,
            9.8,
            false,
            "realtime",
        ),
        preset(
            "sp_recorder",
            "Recorder, SP (2 hours: 5 Mbit/s)",
            "A home DVD recorder's standard mode: fine on calm scenes, blocks on fast action and noise.",
            "720",
            "vbr",
            5.0,
            8.0,
            false,
            "realtime",
        ),
        preset(
            "lp_recorder",
            "Recorder, LP (4 hours: 2.5 Mbit/s, half D1)",
            "A recorder's long-play mode: half the horizontal resolution, soft and blocky in motion.",
            "352",
            "vbr",
            2.5,
            5.0,
            false,
            "realtime",
        ),
        preset(
            "ep_recorder",
            "Recorder, EP (6 hours: 1.6 Mbit/s, half D1)",
            "A recorder's extended mode: soft, blocky and smeared on anything that moves.",
            "352",
            "vbr",
            1.6,
            3.5,
            false,
            "realtime",
        ),
        preset(
            "slp_recorder",
            "Recorder, SLP (8 hours: 1 Mbit/s, SIF)",
            "A recorder's longest mode: VHS-like resolution, one field only, heavy blocking.",
            "352_sif",
            "vbr",
            1.0,
            2.0,
            false,
            "realtime",
        ),
        preset(
            "budget",
            "Budget disc (3 Mbit/s CBR)",
            "A cheap pressed disc squeezed at a constant 3 Mbit/s: blocking and mosquito noise in busy scenes.",
            "720",
            "cbr",
            3.0,
            3.0,
            false,
            "realtime",
        ),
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
            "A disc that has been handled: a few fine scratches the drive corrects completely.",
            3,
            "radial",
            0.2,
            0.0,
        ),
        disc(
            "rental",
            "Rental disc (scratches every way)",
            "A rental disc handled by many: scratches in every direction, some of them breaking the picture into blocks or freezing it.",
            30,
            "random",
            0.3,
            0.0,
        ),
        disc(
            "scratched",
            "Badly scratched (wiped round and round)",
            "A disc wiped in circles: scratches along the track, which the error correction can't spread out, so whole stretches break up.",
            15,
            "circular",
            0.3,
            0.0,
        ),
        disc(
            "rotting",
            "Disc rot",
            "An old disc whose reflective layer is corroding: errors grow towards the edge (the end of the film).",
            3,
            "radial",
            0.2,
            0.8,
        ),
    ]
}

/// The DVD module.
pub fn dvd() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: DVD,
        name: "DVD-Video",
        category: Category::Format,
        description: "A DVD-Video disc and its player: FFmpeg's mpeg2video encoder under the \
                      DVD-Video Book's rules (MPEG-2 MP@ML 4:2:0 at 720, 704 or 352 × 480/576 \
                      or SIF, up to 9.8 Mbit/s through a 1.8 Mbit VBV buffer, GOPs of up to 18 \
                      or 15 pictures), 4:3 or 16:9, VBR or CBR, one or two passes, with film \
                      flagged for the player's 2:3 pulldown. Presets from a Hollywood disc to a \
                      recorder's 8-hour mode. The disc: scratches across or along the track, \
                      disc rot, the drive's error correction, and a player that decodes \
                      through damage or freezes. Outputs the player's picture and the MPEG-2 \
                      video stream (.vob or .m2v).",
        params: {
            let mut p = params();
            hints(&mut p);
            p
        },
        presets: presets(),
        macros: macros(),
        factory,
    }
}

/// What the parameters ask for, before the input is known.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DvdSettings {
    /// `None` follows the input's rate.
    pub standard: Option<DvdStandard>,
    pub resolution: Resolution,
    /// `None`: auto.
    pub wide: Option<bool>,
    pub film: bool,
    pub rate: RateControl,
    /// 0: auto.
    pub gop: u32,
    pub b_frames: u32,
    pub closed: bool,
    pub two_pass: bool,
    pub effort: Effort,
    pub player: PlayerOutput,
    pub on_error: OnError,
    pub disc: Condition,
    /// Where the title starts, 0 … 1 of the disc.
    pub position: f64,
}

pub fn settings(params: &Params) -> DvdSettings {
    let mbit = |id| (params.f64(id) * 1e6).round() as u64;
    let mode = match params.enum_id("rate_control") {
        "cbr" => BitrateMode::Cbr,
        _ => BitrateMode::Vbr,
    };
    let bitrate = mbit("bitrate");
    DvdSettings {
        standard: match params.enum_id("standard") {
            "525" => Some(DvdStandard::Ntsc),
            "625" => Some(DvdStandard::Pal),
            _ => None,
        },
        resolution: match params.enum_id("resolution") {
            "704" => Resolution::Cropped,
            "352" => Resolution::Half,
            "352_sif" => Resolution::Sif,
            _ => Resolution::Full,
        },
        wide: match params.enum_id("aspect") {
            "4_3" => Some(false),
            "16_9" => Some(true),
            _ => None,
        },
        film: params.enum_id("film") != "off",
        rate: RateControl {
            mode,
            bitrate,
            max_bitrate: match mode {
                BitrateMode::Vbr => mbit("max_bitrate").max(bitrate),
                BitrateMode::Cbr => bitrate,
            },
            vbv_bits: VBV_BITS,
        },
        gop: params.i64("gop") as u32,
        b_frames: params.i64("b_frames") as u32,
        closed: params.bool("closed_gops"),
        two_pass: params.bool("two_pass"),
        effort: match params.enum_id("encoder") {
            "realtime" => Effort::Realtime,
            _ => Effort::Authoring,
        },
        player: match params.enum_id("player") {
            "progressive" => PlayerOutput::Progressive,
            _ => PlayerOutput::Interlaced,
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

/// Whether `rate` is film's: 23.976 or 24 frames/s.
pub(crate) fn is_film_rate(rate: Rational) -> bool {
    rate == Rational::new(24000, 1001) || rate == Rational::integer(24)
}

/// The engine's spec for `input`.
pub fn mpeg_spec(s: &DvdSettings, input: &FrameFormat) -> Result<MpegSpec, ModuleError> {
    let standard = s
        .standard
        .unwrap_or_else(|| DvdStandard::for_rate(input.frame_rate));
    let wide = match s.wide {
        Some(true) if !s.resolution.allows_wide() => {
            return Err(ModuleError::InvalidInput(
                "DVD-Video allows 16:9 only at 720 and 704 samples a line".into(),
            ));
        }
        Some(w) => w,
        None => {
            s.resolution.allows_wide()
                && aspect_of(input.width, input.height, input.par, ParConvention::Itu) > 1.55
        }
    };
    let pulldown = s.film
        && standard == DvdStandard::Ntsc
        && s.resolution != Resolution::Sif
        && input.scan == Scan::Progressive
        && is_film_rate(input.frame_rate);
    let coding = match input.scan {
        _ if pulldown => Coding::Film,
        Scan::Progressive if input.frame_rate == standard.frame_rate() => Coding::Progressive,
        Scan::Progressive => Coding::Interlaced(FieldOrder::Tff),
        Scan::Interlaced(order) => Coding::Interlaced(order),
    };
    let gop = match s.gop {
        0 if pulldown => 12,
        0 => standard.usual_gop(),
        n => n,
    };
    // A GOP's worst case in fields: with pulldown, its pictures alternate 3 and 2.
    let fields = if pulldown {
        gop / 2 * 5 + gop % 2 * 3
    } else {
        gop * 2
    };
    if fields > standard.max_gop_fields() {
        return Err(ModuleError::InvalidInput(format!(
            "a GOP of {gop} pictures lasts {fields} fields; DVD-Video allows {}",
            standard.max_gop_fields()
        )));
    }
    Ok(MpegSpec {
        codec: CodecId::Mpeg2Video,
        native: native(standard, s.resolution, wide, coding),
        rate: s.rate,
        gop: Gop {
            length: gop,
            b_frames: s.b_frames,
            closed: s.closed,
        },
        two_pass: s.two_pass,
        effort: s.effort,
        pulldown,
        psf: false,
        level: None,
        player: s.player,
        on_error: s.on_error,
        video_format: Some(standard.video_format()),
        fit: Fit::Pad,
        container: ContainerHint::MpegPs,
    })
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(DvdModule {
        settings: settings(params),
        engine: None,
        disc_in: false,
    }))
}

struct DvdModule {
    settings: DvdSettings,
    engine: Option<MpegEngine>,
    /// Whether the engine plays back from the disc yet (it needs the seeder).
    disc_in: bool,
}

impl DvdModule {
    /// The engine, playing from the disc.
    fn engine(&mut self, ctx: &Context) -> &mut MpegEngine {
        let engine = self.engine.as_mut().expect("configured");
        if !self.disc_in {
            let s = &self.settings;
            let time_base = engine.stream().time_base;
            engine.set_medium(Box::new(DiscMedium::new(
                s.disc,
                s.position,
                time_base,
                &ctx.seeder,
            )));
            self.disc_in = true;
        }
        engine
    }
}

pub(crate) fn emit(played: Played, out: &mut Outputs) {
    for f in played.frames {
        out.push(0, Signal::DigitalVideo(f));
    }
    for p in played.packets {
        out.push(1, Signal::RawVideo(p));
    }
}

impl Module for DvdModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("video", SignalKind::DigitalVideo)],
            outputs: vec![
                PortSpec::new("video", SignalKind::DigitalVideo),
                PortSpec::new("vob", SignalKind::RawVideo),
            ],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::DigitalVideo(input)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "DVD records one [DIGITAL-VIDEO] input".into(),
            ));
        };
        let spec = mpeg_spec(&self.settings, input)?;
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

/// The peak rate with VBR, the scratches' shape with scratches; the standard and rate control
/// are the key modes.
fn hints(p: &mut [ParamSpec]) {
    hint(p, &["standard", "rate_control"], |s| s.key());
    hint(p, &["max_bitrate"], |s| {
        s.only_when(When::Is("rate_control", &["vbr"]))
    });
    hint(p, &["bitrate"], |s| s.typical(3.5, 9.0));
    hint(p, &["gop"], |s| {
        s.special(0.0, "auto (15 on 525, 12 on 625)")
    });
    hint(p, &["direction", "scratch_width"], |s| {
        s.only_when(When::Above("scratches", 0.0))
    });
    hint(p, &["scratches"], |s| s.typical(0.0, 50.0));
    guide(p);
}

/// The damage parameters' guide: what each looks like, its cause, and what some values look
/// like.
fn guide(p: &mut [ParamSpec]) {
    hint(p, &["scratches"], |s| {
        s.looks_like(
            "Nothing while the drive's error correction keeps up; past it, a moment of blocks: \
             part of a picture lost, then smeared or stuck (or the picture freezing) until \
             the next I-picture, about half a second later.",
        )
        .cause(
            "Handling: fingers, cases, tables and wiping. Scratches across the track (radial) \
             cost a fraction of a millimetre per turn, which the correction fills; ones along \
             it (from wiping round the disc) lose whole blocks.",
        )
        .guide(&[
            (3.0, "a handled disc: nothing visible"),
            (
                15.0,
                "across the track, still nothing; along it, the odd breakup",
            ),
            (50.0, "breakups now and then, more along the track"),
            (150.0, "a disc that skips and breaks up often"),
        ])
    });
    hint(p, &["direction"], |s| {
        s.looks_like(
            "Across the track (radial), scratches are rarely seen; along it, the same scratches \
             break the picture up often.",
        )
        .cause(
            "How the disc was wiped or handled: from the centre out (as the makers advise), \
             any way, or round and round.",
        )
    });
    hint(p, &["scratch_width"], |s| {
        s.typical(0.05, 0.5)
            .looks_like(
                "Wider scratches lose more track each turn: hairlines are corrected, gouges \
                 break the picture up.",
            )
            .cause("What made them: a fingernail, grit under the disc, a key.")
            .guide(&[
                (0.05, "hairlines: always corrected"),
                (0.2, "ordinary scratches"),
                (1.0, "deep scratches"),
                (2.5, "gouges"),
            ])
    });
    hint(p, &["rot"], |s| {
        s.typical(0.0, 0.3)
            .looks_like(
                "Breakups that grow towards the end of the disc (its rim), where the reflective \
                 layer has gone in spots; a rotten disc stops playing partway.",
            )
            .cause(
                "The disc's bond or lacquer failing with age, heat or a bad pressing: the \
                 aluminium corrodes from the edge in.",
            )
            .guide(&[
                (0.1, "an early sign: the odd breakup near the rim"),
                (0.3, "breakups towards the end"),
                (0.6, "frequent breakups, worst at the end"),
                (1.0, "much of the outer disc unreadable"),
            ])
    });
    hint(p, &["ecc"], |s| {
        s.looks_like("Off, every scratch and spot shows as a breakup.")
            .cause(
                "The drive's RS-PC product code, which fills up to 6.35 mm of lost track in each \
             32 kB block; turning it off shows how much it hides.",
            )
    });
    hint(p, &["position"], |s| {
        s.looks_like("Where on the disc the title plays from: rot is worse towards the rim.")
            .cause(
                "A disc is read from the centre out, so the end of a long film, or a later \
                 episode, lies near the rim.",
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

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::module::Registry;
    use mrvs_core::signal::{ChromaSiting, ColorModel, Colorimetry, Range, Subsampling};

    fn registry() -> Registry {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        r
    }

    fn input(width: u32, height: u32, scan: Scan, rate: Rational) -> FrameFormat {
        FrameFormat {
            width,
            height,
            color_model: ColorModel::Rgb,
            subsampling: Subsampling::S444,
            siting: ChromaSiting::Center,
            bit_depth: 8,
            range: Range::Full,
            colorimetry: Colorimetry::Bt709,
            scan,
            frame_rate: rate,
            par: Rational::integer(1),
        }
    }

    #[test]
    fn parameters_map_to_the_settings() {
        let r = registry();
        assert_eq!(r.get(DVD).unwrap().category, Category::Format);
        let s = settings(&r.params_for(DVD, None, &[]).unwrap());
        assert_eq!(
            s,
            DvdSettings {
                standard: None,
                resolution: Resolution::Full,
                wide: None,
                film: true,
                rate: RateControl {
                    mode: BitrateMode::Vbr,
                    bitrate: 6_000_000,
                    max_bitrate: 9_800_000,
                    vbv_bits: VBV_BITS,
                },
                gop: 0,
                b_frames: 2,
                closed: true,
                two_pass: false,
                effort: Effort::Authoring,
                player: PlayerOutput::Interlaced,
                on_error: OnError::Skip,
                disc: Condition {
                    scratches: 3,
                    ..Condition::default()
                },
                position: 0.0,
            }
        );
        // Damage presets leave the encoding alone, so they combine with the others.
        let rental = r
            .params_for(DVD, Some("rental"), &[("bitrate", ParamValue::Float(4.0))])
            .unwrap();
        let rental = settings(&rental);
        assert_eq!(rental.disc.direction, Direction::Random);
        assert_eq!(rental.rate.bitrate, 4_000_000);
        assert_eq!(rental.effort, Effort::Authoring);
        let budget = settings(&r.params_for(DVD, Some("budget"), &[]).unwrap());
        assert_eq!(budget.rate.mode, BitrateMode::Cbr);
        assert_eq!(budget.rate.max_bitrate, 3_000_000);
        assert_eq!(budget.effort, Effort::Realtime);
        let hollywood = settings(&r.params_for(DVD, Some("hollywood"), &[]).unwrap());
        assert!(hollywood.two_pass);
        let slp = settings(&r.params_for(DVD, Some("slp_recorder"), &[]).unwrap());
        assert_eq!(slp.resolution, Resolution::Sif);
    }

    #[test]
    fn the_input_decides_standard_coding_and_aspect() {
        let r = registry();
        let s = settings(&r.params_for(DVD, None, &[]).unwrap());
        let hd = input(
            1920,
            1080,
            Scan::Interlaced(FieldOrder::Tff),
            Rational::integer(25),
        );
        let spec = mpeg_spec(&s, &hd).unwrap();
        assert_eq!(
            (spec.native.height, spec.native.par),
            (576, Rational::new(16, 11))
        );
        assert_eq!(spec.gop.length, 12);
        assert!(!spec.pulldown);
        let film = input(1920, 1080, Scan::Progressive, Rational::new(24000, 1001));
        let spec = mpeg_spec(&s, &film).unwrap();
        assert!(spec.pulldown);
        assert_eq!(spec.native.frame_rate, Rational::new(24000, 1001));
        assert_eq!(spec.gop.length, 12);
        let p30 = input(720, 480, Scan::Progressive, Rational::NTSC_FRAME);
        assert_eq!(mpeg_spec(&s, &p30).unwrap().native.scan, Scan::Progressive);
        let p60 = input(1280, 720, Scan::Progressive, Rational::new(60000, 1001));
        assert_eq!(
            mpeg_spec(&s, &p60).unwrap().native.scan,
            Scan::Interlaced(FieldOrder::Tff)
        );

        let half = DvdSettings {
            resolution: Resolution::Half,
            ..s
        };
        assert_eq!(
            mpeg_spec(&half, &hd).unwrap().native.par,
            Rational::new(24, 11)
        );
        let wide_half = DvdSettings {
            wide: Some(true),
            ..half
        };
        assert!(mpeg_spec(&wide_half, &hd).is_err());
        let long = DvdSettings { gop: 15, ..s };
        assert!(
            mpeg_spec(&long, &film).is_err(),
            "15 film pictures are 38 fields"
        );
        assert!(mpeg_spec(&long, &hd).is_ok());
        let pal_long = DvdSettings { gop: 18, ..s };
        assert!(mpeg_spec(&pal_long, &hd).is_err());
    }
}
