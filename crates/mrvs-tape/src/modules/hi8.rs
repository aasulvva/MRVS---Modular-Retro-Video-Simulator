//! `format.hi8`: a Hi8 deck or camcorder recording its input and playing it back (SPEC §2.4),
//! on the shared colour-under deck implementation ([`super::colour_under`]) with the Hi8
//! parameter set ([`crate::formats::eight_mm`]): Video8's chroma, transport and tape damage
//! (with a good deck's transport defaults) with the luma FM carriers raised, MP or ME tape, Hi8's deck classes and S-Video out.

use mrvs_core::module::{Category, ModuleDescriptor, ParamValue, Preset};

use super::colour_under::{Family, factory, hints, macros, params};

pub const TYPE_ID: &str = "format.hi8";

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Hi8",
        category: Category::Format,
        description: "A Hi8 deck or camcorder (IEC 60843) recording its input and playing it \
                      back: Video8's colour-under chroma, transport and tape damage, with the \
                      luma FM carriers raised to 5.7–7.7 MHz (about 5 MHz of luma, over 400 \
                      lines); MP or ME tape, S-Video out, the Hi8 decks' comb Y/C split, TBC \
                      and digital noise reduction by deck class. SP and LP on NTSC (525) and \
                      PAL (625), up to 10 generations. The sound is AFM: FM carriers under the \
                      luma (stereo, or mono), muting where the carrier is lost.",
        params: {
            let mut p = params(Family::Hi8);
            hints(&mut p);
            p
        },
        presets: presets(),
        macros: macros(Family::Hi8),
        factory: |p| factory(Family::Hi8, p),
    }
}

fn presets() -> Vec<Preset> {
    let f = ParamValue::Float;
    let e = |id: &str| ParamValue::Enum(id.into());
    vec![
        Preset {
            id: "pro_me",
            name: "Hi8 ME on a professional deck",
            description: "A fresh ME tape recorded and played at SP on an EVO-9850-class edit \
                          deck with a full TBC: about as good as Hi8 gets.",
            values: vec![
                ("speed", e("sp")),
                ("tape_type", e("me")),
                ("tier", e("pro")),
                ("dropouts", f(0.2)),
                ("jitter", f(5.0)),
                ("wow", f(0.3)),
                ("switch_skew", f(0.3)),
                ("chroma_delay", f(0.0)),
            ],
        },
        Preset {
            id: "camcorder_mp",
            name: "Hi8 camcorder, MP tape",
            description: "A Hi8 Handycam recording at SP on MP tape, played on the camcorder \
                          over S-Video: sharper than Video8, with its wobble.",
            values: vec![
                ("speed", e("sp")),
                ("tape_type", e("mp")),
                ("tier", e("consumer")),
                ("jitter", f(30.0)),
                ("wow", f(1.5)),
                ("switch_skew", f(1.5)),
            ],
        },
        Preset {
            id: "aged_me",
            name: "Aged ME tape",
            description: "An ME tape twenty years on: its thin coating shedding, dropouts \
                          everywhere.",
            values: vec![
                ("speed", e("sp")),
                ("tape_type", e("me")),
                ("tier", e("consumer")),
                ("dropouts", f(10.0)),
                ("dropout_length", f(25.0)),
                ("edge_damage", f(2.0)),
            ],
        },
        Preset {
            id: "camcorder_lp",
            name: "Hi8 camcorder, LP",
            description: "A long-play Hi8 recording: noisier, with more crosstalk.",
            values: vec![("speed", e("lp")), ("tier", e("consumer"))],
        },
        Preset {
            id: "edit_dub",
            name: "Second-generation edit over S-Video",
            description: "An edit master copied once deck to deck over S-Video on Hi8 editing \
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
    use mrvs_core::module::Registry;

    use super::super::colour_under::{Spec, Tape, spec, typical};
    use super::*;
    use crate::deck::Tier;

    fn spec_of(values: &[(&str, ParamValue)]) -> Spec {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        spec(Family::Hi8, &r.params_for(TYPE_ID, None, values).unwrap())
    }

    #[test]
    fn parameters_map_to_the_spec() {
        let e = |s: &str| ParamValue::Enum(s.into());
        let s = spec_of(&[]);
        assert_eq!(s.family, Family::Hi8);
        assert!(s.yc_deck && s.svideo_out && !s.hq);
        assert_eq!(s.tape, Tape::Mp);
        assert_eq!(s.deck, Tier::Consumer.yc_deck());
        assert_eq!(s.settings.condition, typical(Family::Svhs));
        let base = s.settings.condition.dropouts_per_s;
        let me = spec_of(&[("tape_type", e("me")), ("tier", e("pro"))]);
        assert_eq!(me.settings.condition.dropouts_per_s, 3.0 * base);
        assert_eq!(me.deck, Tier::Pro.yc_deck());
        assert!(me.settings.cnr);
    }
}
