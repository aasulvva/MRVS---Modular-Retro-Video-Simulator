//! `format.vcd`: Video CD (SPEC §2.4), around the MPEG engine ([`crate::mpeg`]): MPEG-1 SIF at
//! a constant 1.15 Mbit/s under the White Book's rules ([`crate::formats::vcd`]), on a CD's
//! Mode 2 Form 2 sectors with no error correction but CIRC ([`crate::dvd`]), and the player.

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, EnumOption, Flow, Macro, Module, ModuleDescriptor, ModuleError, Outputs,
    ParamSpec, ParamValue, Params, PortSpec, Ports, Preset, Unit, When, hint, levels, row,
};
use mrvs_core::signal::{
    CodecId, ContainerHint, FrameFormat, Scan, Signal, SignalFormat, SignalKind,
};
use mrvs_video::digital::Fit;
use mrvs_video::modules::opt;
use mrvs_video::modules::settings::{advanced, boolean, choice, float, integer};

use super::dvd::{emit, is_film_rate};
use crate::dvd::disc::CD;
use crate::dvd::layout::VCD;
use crate::dvd::{Condition, Direction, DiscMedium};
use crate::formats::dvd::DvdStandard;
use crate::formats::vcd::{BITRATE, VBV_BITS, native, usual_gop};
use crate::mpeg::{
    BitrateMode, Effort, Gop, MpegEngine, MpegSpec, OnError, PlayerOutput, RateControl,
};

pub const TYPE_ID: &str = "format.vcd";

const STANDARDS: &[EnumOption] = &[
    opt("auto", "Auto (625/50 for 25 and 50 Hz input, else 525/60)"),
    opt("525", "525/60 (NTSC: 352 × 240, 29.97 frames/s)"),
    opt("625", "625/50 (PAL: 352 × 288, 25 frames/s)"),
];

const FILM: &[EnumOption] = &[
    opt("auto", "Auto: 23.976 and 24 frames/s film at 23.976 on 525"),
    opt("off", "Off: converted to 29.97 frames/s first"),
];

const ENCODERS: &[EnumOption] = &[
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
            "The line system. Input at another raster or rate is converted to it first, \
             one field's worth of lines (SIF) and progressive.",
            RECORDING,
            STANDARDS,
            "auto",
        ),
        choice(
            "film",
            "Film",
            "How 23.976 and 24 frames/s progressive input goes on a 525-line disc: at 23.976 \
             frames/s as film Video CDs have it (the player makes the 2:3 pulldown, so the \
             output stays at 23.976), or converted to 29.97 frames/s first.",
            RECORDING,
            FILM,
            "auto",
        ),
        boolean(
            "two_pass",
            "Two passes",
            "Analyse the whole programme first, then encode it. The converted frames are kept \
             in a temporary file (about 0.2 GB a minute) and the output comes at the end.",
            ENCODING,
            false,
        ),
        integer(
            "gop",
            "GOP length",
            "Pictures from one I-picture to the next. 0 is auto: 18 on 525, 15 on 625, as \
             FFmpeg's Video CD target has it.",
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
        integer(
            "scratches",
            "Scratches",
            "Scratches on the read side deep enough to disturb the laser, over the whole disc. \
             A CD's laser spot is wider at the surface than a DVD's (0.8 mm), and CIRC, all \
             the correction a Video CD's sectors have, fills only 2.4 mm of erased track in \
             each 17.6 mm: scratches a DVD shrugs off break a Video CD up once enough of them \
             cross the track close together.",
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
             each 17.6 mm it interleaves (a Video CD's Mode 2 Form 2 sectors have no second \
             layer). Off, any erased sector is lost.",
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

/// Simple mode's scale: the disc's wear, 0 mint to 7 ruined, in the value guides' words.
/// Level 1 is the default. A CD breaks up sooner than a DVD, so its levels have fewer
/// scratches for the same words.
fn macros() -> Vec<Macro> {
    vec![Macro {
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
    }]
}

fn presets() -> Vec<Preset> {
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
        Preset {
            id: "pressed",
            name: "Pressed Video CD (authoring encoder)",
            description: "A commercial disc, carefully encoded with two B-pictures between \
                          references: soft (SIF) but clean on calm scenes.",
            values: vec![
                ("encoder", e("authoring")),
                ("b_frames", ParamValue::Int(2)),
            ],
        },
        Preset {
            id: "burned",
            name: "Burned CD-R (real-time encoder)",
            description: "A home-made disc from a capture card or a quick conversion: no \
                          B-pictures and plain encoder decisions, so it blocks sooner in \
                          motion.",
            values: vec![("encoder", e("realtime")), ("b_frames", ParamValue::Int(0))],
        },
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

/// The Video CD module.
pub fn vcd() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Video CD",
        category: Category::Format,
        description: "A Video CD and its player: FFmpeg's mpeg1video encoder under the White \
                      Book's rules (MPEG-1 at 352 × 288 or 352 × 240, progressive, a constant \
                      1.15 Mbit/s through a 40 KiB VBV buffer, GOPs of 15 or 18 pictures), \
                      4:3, with film at 23.976 frames/s. The disc: a CD's 2324-byte Mode 2 \
                      Form 2 sectors, with only CIRC to correct scratches across or along the \
                      track and disc rot, so it breaks up sooner than a DVD; a player that \
                      decodes through damage or freezes. Outputs the player's picture and the \
                      MPEG-1 system stream (.mpg in the Video CD's sectors).",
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
pub struct VcdSettings {
    /// `None` follows the input's rate.
    pub standard: Option<DvdStandard>,
    pub film: bool,
    /// 0: auto.
    pub gop: u32,
    pub b_frames: u32,
    pub closed: bool,
    pub two_pass: bool,
    pub effort: Effort,
    pub on_error: OnError,
    pub disc: Condition,
    /// Where the track starts, 0 … 1 of the disc.
    pub position: f64,
}

pub fn settings(params: &Params) -> VcdSettings {
    VcdSettings {
        standard: match params.enum_id("standard") {
            "525" => Some(DvdStandard::Ntsc),
            "625" => Some(DvdStandard::Pal),
            _ => None,
        },
        film: params.enum_id("film") != "off",
        gop: params.i64("gop") as u32,
        b_frames: params.i64("b_frames") as u32,
        closed: params.bool("closed_gops"),
        two_pass: params.bool("two_pass"),
        effort: match params.enum_id("encoder") {
            "realtime" => Effort::Realtime,
            _ => Effort::Authoring,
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

/// The engine's spec for `input`.
pub fn mpeg_spec(s: &VcdSettings, input: &FrameFormat) -> Result<MpegSpec, ModuleError> {
    let standard = s
        .standard
        .unwrap_or_else(|| DvdStandard::for_rate(input.frame_rate));
    let film = s.film
        && standard == DvdStandard::Ntsc
        && input.scan == Scan::Progressive
        && is_film_rate(input.frame_rate);
    let gop = match s.gop {
        0 => usual_gop(standard),
        n => n,
    };
    if gop * 2 > standard.max_gop_fields() {
        return Err(ModuleError::InvalidInput(format!(
            "a GOP of {gop} pictures lasts {} fields; a Video CD's lasts at most {}",
            gop * 2,
            standard.max_gop_fields()
        )));
    }
    Ok(MpegSpec {
        codec: CodecId::Mpeg1Video,
        native: native(standard, film),
        rate: RateControl {
            mode: BitrateMode::Cbr,
            bitrate: BITRATE,
            max_bitrate: BITRATE,
            vbv_bits: VBV_BITS,
        },
        gop: Gop {
            length: gop,
            b_frames: s.b_frames,
            closed: s.closed,
        },
        two_pass: s.two_pass,
        effort: s.effort,
        pulldown: false,
        // SIF goes out as decoded.
        player: PlayerOutput::Progressive,
        on_error: s.on_error,
        video_format: None,
        fit: Fit::Pad,
        container: ContainerHint::Vcd,
    })
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(VcdModule {
        settings: settings(params),
        engine: None,
        disc_in: false,
    }))
}

struct VcdModule {
    settings: VcdSettings,
    engine: Option<MpegEngine>,
    /// Whether the engine plays back from the disc yet (it needs the seeder).
    disc_in: bool,
}

impl VcdModule {
    /// The engine, playing from the disc.
    fn engine(&mut self, ctx: &Context) -> &mut MpegEngine {
        let engine = self.engine.as_mut().expect("configured");
        if !self.disc_in {
            let s = &self.settings;
            let time_base = engine.stream().time_base;
            engine.set_medium(Box::new(DiscMedium::on(
                &CD,
                &VCD,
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

impl Module for VcdModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("video", SignalKind::Digital)],
            outputs: vec![
                PortSpec::new("video", SignalKind::Digital),
                PortSpec::new("mpg", SignalKind::RawDigital),
            ],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::Digital(input)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "Video CD records one [DIGITAL] input".into(),
            ));
        };
        let spec = mpeg_spec(&self.settings, input)?;
        let engine = MpegEngine::new(*input, &spec, None)?;
        let outputs = vec![
            SignalFormat::Digital(engine.output()),
            SignalFormat::RawDigital(engine.stream().clone()),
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
        let Signal::Digital(frame) = Arc::unwrap_or_clone(input) else {
            return Err(ModuleError::InvalidInput(
                "expected a [DIGITAL] frame".into(),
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

/// The scratches' shape with scratches; the standard is the key mode.
fn hints(p: &mut [ParamSpec]) {
    hint(p, &["standard"], |s| s.key());
    hint(p, &["gop"], |s| {
        s.special(0.0, "auto (18 on 525, 15 on 625)")
    });
    hint(p, &["direction", "scratch_width"], |s| {
        s.only_when(When::Above("scratches", 0.0))
    });
    hint(p, &["scratches"], |s| s.typical(0.0, 30.0));
    guide(p);
}

/// The damage parameters' guide: what each looks like, its cause, and what some values look
/// like (each with the others at their defaults, over a two-minute title at the disc's start).
fn guide(p: &mut [ParamSpec]) {
    hint(p, &["scratches"], |s| {
        s.looks_like(
            "Nothing while CIRC keeps up; past it, a moment of blocks: part of a picture lost, \
             then smeared or stuck (or the picture freezing) until the next I-picture, about \
             half a second later. Scratches that beat it do so at every turn they cross \
             together, so the breakups then come for minutes at a time; a title whose first \
             I-picture is lost starts grey.",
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

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::Rational;
    use mrvs_core::module::Registry;
    use mrvs_core::signal::{
        ChromaSiting, ColorModel, Colorimetry, FieldOrder, Range, Subsampling,
    };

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
        assert_eq!(r.get(TYPE_ID).unwrap().category, Category::Format);
        let s = settings(&r.params_for(TYPE_ID, None, &[]).unwrap());
        assert_eq!(
            s,
            VcdSettings {
                standard: None,
                film: true,
                gop: 0,
                b_frames: 2,
                closed: true,
                two_pass: false,
                effort: Effort::Authoring,
                on_error: OnError::Skip,
                disc: Condition {
                    scratches: 3,
                    ..Condition::default()
                },
                position: 0.0,
            }
        );
        // Disc presets leave the encoding alone, so they combine with the encoder's.
        let rental = r
            .params_for(TYPE_ID, Some("rental"), &[("b_frames", ParamValue::Int(0))])
            .unwrap();
        let rental = settings(&rental);
        assert_eq!(rental.disc.direction, Direction::Random);
        assert_eq!(rental.b_frames, 0);
        let burned = settings(&r.params_for(TYPE_ID, Some("burned"), &[]).unwrap());
        assert_eq!((burned.effort, burned.b_frames), (Effort::Realtime, 0));
    }

    #[test]
    fn the_spec_follows_the_input() {
        let r = registry();
        let s = settings(&r.params_for(TYPE_ID, None, &[]).unwrap());
        let pal = mpeg_spec(
            &s,
            &input(
                720,
                576,
                Scan::Interlaced(FieldOrder::Tff),
                Rational::integer(25),
            ),
        )
        .unwrap();
        assert_eq!(pal.codec, CodecId::Mpeg1Video);
        assert_eq!((pal.native.width, pal.native.height), (352, 288));
        assert_eq!(pal.native.scan, Scan::Progressive);
        assert_eq!(pal.gop.length, 15);
        assert_eq!(pal.rate.mode, BitrateMode::Cbr);
        assert_eq!(pal.container, ContainerHint::Vcd);
        let ntsc = mpeg_spec(
            &s,
            &input(
                720,
                480,
                Scan::Interlaced(FieldOrder::Bff),
                Rational::NTSC_FRAME,
            ),
        )
        .unwrap();
        assert_eq!(
            (ntsc.native.height, ntsc.native.frame_rate, ntsc.gop.length),
            (240, Rational::NTSC_FRAME, 18)
        );
        let film = mpeg_spec(
            &s,
            &input(1920, 1080, Scan::Progressive, Rational::integer(24)),
        )
        .unwrap();
        assert_eq!(film.native.frame_rate, Rational::new(24000, 1001));
        assert!(!film.pulldown);
        // 18 pictures is 36 fields, too long on 625.
        let long = VcdSettings {
            gop: 18,
            standard: Some(DvdStandard::Pal),
            ..s
        };
        assert!(
            mpeg_spec(
                &long,
                &input(352, 288, Scan::Progressive, Rational::integer(25))
            )
            .is_err()
        );
    }
}
