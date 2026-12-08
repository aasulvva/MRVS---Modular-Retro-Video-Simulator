//! `format.hdv`: HDV (SPEC §2.4), around the MPEG engine ([`crate::mpeg`]): MPEG-2 MP@H-14 at
//! 1440 × 1080 or 1280 × 720, constant bit rate, under the rules in [`crate::formats::hdv`],
//! as a transport stream ([`crate::hdv::ts`]) on DV tape ([`crate::hdv::tape`]): DV's tape
//! errors and head clogs, HDV's error correction, and what gets past it breaking the picture
//! up until the next I-picture.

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
use mrvs_video::modules::settings::{advanced, boolean, choice, float};

use super::cd::{ENCODERS, ENCODING, ON_ERROR, PLAYER, RECORDING};
use super::dv25::{HEAD_ROWS, HEADS_MACRO};
use super::dvd::{emit, is_film_rate};
use crate::dv::tape::TapeSpec;
use crate::formats::hdv::{HdvCoding, HdvSystem, VBV_BITS, native};
use crate::hdv::tape::{TapeFormat, TapeMedium};
use crate::mpeg::{
    BitrateMode, Effort, Gop, MpegEngine, MpegSpec, OnError, PlayerOutput, RateControl,
};

pub const TYPE_ID: &str = "format.hdv";

const TAPE: &str = "Tape";
const HEADS: &str = "Heads";

/// The default tape: an error now and then, nearly all corrected, a break-up every few minutes
/// (the Tape condition scale's level 1).
fn typical() -> TapeSpec {
    TapeSpec {
        errors_per_s: 0.3,
        burst_blocks: 20.0,
        ..TapeSpec::default()
    }
}

const SYSTEMS: &[EnumOption] = &[
    opt("auto", "Auto (HDV 720 for 720-line input, else HDV 1080)"),
    opt(
        "1080",
        "HDV 1080 (1440 × 1080, 50i / 60i or 25p / 30p, 25 Mbit/s)",
    ),
    opt(
        "720",
        "HDV 720 (1280 × 720 progressive, 24p to 60p, 18.3 Mbit/s)",
    ),
];

const FILM: &[EnumOption] = &[
    opt(
        "flags",
        "Flags (Sony's 24A): 24 pictures a second, 2:3 flagged for the deck",
    ),
    opt(
        "fields",
        "In the fields (Canon's 24F): 2:3 recorded as 59.94i, no flags",
    ),
];

const PLAYERS: &[EnumOption] = &[
    opt(
        "tv",
        "Deck's HD output (1080 lines at 1920 samples, interlaced; film through 2:3)",
    ),
    opt(
        "decoded",
        "As decoded (a computer's: the tape's own raster; film at 23.976)",
    ),
];

fn params() -> Vec<ParamSpec> {
    let t = typical();
    vec![
        choice(
            "system",
            "System",
            "HDV 1080 (Sony, Canon) or HDV 720 (JVC). The frame rate follows the input's: 25 \
             or 29.97 frames/s on HDV 1080, interlaced unless the input is progressive at that \
             rate; 23.976 to 59.94 progressive on HDV 720.",
            RECORDING,
            SYSTEMS,
            "auto",
        ),
        choice(
            "film",
            "Film",
            "How 23.976 and 24 frames/s input goes on HDV 1080 at 59.94. Sony's 24A codes the \
             24 film frames a second as they are and flags the 2:3 pulldown for the deck. \
             Canon's 24F (and Sony's plain 24) records the 2:3 into the fields, as 59.94i: 30 \
             pictures a second, two in five mixing two film frames, which a computer shows \
             combed unless an editor removes the pulldown. Through the deck both look alike.",
            RECORDING,
            FILM,
            "flags",
        ),
        advanced(choice(
            "encoder",
            "Encoder",
            "How hard the encoder works: a camcorder's real-time chip, or an authoring \
             encoder's careful decisions (HDV from an editor's export).",
            ENCODING,
            ENCODERS,
            "realtime",
        )),
        choice(
            "player",
            "Deck output",
            "What the deck sends out: HDV 1080's 1440 samples a line scaled to 1920 and sent \
             interlaced (film through 2:3), HDV 720 as it is; or the pictures as decoded, as \
             a computer shows a captured stream.",
            PLAYER,
            PLAYERS,
            "tv",
        ),
        choice(
            "on_error",
            "On tape errors",
            "What the deck does with pictures it couldn't read whole.",
            PLAYER,
            ON_ERROR,
            "skip",
        ),
        float(
            "errors",
            "Tape errors",
            "Error bursts per second: dropouts, scratches and dirt along the tracks, as on DV \
             tape. HDV's error correction spreads a burst over 16 tracks and fills it unless \
             it is long; what gets past it breaks the picture up until the next I-picture.",
            TAPE,
            (0.0, 1000.0, Unit::None),
            t.errors_per_s,
        ),
        float(
            "burst_length",
            "Burst length",
            "The median burst, in sync blocks along the tracks (149 a track; they vary about \
             tenfold either way, and a long one runs on into the next tracks). The deck \
             corrects up to 176 lost sync blocks in 16 tracks.",
            TAPE,
            (1.0, 1000.0, Unit::None),
            t.burst_blocks,
        ),
        float(
            "clog",
            "Head clog",
            "The share of the time a head is clogged: every other track is lost, more than \
             the error correction can fill, and the picture breaks up.",
            HEADS,
            (0.0, 1.0, Unit::None),
            t.clog,
        ),
        advanced(float(
            "clog_both",
            "Both heads",
            "The share of clogs that take both heads: nothing plays, and the picture freezes.",
            HEADS,
            (0.0, 1.0, Unit::None),
            t.clog_both,
        )),
        advanced(boolean(
            "ecc",
            "Error correction",
            "The deck's outer error correction, which fills short bursts.",
            PLAYER,
            t.ecc,
        )),
    ]
}

/// Simple mode's scales: the tape's errors and the heads' clogging, 0 pristine to 7 ruined.
/// Level 1 and 0 are the defaults.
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
                    "An error now and then, nearly all corrected: a break-up every few minutes.",
                ),
                ("Used", "A break-up every half minute or so."),
                ("Well used", "A break-up about every ten seconds."),
                ("Worn", "A worn tape: a break-up every few seconds."),
                ("Poor", "About one a second: broken up half the time."),
                ("Bad", "Broken up nearly all the time."),
                ("Ruined", "Nothing but break-up and frozen pictures."),
            ]),
            params: TAPE_MACRO,
            values: |p, level| {
                const ROWS: [[f64; 2]; 8] = [
                    [0.0, 20.0],
                    [0.3, 20.0],
                    [1.0, 30.0],
                    [2.0, 40.0],
                    [3.0, 50.0],
                    [6.0, 80.0],
                    [20.0, 150.0],
                    [100.0, 300.0],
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
                ("Dusty", "A short break-up every few minutes."),
                ("Dirty", "A break-up about once a minute."),
                ("Clogging", "A break-up every half minute or so."),
                (
                    "Clogged",
                    "A break-up about every 10 s, now and then freezing the picture.",
                ),
                ("Badly clogged", "A break-up every few seconds."),
                ("Bad", "Broken up much of the time, often frozen."),
                ("Ruined", "Broken up most of the time, frozen half of it."),
            ]),
            params: HEADS_MACRO,
            values: |p, level| row(p, HEADS_MACRO, &HEAD_ROWS[level]),
        },
    ]
}

const TAPE_MACRO: &[&str] = &["errors", "burst_length"];

fn presets() -> Vec<Preset> {
    let f = ParamValue::Float;
    let e = |id: &str| ParamValue::Enum(id.into());
    vec![
        Preset {
            id: "fresh",
            name: "Fresh tape, clean heads",
            description: "A new tape on a clean deck: an error now and then, nearly all \
                          corrected.",
            values: vec![
                ("errors", f(0.3)),
                ("burst_length", f(20.0)),
                ("clog", f(0.0)),
            ],
        },
        Preset {
            id: "used",
            name: "Used tape",
            description: "A tape that has been recorded and played a few times: a break-up \
                          every half minute or so.",
            values: vec![
                ("errors", f(1.0)),
                ("burst_length", f(30.0)),
                ("clog", f(0.0)),
            ],
        },
        Preset {
            id: "worn",
            name: "Worn tape: frequent break-ups",
            description: "A tape recorded over and over: the picture breaks into blocks every \
                          few seconds, for up to half a second each time.",
            values: vec![
                ("errors", f(3.0)),
                ("burst_length", f(50.0)),
                ("clog", f(0.0)),
            ],
        },
        Preset {
            id: "clogged_head",
            name: "Clogging head",
            description: "Oxide building up on a head: now and then the picture breaks up for \
                          a moment, sometimes freezing.",
            values: vec![
                ("errors", f(1.0)),
                ("burst_length", f(30.0)),
                ("clog", f(0.05)),
                ("clog_both", f(0.2)),
            ],
        },
        Preset {
            id: "dying",
            name: "Dying tape on a dirty deck, the deck holding the picture",
            description: "A shedding tape on a dirty deck that freezes on the last good \
                          picture rather than show the break-up.",
            values: vec![
                ("errors", f(20.0)),
                ("burst_length", f(150.0)),
                ("clog", f(0.3)),
                ("clog_both", f(0.4)),
                ("on_error", e("freeze")),
            ],
        },
    ]
}

/// The HDV module.
pub fn hdv() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "HDV",
        category: Category::Format,
        description: "An HDV camcorder or deck: FFmpeg's mpeg2video encoder under HDV's rules \
                      (MPEG-2 MP@H-14, 4:2:0, constant bit rate): HDV 1080 at 1440 × 1080 \
                      (16:9), 50i / 60i or 25p / 30p and film flagged for 2:3 pulldown, 25 \
                      Mbit/s, GOPs of 15 pictures; or HDV 720 at 1280 × 720, 24p to 60p, 18.3 \
                      Mbit/s, GOPs of 6. Recorded as an MPEG transport stream on DV tape, with \
                      DV's tape errors and head clogs: what the error correction can't fill \
                      breaks the picture up until the next I-picture. Outputs the deck's \
                      picture and the transport stream as played back (.m2t).",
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
pub struct HdvSettings {
    /// `None` follows the input's raster.
    pub system: Option<HdvSystem>,
    pub film: bool,
    pub effort: Effort,
    pub player: PlayerOutput,
    pub on_error: OnError,
    pub tape: TapeSpec,
}

pub fn settings(params: &Params) -> HdvSettings {
    HdvSettings {
        system: match params.enum_id("system") {
            "1080" => Some(HdvSystem::Hdv1080),
            "720" => Some(HdvSystem::Hdv720),
            _ => None,
        },
        film: params.enum_id("film") != "fields",
        effort: match params.enum_id("encoder") {
            "authoring" => Effort::Authoring,
            _ => Effort::Realtime,
        },
        player: match params.enum_id("player") {
            "decoded" => PlayerOutput::Progressive,
            _ => PlayerOutput::Tv,
        },
        on_error: match params.enum_id("on_error") {
            "freeze" => OnError::Freeze,
            _ => OnError::Skip,
        },
        tape: TapeSpec {
            errors_per_s: params.f64("errors"),
            burst_blocks: params.f64("burst_length"),
            clog: params.f64("clog"),
            clog_both: params.f64("clog_both"),
            ecc: params.bool("ecc"),
        },
    }
}

/// The system recording `input`.
pub fn system_for(s: &HdvSettings, input: &FrameFormat) -> HdvSystem {
    s.system
        .unwrap_or_else(|| HdvSystem::for_height(input.height))
}

/// The engine's spec for `input`.
pub fn mpeg_spec(s: &HdvSettings, input: &FrameFormat) -> MpegSpec {
    let system = system_for(s, input);
    let frame_rate = system.frame_rate(input.frame_rate);
    let progressive = input.scan == Scan::Progressive;
    let pulldown = system == HdvSystem::Hdv1080
        && s.film
        && frame_rate == mrvs_core::Rational::NTSC_FRAME
        && progressive
        && is_film_rate(input.frame_rate);
    let coding = if pulldown {
        HdvCoding::Film
    } else if system == HdvSystem::Hdv720 || (progressive && input.frame_rate == frame_rate) {
        HdvCoding::Progressive
    } else {
        HdvCoding::Interlaced
    };
    let bitrate = system.bitrate();
    let native = native(system, frame_rate, coding);
    MpegSpec {
        codec: CodecId::Mpeg2Video,
        native,
        rate: RateControl {
            mode: BitrateMode::Cbr,
            bitrate,
            max_bitrate: bitrate,
            vbv_bits: VBV_BITS,
        },
        gop: Gop {
            length: system.usual_gop(frame_rate, pulldown),
            b_frames: 2,
            closed: system.closed_gops(),
        },
        two_pass: false,
        effort: s.effort,
        pulldown,
        // HDV 1080's 25p and 30p go out as progressive segmented frames.
        psf: system == HdvSystem::Hdv1080 && coding == HdvCoding::Progressive,
        // FFmpeg picks High-1440 from the raster alone, even for 720p at 59.94.
        level: Some(system.profile_level(native.frame_rate) & 0x0F),
        player: s.player,
        on_error: s.on_error,
        video_format: None,
        fit: Fit::Pad,
        container: ContainerHint::MpegTs,
    }
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    Ok(Box::new(HdvModule {
        settings: settings(params),
        engine: None,
        tape: None,
    }))
}

/// An HDV recorder and deck: the MPEG engine, playing back from the tape.
struct HdvModule {
    settings: HdvSettings,
    engine: Option<MpegEngine>,
    /// The tape, until the engine plays back from it (it needs the seeder).
    tape: Option<TapeFormat>,
}

impl HdvModule {
    /// The engine, playing from the tape.
    fn engine(&mut self, ctx: &Context) -> &mut MpegEngine {
        let engine = self.engine.as_mut().expect("configured");
        if let Some(format) = self.tape.take() {
            let time_base = engine.stream().time_base;
            engine.set_medium(Box::new(TapeMedium::new(
                format,
                self.settings.tape,
                time_base,
                &ctx.seeder,
            )));
        }
        engine
    }
}

impl Module for HdvModule {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("video", SignalKind::DigitalVideo)],
            outputs: vec![
                PortSpec::new("video", SignalKind::DigitalVideo),
                PortSpec::new("m2t", SignalKind::RawVideo),
            ],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::DigitalVideo(input)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "HDV records one [DIGITAL-VIDEO] input".into(),
            ));
        };
        let spec = mpeg_spec(&self.settings, input);
        let engine = MpegEngine::new(*input, &spec, None)?;
        self.tape = Some(TapeFormat::new(spec.native.frame_rate));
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
        emit(self.engine(ctx).finish()?, out);
        Ok(())
    }

    fn drain(&mut self, out: &mut Outputs, ctx: &Context) -> Result<Flow, ModuleError> {
        Ok(match self.engine(ctx).drain()? {
            Some(played) => {
                emit(played, out);
                Flow::Continue
            }
            None => Flow::Done,
        })
    }
}

/// The system is the key mode; film applies to HDV 1080 alone; both heads' clogs only with
/// clogs.
fn hints(p: &mut [ParamSpec]) {
    hint(p, &["system"], |s| s.key());
    hint(p, &["clog_both"], |s| s.only_when(When::Above("clog", 0.0)));
    hint(p, &["errors"], |s| {
        s.typical(0.0, 20.0)
            .looks_like(
                "Nothing, until a burst is longer than the error correction can fill: then \
                 the picture breaks into blocks, which smear with the motion until the next \
                 I-picture, up to half a second later (a fifth on HDV 720).",
            )
            .cause(
                "Dropouts, scratches and dirt along the tape's 10 µm tracks, as on miniDV; \
                 HDV hides more of them, but each one it can't hide costs a whole GOP.",
            )
            .guide(&[
                (1.0, "a break-up every few minutes"),
                (5.0, "every half minute or so"),
                (20.0, "every few seconds"),
                (100.0, "broken up nearly all the time"),
            ])
    });
    hint(p, &["burst_length"], |s| {
        s.typical(6.0, 150.0)
            .looks_like(
                "How many errors get through: the deck fills up to 176 lost sync blocks in \
                 16 tracks, so all but the longest bursts vanish; past that, the picture \
                 breaks up until the next I-picture.",
            )
            .cause("The size of the flaw on the tape: a speck, a scratch, a crease.")
            .guide(&[
                (6.0, "every burst corrected"),
                (
                    20.0,
                    "one in a hundred gets through: a break-up every few minutes",
                ),
                (50.0, "one in twelve: every half minute or so"),
                (150.0, "nearly half: every several seconds"),
            ])
    });
    hint(p, &["clog"], |s| {
        s.typical(0.0, 0.05)
            .looks_like(
                "Bursts of about half a second in which one head reads nothing: every other \
                 track is lost, far more than the error correction fills, and the picture \
                 breaks up whole until the clog clears and the next I-picture comes.",
            )
            .cause(
                "Oxide and dirt building up on a head, as on any DV deck. A cleaning tape \
                 clears it.",
            )
            .guide(&[
                (0.01, "a break-up about once a minute"),
                (0.05, "about every 10 s"),
                (0.15, "every few seconds"),
                (0.5, "broken up half the time"),
            ])
    });
    hint(p, &["on_error"], |s| {
        s.looks_like(
            "What a damaged picture looks like: decoded through the damage (wrong or stuck \
             blocks smearing with motion until the next I-picture, half a second on HDV \
             1080), or the last good picture frozen.",
        )
        .cause("Decks differ: most decode through, some hold the last good picture.")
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

    fn defaults() -> HdvSettings {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        assert_eq!(r.get(TYPE_ID).unwrap().category, Category::Format);
        settings(&r.params_for(TYPE_ID, None, &[]).unwrap())
    }

    #[test]
    fn parameters_map_to_the_settings() {
        assert_eq!(
            defaults(),
            HdvSettings {
                system: None,
                film: true,
                effort: Effort::Realtime,
                player: PlayerOutput::Tv,
                on_error: OnError::Skip,
                tape: typical(),
            }
        );
    }

    #[test]
    fn the_spec_follows_the_input() {
        let s = defaults();
        let tff = Scan::Interlaced(FieldOrder::Tff);
        let i50 = mpeg_spec(&s, &input(1920, 1080, tff, Rational::integer(25)));
        assert_eq!((i50.native.width, i50.native.height), (1440, 1080));
        assert_eq!(i50.native.scan, tff);
        assert_eq!(i50.native.par, Rational::new(4, 3));
        assert_eq!((i50.gop.length, i50.gop.b_frames), (15, 2));
        assert_eq!(i50.rate.mode, BitrateMode::Cbr);
        assert_eq!(i50.rate.bitrate, 25_000_000);
        assert_eq!(i50.container, ContainerHint::MpegTs);
        let p25 = mpeg_spec(
            &s,
            &input(1920, 1080, Scan::Progressive, Rational::integer(25)),
        );
        assert_eq!(p25.native.scan, Scan::Progressive);
        assert!(p25.psf, "25p as progressive segmented frames");
        assert!(!i50.psf);
        let p50 = mpeg_spec(
            &s,
            &input(1920, 1080, Scan::Progressive, Rational::integer(50)),
        );
        assert_eq!(p50.native.scan, tff, "50p goes on 50i");
        let film = mpeg_spec(
            &s,
            &input(1920, 1080, Scan::Progressive, Rational::integer(24)),
        );
        assert!(film.pulldown);
        assert_eq!(film.gop.length, 12);
        let hd720 = mpeg_spec(
            &s,
            &input(1280, 720, Scan::Progressive, Rational::integer(50)),
        );
        assert_eq!((hd720.native.width, hd720.native.height), (1280, 720));
        assert_eq!(hd720.native.frame_rate, Rational::integer(50));
        assert!(!hd720.pulldown);
        assert!(hd720.gop.closed);
        assert_eq!((hd720.gop.length, hd720.rate.bitrate), (12, 18_300_000));
        assert_eq!(hd720.level, Some(6), "720p50 is High-1440");
        assert!(!hd720.psf);
        let sd = mpeg_spec(&s, &input(720, 576, tff, Rational::integer(25)));
        assert_eq!(sd.native.height, 1080, "SD goes on HDV 1080");
    }
}
