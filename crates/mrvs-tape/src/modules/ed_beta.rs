//! `format.ed_beta`: an ED Beta deck recording its input and playing it back (SPEC §2.4), on the
//! shared colour-under deck implementation ([`super::colour_under`]) with the ED Beta parameter
//! set ([`crate::formats::betamax::ed_beta`]): Betamax's chroma, drum and Hi-Fi carriers with the
//! luma FM raised on metal tape, the ED Beta decks' classes and S-Video out.

use mrvs_core::module::{Category, ModuleDescriptor, ParamValue, Preset};

use super::colour_under::{Family, factory, hints, macros, params};

pub const TYPE_ID: &str = "format.ed_beta";

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "ED Beta",
        category: Category::Format,
        description: "An ED Beta deck (Sony, 1988) recording its input and playing it back: \
                      Betamax's colour-under chroma, transport and Hi-Fi carriers, with the luma \
                      FM raised to 6.8–9.3 MHz on metal tape (about 5.8 MHz of luma, some 460 \
                      lines); S-Video out, the ED Beta decks' comb Y/C split, TBC and \
                      digital noise reduction by deck class. Beta I and Beta II speeds on NTSC \
                      (525; 625 lines are hypothetical), up to 10 generations. Few ED Beta \
                      recordings have been measured: its figures are uncertain. The sound goes \
                      on Betamax's linear audio track (mono, or stereo with Dolby B) and on Beta \
                      Hi-Fi's FM carriers (stereo), with the output switch between them.",
        params: {
            let mut p = params(Family::EdBeta);
            hints(&mut p);
            p
        },
        presets: presets(),
        macros: macros(Family::EdBeta),
        factory: |p| factory(Family::EdBeta, p),
    }
}

fn presets() -> Vec<Preset> {
    let f = ParamValue::Float;
    let e = |id: &str| ParamValue::Enum(id.into());
    vec![
        Preset {
            id: "beta1_prosumer",
            name: "ED Beta at Beta I, EDV-9000 class",
            description: "An enthusiast's ED Beta recording at the faster speed on an \
                          EDV-9000-class deck with a line TBC: about as good as home analog \
                          tape got.",
            values: vec![
                ("speed", e("beta1")),
                ("tier", e("prosumer")),
                ("dropouts", f(0.5)),
                ("jitter", f(5.0)),
                ("wow", f(0.3)),
                ("audio_flutter", f(0.1)),
                ("switch_skew", f(0.3)),
            ],
        },
        Preset {
            id: "beta2",
            name: "ED Beta at Beta II",
            description: "An ED Beta recording at the usual speed, played over S-Video.",
            values: vec![("speed", e("beta2")), ("tier", e("consumer"))],
        },
        Preset {
            id: "aged_metal",
            name: "Aged metal tape",
            description: "An ED Beta metal tape from the late 1980s, played many times: \
                          dropouts, worn edges, worn heads.",
            values: vec![
                ("speed", e("beta2")),
                ("tier", e("consumer")),
                ("dropouts", f(10.0)),
                ("dropout_length", f(20.0)),
                ("edge_damage", f(2.0)),
                ("head_wear", f(0.3)),
            ],
        },
        Preset {
            id: "edit_dub",
            name: "Second-generation edit over S-Video",
            description: "An edit master copied once deck to deck over S-Video on ED Beta \
                          decks.",
            values: vec![
                ("speed", e("beta1")),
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
    use mrvs_core::module::Registry;

    use super::super::colour_under::{Spec, Tape, spec, typical};
    use super::*;
    use crate::deck::Tier;
    use crate::formats::betamax::BetaRecording;

    fn registry() -> Registry {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        r
    }

    fn spec_of(values: &[(&str, ParamValue)]) -> Spec {
        spec(
            Family::EdBeta,
            &registry().params_for(TYPE_ID, None, values).unwrap(),
        )
    }

    #[test]
    fn parameters_map_to_the_spec() {
        let e = |s: &str| ParamValue::Enum(s.into());
        let s = spec_of(&[]);
        assert_eq!(s.family, Family::EdBeta);
        assert!(s.yc_deck && s.svideo_out && !s.hq);
        assert_eq!((s.tape, s.speed.as_str()), (Tape::Standard, "beta2"));
        assert_eq!(s.beta, BetaRecording::default());
        assert_eq!(s.deck, Tier::Consumer.yc_deck());
        assert_eq!(s.settings.condition, typical(Family::Svhs));
        let s = spec_of(&[("speed", e("beta1")), ("tier", e("pro"))]);
        assert_eq!(s.speed, "beta1");
        assert_eq!(s.deck, Tier::Pro.yc_deck());
        // The AFM level, but no tape type, deck format, SuperBeta, Hi-Fi switch, HQ or ATF.
        let ids: Vec<&str> = registry()
            .get(TYPE_ID)
            .unwrap()
            .params
            .iter()
            .map(|p| p.id)
            .collect();
        assert!(ids.contains(&"afm"));
        for absent in ["tape_type", "deck", "superbeta", "hifi", "hq", "atf"] {
            assert!(!ids.contains(&absent), "{absent}");
        }
        assert!(
            registry()
                .params_for(TYPE_ID, None, &[("speed", e("beta3"))])
                .is_err()
        );
    }
}
