//! `format.betamax`: a Betamax deck recording its input and playing it back (SPEC §2.4), on the
//! shared colour-under deck implementation ([`super::colour_under`]) with the Betamax parameter
//! set ([`crate::formats::betamax`]): Beta I, II and III, SuperBeta, a Beta Hi-Fi deck's AFM
//! carriers, and generations of dubbing; NTSC and PAL.

use mrvs_core::module::{Category, ModuleDescriptor, ParamValue, Preset};

use super::colour_under::{Family, factory, hints, macros, params};

pub const TYPE_ID: &str = "format.betamax";

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Betamax",
        category: Category::Format,
        description: "A Betamax deck recording its input and playing it back: luma \
                      FM-modulated at 3.6–4.8 MHz (NTSC; 3.8–5.2 MHz on PAL and Beta Hi-Fi \
                      decks, 4.75–6.15 MHz on SuperBeta; about 3 MHz of luma), chroma under at \
                      about 688 kHz with the line-by-line phase scheme (\"PI\" on NTSC, a \
                      track offset on PAL) that lets the comb cancel the neighbouring track's \
                      colour, the tape's head losses, crosstalk, noise and dropouts, the \
                      transport's timing errors, head wear and clogging, and playback through \
                      the comb, DOC, TBC and noise reduction by deck class. Beta I, II and III \
                      on NTSC (525), Beta on PAL (625), up to 10 generations; an ED Beta deck \
                      plays the tape with S-Video out. The sound goes on the linear audio track \
                      (mono, or stereo with Dolby B), and on a Beta Hi-Fi deck on FM carriers \
                      too (stereo), with the output switch between them.",
        params: {
            let mut p = params(Family::Betamax);
            hints(&mut p);
            p
        },
        presets: presets(),
        macros: macros(Family::Betamax),
        factory: |p| factory(Family::Betamax, p),
    }
}

fn presets() -> Vec<Preset> {
    let f = ParamValue::Float;
    let b = ParamValue::Bool;
    let e = |id: &str| ParamValue::Enum(id.into());
    vec![
        Preset {
            id: "home_beta2",
            name: "Home deck, Beta II",
            description: "A family's Betamax deck recording at Beta II: a little cleaner than \
                          VHS at SP.",
            values: vec![("speed", e("beta2")), ("tier", e("consumer"))],
        },
        Preset {
            id: "beta3",
            name: "Long play, Beta III",
            description: "A Beta III recording: noisier and softer, with more crosstalk. \
                          Needs a 525-line (NTSC) input: PAL Betamax had one speed.",
            values: vec![("speed", e("beta3")), ("tier", e("consumer"))],
        },
        Preset {
            id: "superbeta_hifi",
            name: "SuperBeta Hi-Fi at Beta I",
            description: "An enthusiast's \"Beta Is\" recording (NTSC): SuperBeta's raised \
                          carrier at the fastest speed on a Beta Hi-Fi deck, the best home \
                          Betamax picture. Needs a 525-line (NTSC) input: PAL had neither \
                          Beta I nor SuperBeta.",
            values: vec![
                ("speed", e("beta1")),
                ("superbeta", b(true)),
                ("hifi", b(true)),
                ("tier", e("prosumer")),
                ("jitter", f(10.0)),
                ("wow", f(0.5)),
                ("audio_flutter", f(0.15)),
                ("switch_skew", f(0.5)),
            ],
        },
        Preset {
            id: "old_tape",
            name: "Old, worn tape",
            description: "A Betamax tape from the attic, played many times: dropouts, worn \
                          edges and heads, a wobbly transport.",
            values: vec![
                ("speed", e("beta2")),
                ("tier", e("consumer")),
                ("dropouts", f(15.0)),
                ("dropout_length", f(20.0)),
                ("edge_damage", f(2.0)),
                ("head_wear", f(0.4)),
                ("jitter", f(50.0)),
                ("wow", f(3.0)),
                ("audio_flutter", f(0.7)),
                ("switch_skew", f(2.5)),
            ],
        },
        Preset {
            id: "dub",
            name: "Copy to another Betamax deck",
            description: "A Beta II tape copied once over composite to another Betamax deck: \
                          the colour smears and the noise builds.",
            values: vec![
                ("speed", e("beta2")),
                ("tier", e("consumer")),
                ("generations", ParamValue::Int(2)),
                ("dub_link", e("composite")),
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

    fn spec_of(values: &[(&str, ParamValue)]) -> Spec {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        spec(
            Family::Betamax,
            &r.params_for(TYPE_ID, None, values).unwrap(),
        )
    }

    #[test]
    fn parameters_map_to_the_spec() {
        let e = |s: &str| ParamValue::Enum(s.into());
        let s = spec_of(&[]);
        assert_eq!(s.family, Family::Betamax);
        assert!(!s.yc_deck && !s.svideo_out && !s.hq);
        assert_eq!((s.tape, s.speed.as_str()), (Tape::Standard, "beta2"));
        assert_eq!(s.beta, BetaRecording::default());
        assert_eq!(s.deck, Tier::Consumer.deck());
        assert_eq!(s.settings.condition, typical(Family::Vhs));
        let s = spec_of(&[
            ("speed", e("beta1")),
            ("superbeta", ParamValue::Bool(true)),
            ("hifi", ParamValue::Bool(true)),
            ("afm", ParamValue::Float(2.0)),
        ]);
        assert_eq!(s.speed, "beta1");
        assert_eq!(
            s.beta,
            BetaRecording {
                superbeta: true,
                hifi: true
            }
        );
        assert_eq!(s.settings.afm, 2.0);
        // An ED Beta deck playing the Beta tape: S-Video, and its classes.
        let s = spec_of(&[("deck", e("ed_beta")), ("tier", e("prosumer"))]);
        assert!(s.yc_deck && !s.svideo_out);
        assert_eq!(s.deck, Tier::Prosumer.yc_deck());
        // No tape type, HQ or ATF.
        let r = {
            let mut r = Registry::new();
            super::super::register(&mut r).unwrap();
            r
        };
        let ids: Vec<&str> = r
            .get(TYPE_ID)
            .unwrap()
            .params
            .iter()
            .map(|p| p.id)
            .collect();
        for absent in ["tape_type", "hq", "atf"] {
            assert!(!ids.contains(&absent), "{absent}");
        }
    }
}
