//! `format.svhs`: an S-VHS deck recording its input and playing it back (SPEC §2.4). It is the
//! shared colour-under deck implementation ([`super::colour_under`]) on the S-VHS parameter
//! set ([`crate::formats::svhs`]): VHS's tape condition, transport, heads, dubbing and Simple
//! mode scales (with a good deck's transport defaults), S-VHS's deck classes, S-Video out by default, and S-VHS ET (VHS tape).

use mrvs_core::module::{Category, ModuleDescriptor, ParamValue, Preset};

use super::colour_under::{Family, factory, hints, macros, params};

pub const TYPE_ID: &str = "format.svhs";

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "S-VHS",
        category: Category::Format,
        description: "An S-VHS deck (IEC 60774-3) recording its input and playing it back: VHS's \
                      colour-under chroma, transport and tape damage, with the luma FM carriers \
                      raised to 5.4–7.0 MHz (about 5 MHz of luma, over 400 lines) and a \
                      sub-emphasis; S-VHS tape or VHS tape (S-VHS ET), S-Video out, the S-VHS \
                      decks' comb Y/C split, TBC and digital noise reduction by deck class. SP, \
                      LP and EP on NTSC and PAL-M (525) and PAL, PAL-N and MESECAM (625), up \
                      to 10 generations. The sound goes on VHS's linear audio track (mono, or \
                      stereo with Dolby B) and on VHS Hi-Fi's FM carriers (stereo; on by \
                      default), with the output switch between them.",
        params: {
            let mut p = params(Family::Svhs);
            hints(&mut p);
            p
        },
        presets: presets(),
        macros: macros(Family::Svhs),
        factory: |p| factory(Family::Svhs, p),
    }
}

fn presets() -> Vec<Preset> {
    let f = ParamValue::Float;
    let e = |id: &str| ParamValue::Enum(id.into());
    vec![
        Preset {
            id: "studio_sp",
            name: "Fresh S-VHS tape on a professional deck",
            description: "A new S-VHS tape recorded and played at SP on an edit deck with a full \
                          TBC and noise reduction: about as good as S-VHS gets, with stereo linear \
                          sound (Dolby B) at a manual record level.",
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
            name: "Home S-VHS recording, SP",
            description: "An SP recording on a home S-VHS deck, out over S-Video: sharper than \
                          VHS, with VHS's colour.",
            values: vec![("speed", e("sp")), ("tier", e("consumer"))],
        },
        Preset {
            id: "jvc_deck",
            name: "S-VHS editing deck with TBC and NR, SP",
            description: "A JVC-style S-VHS editing deck: 2H comb, line TBC and digital noise \
                          reduction.",
            values: vec![("speed", e("sp")), ("tier", e("prosumer"))],
        },
        Preset {
            id: "et",
            name: "S-VHS ET (on VHS tape), SP",
            description: "S-VHS recorded on an ordinary VHS tape: the detail is there, with more \
                          noise and dropouts and a lower white clip.",
            values: vec![
                ("speed", e("sp")),
                ("tier", e("consumer")),
                ("tape_type", e("vhs")),
            ],
        },
        Preset {
            id: "home_ep",
            name: "Home S-VHS recording, EP (NTSC)",
            description: "A six-hour EP recording on S-VHS: noisier, with more crosstalk and \
                          dropouts.",
            values: vec![
                ("speed", e("ep")),
                ("tier", e("consumer")),
                ("dropouts", f(4.0)),
            ],
        },
        Preset {
            id: "camcorder",
            name: "S-VHS-C camcorder tape",
            description: "An S-VHS-C camcorder's recording played on a home S-VHS deck: the \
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
            id: "edit_dub",
            name: "Second-generation edit over S-Video",
            description: "An edit master copied once deck to deck over S-Video on S-VHS editing \
                          decks.",
            values: vec![
                ("speed", e("sp")),
                ("tier", e("prosumer")),
                ("generations", ParamValue::Int(2)),
                ("dub_link", e("svideo")),
                ("picture", e("edit")),
            ],
        },
    ]
}

#[cfg(test)]
mod tests {
    use crate::deck::DubLink;
    use mrvs_core::module::Registry;

    use super::super::colour_under::{Spec, Tape, spec, typical};
    use super::*;
    use crate::deck::Tier;

    fn spec_of(values: &[(&str, ParamValue)]) -> Spec {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        spec(Family::Svhs, &r.params_for(TYPE_ID, None, values).unwrap())
    }

    #[test]
    fn parameters_map_to_the_spec() {
        let e = |s: &str| ParamValue::Enum(s.into());
        let s = spec_of(&[]);
        assert_eq!(s.family, Family::Svhs);
        assert!(s.yc_deck && s.svideo_out && !s.hq);
        assert_eq!(s.tape, Tape::Standard);
        assert_eq!(s.deck, Tier::Consumer.yc_deck());
        assert!(!s.settings.cnr);
        // A better transport than VHS's defaults.
        let c = &s.settings.condition;
        assert_eq!(*c, typical(Family::Svhs));
        assert_eq!((c.jitter_ns, c.wow_us, c.switch_skew_us), (10.0, 0.5, 0.5));
        assert_eq!(s.dub.link, DubLink::Composite);
        let base = s.settings.condition.dropouts_per_s;
        let et = spec_of(&[("tape_type", e("vhs")), ("tier", e("pro"))]);
        assert_eq!(et.tape, Tape::Et);
        assert_eq!(et.settings.condition.dropouts_per_s, 2.0 * base);
        assert_eq!(et.deck, Tier::Pro.yc_deck());
        assert!(et.deck.ynr && et.settings.cnr);
    }
}
