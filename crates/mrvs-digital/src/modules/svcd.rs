//! `format.svcd`: Super Video CD (SPEC §2.4), around the MPEG engine ([`crate::mpeg`]): MPEG-2
//! MP@ML at 480 × 576 or 480 × 480 under IEC 62107's rules ([`crate::formats::svcd`]), on the
//! same CD as the Video CD ([`super::cd`]).

use mrvs_core::module::{
    Category, EnumOption, Macro, Module, ModuleDescriptor, ModuleError, ParamSpec, ParamValue,
    Params, Preset, Unit, When, hint, levels, row,
};
use mrvs_core::signal::{CodecId, ContainerHint, FieldOrder, FrameFormat, Scan};
use mrvs_video::digital::Fit;
use mrvs_video::digital::aspect::{ParConvention, aspect_of};
use mrvs_video::modules::opt;
use mrvs_video::modules::settings::{choice, float};

use super::cd::{
    CdModule, CdSettings, ENCODING, PLAYER, RECORDING, cd_settings, disc_hints, disc_macro,
    disc_params, disc_presets, encoding_params,
};
use super::dvd::is_film_rate;
use crate::dvd::layout::SVCD;
use crate::formats::dvd::{Coding, DvdStandard, VBV_BITS};
use crate::formats::svcd::{
    MAX_VIDEO_BITRATE, TARGET_BITRATE, TARGET_MAX_BITRATE, native, usual_gop,
};
use crate::mpeg::{BitrateMode, Gop, MpegSpec, PlayerOutput, RateControl};

pub const TYPE_ID: &str = "format.svcd";

const STANDARDS: &[EnumOption] = &[
    opt("auto", "Auto (625/50 for 25 and 50 Hz input, else 525/60)"),
    opt("525", "525/60 (NTSC: 480 × 480, 29.97 frames/s)"),
    opt("625", "625/50 (PAL: 480 × 576, 25 frames/s)"),
];

const ASPECTS: &[EnumOption] = &[
    opt("auto", "Auto (16:9 for wide input, else 4:3)"),
    opt("4_3", "4:3"),
    opt("16_9", "16:9 (anamorphic)"),
];

const FILM: &[EnumOption] = &[
    opt(
        "auto",
        "Auto: soft 2:3 pulldown for 23.976 and 24 frames/s on 525",
    ),
    opt("off", "Off: converted to 29.97 frames/s interlaced first"),
];

const RATE_CONTROL: &[EnumOption] = &[opt("vbr", "Variable (VBR)"), opt("cbr", "Constant (CBR)")];

const PLAYERS: &[EnumOption] = &[
    opt(
        "interlaced",
        "Interlaced (480i/576i; film through 2:3 pulldown)",
    ),
    opt(
        "progressive",
        "Progressive (pictures as decoded; film at 23.976)",
    ),
];

fn params() -> Vec<ParamSpec> {
    let mbit = |b: u64| b as f64 / 1e6;
    let mut p = vec![
        choice(
            "standard",
            "Standard",
            "The line system. Input at another raster or rate is converted to it first, at \
             480 samples a line.",
            RECORDING,
            STANDARDS,
            "auto",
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
             with soft 2:3 pulldown flags for the player (as on DVD), or converted to \
             interlaced video first.",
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
            "The average (VBR) or constant (CBR) video bit rate. FFmpeg's Super Video CD \
             target has 2.04 Mbit/s, about 35 minutes on a 74-minute disc; long films were \
             squeezed onto two discs at much less.",
            ENCODING,
            (0.3, mbit(MAX_VIDEO_BITRATE), Unit::MbitPerSecond),
            mbit(TARGET_BITRATE),
        ),
        float(
            "max_bitrate",
            "Maximum bit rate",
            "The peak video rate (VBR). The disc allows 2.6 Mbit/s of video; FFmpeg's target \
             peaks at 2.516.",
            ENCODING,
            (0.3, mbit(MAX_VIDEO_BITRATE), Unit::MbitPerSecond),
            mbit(TARGET_MAX_BITRATE),
        ),
    ];
    p.extend(encoding_params(
        "Pictures from one I-picture to the next. 0 is auto: 18 on 525, 15 on 625 (as \
         FFmpeg's Super Video CD target has it), 12 for film.",
    ));
    p.push(choice(
        "player",
        "Player output",
        "How the player sends the pictures out: interlaced to a TV (film with the 2:3 \
         pulldown made), or as decoded (a computer's player).",
        PLAYER,
        PLAYERS,
        "interlaced",
    ));
    p.extend(disc_params());
    p
}

/// Simple mode's scales: the disc's wear and the video bit rate.
fn macros() -> Vec<Macro> {
    vec![
        disc_macro(),
        Macro {
            id: "compression",
            name: "Compression",
            description: "The video bit rate, from the disc's ceiling down to a long film \
                          squeezed onto two discs. Level 2 is FFmpeg's Super Video CD target.",
            levels: levels([
                ("Ceiling", "Grain thinned; calm scenes clean."),
                (
                    "Pressed",
                    "Grain mostly smoothed away; fast action blocks a little.",
                ),
                ("Standard", "Grain gone; fast action blocks."),
                ("Long", "Flat areas smooth, detail soft; motion blocks."),
                ("Two discs", "Blocks around moving edges, detail smeared."),
                ("Squeezed", "Blocky in motion, edges ringing."),
                ("Starved", "Blocky even in slow motion; still scenes soft."),
                ("Ruined", "Blocks everywhere, detail smeared away."),
            ]),
            params: &["bitrate"],
            values: |p, level| {
                const RATES: [f64; 8] = [2.6, 2.3, 2.04, 1.8, 1.5, 1.2, 0.9, 0.6];
                row(p, &["bitrate"], &[RATES[level]])
            },
        },
    ]
}

fn presets() -> Vec<Preset> {
    let e = |id: &str| ParamValue::Enum(id.into());
    let f = ParamValue::Float;
    let mut p = vec![
        Preset {
            id: "pressed",
            name: "Pressed Super Video CD (authoring encoder)",
            description: "A commercial disc, carefully encoded near the ceiling with two \
                          B-pictures between references.",
            values: vec![
                ("encoder", e("authoring")),
                ("rate_control", e("vbr")),
                ("bitrate", f(2.3)),
                ("max_bitrate", f(2.516)),
                ("b_frames", ParamValue::Int(2)),
            ],
        },
        Preset {
            id: "burned",
            name: "Burned CD-R (real-time encoder)",
            description: "A home-made disc from a capture card: FFmpeg's target rate, plain \
                          encoder decisions, so it blocks sooner in motion.",
            values: vec![
                ("encoder", e("realtime")),
                ("rate_control", e("cbr")),
                ("bitrate", f(2.04)),
                ("b_frames", ParamValue::Int(2)),
            ],
        },
        Preset {
            id: "two_discs",
            name: "A film on two discs",
            description: "A two-hour film squeezed onto two 80-minute CD-Rs: about 1.5 Mbit/s, \
                          two passes. Blocks around moving edges, detail smeared.",
            values: vec![
                ("encoder", e("authoring")),
                ("rate_control", e("vbr")),
                ("bitrate", f(1.5)),
                ("max_bitrate", f(2.516)),
                ("two_pass", ParamValue::Bool(true)),
            ],
        },
    ];
    p.extend(disc_presets());
    p
}

/// The Super Video CD module.
pub fn svcd() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Super Video CD",
        category: Category::Format,
        description: "A Super Video CD and its player: FFmpeg's mpeg2video encoder under IEC \
                      62107's rules (MPEG-2 MP@ML at 480 × 576 or 480 × 480, interlaced or \
                      progressive, up to 2.6 Mbit/s through a 1.8 Mbit VBV buffer, GOPs of 15 \
                      or 18 pictures), 4:3 or 16:9, with film flagged for the player's 2:3 \
                      pulldown. The disc: a CD's 2324-byte Mode 2 Form 2 sectors, with only \
                      CIRC to correct scratches and disc rot, so it breaks up sooner than a \
                      DVD; a player that decodes through damage or freezes. Outputs the \
                      player's picture and the MPEG-2 program stream (.mpg in the disc's \
                      sectors).",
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
pub struct SvcdSettings {
    /// `None` follows the input's rate.
    pub standard: Option<DvdStandard>,
    /// `None`: auto.
    pub wide: Option<bool>,
    pub film: bool,
    pub rate: RateControl,
    pub player: PlayerOutput,
    pub cd: CdSettings,
}

pub fn settings(params: &Params) -> SvcdSettings {
    let mbit = |id| (params.f64(id) * 1e6).round() as u64;
    let mode = match params.enum_id("rate_control") {
        "cbr" => BitrateMode::Cbr,
        _ => BitrateMode::Vbr,
    };
    let bitrate = mbit("bitrate");
    SvcdSettings {
        standard: match params.enum_id("standard") {
            "525" => Some(DvdStandard::Ntsc),
            "625" => Some(DvdStandard::Pal),
            _ => None,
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
        player: match params.enum_id("player") {
            "progressive" => PlayerOutput::Progressive,
            _ => PlayerOutput::Interlaced,
        },
        cd: cd_settings(params),
    }
}

/// The engine's spec for `input`.
pub fn mpeg_spec(s: &SvcdSettings, input: &FrameFormat) -> Result<MpegSpec, ModuleError> {
    let standard = s
        .standard
        .unwrap_or_else(|| DvdStandard::for_rate(input.frame_rate));
    let wide = s.wide.unwrap_or_else(|| {
        aspect_of(input.width, input.height, input.par, ParConvention::Itu) > 1.55
    });
    let pulldown = s.film
        && standard == DvdStandard::Ntsc
        && input.scan == Scan::Progressive
        && is_film_rate(input.frame_rate);
    let coding = match input.scan {
        _ if pulldown => Coding::Film,
        Scan::Progressive if input.frame_rate == standard.frame_rate() => Coding::Progressive,
        Scan::Progressive => Coding::Interlaced(FieldOrder::Tff),
        Scan::Interlaced(order) => Coding::Interlaced(order),
    };
    let gop = match s.cd.gop {
        0 if pulldown => 12,
        0 => usual_gop(standard),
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
            "a GOP of {gop} pictures lasts {fields} fields; a Super Video CD's lasts at most {}",
            standard.max_gop_fields()
        )));
    }
    Ok(MpegSpec {
        codec: CodecId::Mpeg2Video,
        native: native(standard, wide, coding),
        rate: s.rate,
        gop: Gop {
            length: gop,
            b_frames: s.cd.b_frames,
            closed: s.cd.closed,
        },
        two_pass: s.cd.two_pass,
        effort: s.cd.effort,
        pulldown,
        player: s.player,
        on_error: s.cd.on_error,
        video_format: Some(standard.video_format()),
        fit: Fit::Pad,
        container: ContainerHint::Svcd,
    })
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    let s = settings(params);
    Ok(Box::new(CdModule::new(
        "Super Video CD",
        &SVCD,
        &s.cd,
        move |input| mpeg_spec(&s, input),
    )))
}

/// The standard and rate control are the key modes; the disc's guide.
fn hints(p: &mut [ParamSpec]) {
    hint(p, &["standard", "rate_control"], |s| s.key());
    hint(p, &["max_bitrate"], |s| {
        s.only_when(When::Is("rate_control", &["vbr"]))
    });
    hint(p, &["bitrate"], |s| s.typical(1.2, 2.6));
    hint(p, &["gop"], |s| {
        s.special(0.0, "auto (18 on 525, 15 on 625, 12 for film)")
    });
    disc_hints(p);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dvd::{Condition, Direction};
    use crate::mpeg::{Effort, OnError};
    use mrvs_core::Rational;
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
        assert_eq!(r.get(TYPE_ID).unwrap().category, Category::Format);
        let s = settings(&r.params_for(TYPE_ID, None, &[]).unwrap());
        assert_eq!(
            s,
            SvcdSettings {
                standard: None,
                wide: None,
                film: true,
                rate: RateControl {
                    mode: BitrateMode::Vbr,
                    bitrate: TARGET_BITRATE,
                    max_bitrate: TARGET_MAX_BITRATE,
                    vbv_bits: VBV_BITS,
                },
                player: PlayerOutput::Interlaced,
                cd: CdSettings {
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
                },
            }
        );
        let rental = settings(
            &r.params_for(
                TYPE_ID,
                Some("rental"),
                &[("bitrate", ParamValue::Float(1.5))],
            )
            .unwrap(),
        );
        assert_eq!(rental.cd.disc.direction, Direction::Random);
        assert_eq!(rental.rate.bitrate, 1_500_000);
        let burned = settings(&r.params_for(TYPE_ID, Some("burned"), &[]).unwrap());
        assert_eq!(burned.rate.mode, BitrateMode::Cbr);
        assert_eq!(burned.rate.max_bitrate, TARGET_BITRATE);
    }

    #[test]
    fn the_spec_follows_the_input() {
        let r = registry();
        let s = settings(&r.params_for(TYPE_ID, None, &[]).unwrap());
        let tff = Scan::Interlaced(FieldOrder::Tff);
        let pal = mpeg_spec(&s, &input(720, 576, tff, Rational::integer(25))).unwrap();
        assert_eq!(pal.codec, CodecId::Mpeg2Video);
        assert_eq!((pal.native.width, pal.native.height), (480, 576));
        assert_eq!(pal.native.scan, tff);
        assert_eq!(pal.native.par, Rational::new(18, 11));
        assert_eq!(pal.gop.length, 15);
        assert_eq!(pal.container, ContainerHint::Svcd);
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
        assert_eq!((ntsc.native.height, ntsc.gop.length), (480, 18));
        let film = mpeg_spec(
            &s,
            &input(1920, 1080, Scan::Progressive, Rational::integer(24)),
        )
        .unwrap();
        assert!(film.pulldown);
        assert_eq!(film.gop.length, 12);
        assert_eq!(film.native.par, Rational::new(20, 11), "HD input is 16:9");
        // 18 pictures is 36 fields, too long on 625.
        let long = SvcdSettings {
            standard: Some(DvdStandard::Pal),
            cd: CdSettings { gop: 18, ..s.cd },
            ..s
        };
        assert!(mpeg_spec(&long, &input(480, 576, tff, Rational::integer(25))).is_err());
    }
}
