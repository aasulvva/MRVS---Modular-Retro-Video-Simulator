//! `format.vhs`: a VHS deck recording its input and playing it back (SPEC §2.4), on the shared
//! colour-under deck implementation ([`super::colour_under`]): the tape's condition, the deck's
//! tier, VHS HQ, VHS on an S-VHS deck, and generations of dubbing; NTSC, PAL, PAL-M, PAL-N and
//! MESECAM.

use mrvs_core::module::{Category, ModuleDescriptor, ParamValue, Preset};

use super::colour_under::{Family, factory, hints, macros, params};

pub const TYPE_ID: &str = "format.vhs";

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
                      the HQ option, up to 10 generations. The sound goes on the linear audio \
                      track (mono, or stereo with Dolby B), and on a Hi-Fi deck on FM carriers \
                      too (VHS Hi-Fi, stereo), with the output switch between them.",
        params: {
            let mut p = params(Family::Vhs);
            hints(&mut p);
            p
        },
        presets: presets(),
        macros: macros(Family::Vhs),
        factory: |p| factory(Family::Vhs, p),
    }
}

fn presets() -> Vec<Preset> {
    let f = ParamValue::Float;
    let e = |id: &str| ParamValue::Enum(id.into());
    vec![
        Preset {
            id: "studio_sp",
            name: "Fresh SP tape on a professional deck",
            description: "A new tape recorded and played at SP on an edit deck with a TBC: about as good as VHS gets, with stereo linear sound (Dolby B) at a manual record level.",
            values: vec![
                ("speed", e("sp")),
                ("tier", e("pro")),
                ("audio_track", e("stereo")),
                ("audio_alc", ParamValue::Bool(false)),
                ("dropouts", f(0.2)),
                ("jitter", f(10.0)),
                ("wow", f(0.3)),
                ("audio_flutter", f(0.1)),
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
            id: "hifi_sp",
            name: "VHS Hi-Fi deck, SP",
            description: "An SP recording on a Hi-Fi HQ home deck: the picture of a good VHS, with near-CD stereo sound from the Hi-Fi carriers (and the faint head-switch buzz under quiet passages).",
            values: vec![
                ("speed", e("sp")),
                ("tier", e("prosumer")),
                ("hq", ParamValue::Bool(true)),
                ("hifi", ParamValue::Bool(true)),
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
                ("audio_flutter", f(0.7)),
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
                ("audio_flutter", f(1.5)),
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
                ("audio_flutter", f(0.5)),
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
                ("audio_flutter", f(0.6)),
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
