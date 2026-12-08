//! `format.vcd`: Video CD (SPEC §2.4), around the MPEG engine ([`crate::mpeg`]): MPEG-1 SIF at
//! a constant 1.15 Mbit/s under the White Book's rules ([`crate::formats::vcd`]), on a CD's
//! Mode 2 Form 2 sectors with no error correction but CIRC ([`crate::dvd`]), and the player
//! ([`super::cd`]).

use mrvs_core::module::{
    Category, EnumOption, Macro, Module, ModuleDescriptor, ModuleError, ParamSpec, ParamValue,
    Params, Preset, hint,
};
use mrvs_core::signal::{CodecId, ContainerHint, FrameFormat, Scan};
use mrvs_video::digital::Fit;
use mrvs_video::modules::opt;
use mrvs_video::modules::settings::choice;

use super::cd::{
    CdModule, CdSettings, RECORDING, cd_settings, disc_hints, disc_macro, disc_params,
    disc_presets, encoding_params,
};
use super::dvd::is_film_rate;
use crate::dvd::layout::VCD;
use crate::formats::dvd::DvdStandard;
use crate::formats::vcd::{BITRATE, VBV_BITS, native, usual_gop};
use crate::mpeg::{BitrateMode, Gop, MpegSpec, RateControl};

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

fn params() -> Vec<ParamSpec> {
    let mut p = vec![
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
    ];
    p.extend(encoding_params(
        "Pictures from one I-picture to the next. 0 is auto: 18 on 525, 15 on 625, as \
         FFmpeg's Video CD target has it.",
    ));
    p.extend(disc_params());
    p
}

/// Simple mode's scale: the disc's wear.
fn macros() -> Vec<Macro> {
    vec![disc_macro()]
}

fn presets() -> Vec<Preset> {
    let e = |id: &str| ParamValue::Enum(id.into());
    let mut p = vec![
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
    ];
    p.extend(disc_presets());
    p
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
    pub cd: CdSettings,
}

pub fn settings(params: &Params) -> VcdSettings {
    VcdSettings {
        standard: match params.enum_id("standard") {
            "525" => Some(DvdStandard::Ntsc),
            "625" => Some(DvdStandard::Pal),
            _ => None,
        },
        film: params.enum_id("film") != "off",
        cd: cd_settings(params),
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
    let gop = match s.cd.gop {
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
            b_frames: s.cd.b_frames,
            closed: s.cd.closed,
        },
        two_pass: s.cd.two_pass,
        effort: s.cd.effort,
        pulldown: false,
        player: s.cd.player,
        on_error: s.cd.on_error,
        video_format: None,
        fit: Fit::Pad,
        psf: false,
        level: None,
        container: ContainerHint::Vcd,
    })
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    let s = settings(params);
    Ok(Box::new(CdModule::new(
        "Video CD",
        &VCD,
        &s.cd,
        move |input| mpeg_spec(&s, input),
    )))
}

/// The standard is the key mode; the disc's guide.
fn hints(p: &mut [ParamSpec]) {
    hint(p, &["standard"], |s| s.key());
    hint(p, &["gop"], |s| {
        s.special(0.0, "auto (18 on 525, 15 on 625)")
    });
    disc_hints(p);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dvd::{Condition, Direction};
    use crate::mpeg::{Effort, OnError, PlayerOutput};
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
                cd: CdSettings {
                    gop: 0,
                    b_frames: 2,
                    closed: true,
                    two_pass: false,
                    effort: Effort::Authoring,
                    player: PlayerOutput::Tv,
                    on_error: OnError::Skip,
                    disc: Condition {
                        scratches: 3,
                        ..Condition::default()
                    },
                    position: 0.0,
                },
            }
        );
        // Disc presets leave the encoding alone, so they combine with the encoder's.
        let rental = r
            .params_for(TYPE_ID, Some("rental"), &[("b_frames", ParamValue::Int(0))])
            .unwrap();
        let rental = settings(&rental);
        assert_eq!(rental.cd.disc.direction, Direction::Random);
        assert_eq!(rental.cd.b_frames, 0);
        let burned = settings(&r.params_for(TYPE_ID, Some("burned"), &[]).unwrap());
        assert_eq!(
            (burned.cd.effort, burned.cd.b_frames),
            (Effort::Realtime, 0)
        );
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
            standard: Some(DvdStandard::Pal),
            cd: CdSettings { gop: 18, ..s.cd },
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
