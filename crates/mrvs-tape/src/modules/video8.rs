//! `format.video8`: a Video8 deck or camcorder recording its input and playing it back (SPEC
//! §2.4), on the shared colour-under deck implementation ([`super::colour_under`]) with the
//! Video8 parameter set ([`crate::formats::eight_mm`]): MP or ME tape, SP and LP, a Video8
//! deck or a Hi8 deck playing the tape (S-Video out), and generations of dubbing; NTSC and PAL.

use mrvs_core::module::{Category, ModuleDescriptor, ParamValue, Preset};

use super::colour_under::{Family, factory, hints, macros, params};

pub const TYPE_ID: &str = "format.video8";

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Video8",
        category: Category::Format,
        description: "A Video8 deck or camcorder (IEC 60843) recording its input and playing it \
                      back: luma FM-modulated at 4.2–5.4 MHz (about 3 MHz of luma), chroma \
                      under at about 743 kHz (NTSC) or 732 kHz (PAL) with the line-by-line \
                      phase scheme that lets the comb cancel the neighbouring track's colour, \
                      the tape's head losses, crosstalk, noise and dropouts on MP or ME tape, \
                      the transport's timing errors, head wear and clogging, and playback \
                      through the comb, DOC, TBC and noise reduction by deck class, on a Video8 \
                      deck or a Hi8 deck (S-Video out). SP and LP on NTSC (525) and PAL (625), \
                      up to 10 generations. The sound is AFM: FM carriers under the luma (mono, \
                      or stereo), muting where the carrier is lost.",
        params: {
            let mut p = params(Family::Video8);
            hints(&mut p);
            p
        },
        presets: presets(),
        macros: macros(Family::Video8),
        factory: |p| factory(Family::Video8, p),
    }
}

fn presets() -> Vec<Preset> {
    let f = ParamValue::Float;
    let e = |id: &str| ParamValue::Enum(id.into());
    vec![
        Preset {
            id: "camcorder_sp",
            name: "Home camcorder, SP",
            description: "A Handycam recording at SP played back on the camcorder: soft and a \
                          little noisy, with the small transport's wobble.",
            values: vec![
                ("speed", e("sp")),
                ("tier", e("consumer")),
                ("jitter", f(40.0)),
                ("wow", f(2.0)),
                ("switch_skew", f(2.0)),
            ],
        },
        Preset {
            id: "camcorder_lp",
            name: "Home camcorder, LP",
            description: "A long-play camcorder recording: noisier and softer, with more \
                          crosstalk.",
            values: vec![
                ("speed", e("lp")),
                ("tier", e("consumer")),
                ("jitter", f(40.0)),
                ("wow", f(2.0)),
                ("switch_skew", f(2.0)),
            ],
        },
        Preset {
            id: "old_tape",
            name: "Old, worn tape",
            description: "A family tape from the attic, played many times: dropouts, worn \
                          edges and heads, a wobbly transport.",
            values: vec![
                ("speed", e("sp")),
                ("tier", e("consumer")),
                ("dropouts", f(15.0)),
                ("dropout_length", f(20.0)),
                ("edge_damage", f(2.0)),
                ("head_wear", f(0.4)),
                ("jitter", f(50.0)),
                ("wow", f(3.0)),
                ("switch_skew", f(2.5)),
            ],
        },
        Preset {
            id: "hi8_deck",
            name: "Video8 tape on a Hi8 deck",
            description: "An SP recording played on an EV-S9000-class Hi8 deck: comb Y/C, line \
                          TBC, digital noise reduction, out over S-Video.",
            values: vec![
                ("speed", e("sp")),
                ("deck", e("hi8")),
                ("tier", e("prosumer")),
                ("output", e("svideo")),
            ],
        },
        Preset {
            id: "dub",
            name: "Copy to another Video8 tape",
            description: "A camcorder tape copied once over composite to another Video8 deck: \
                          the colour smears and the noise builds.",
            values: vec![
                ("speed", e("sp")),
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

    fn spec_of(values: &[(&str, ParamValue)]) -> Spec {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        spec(
            Family::Video8,
            &r.params_for(TYPE_ID, None, values).unwrap(),
        )
    }

    #[test]
    fn parameters_map_to_the_spec() {
        let e = |s: &str| ParamValue::Enum(s.into());
        let s = spec_of(&[]);
        assert_eq!(s.family, Family::Video8);
        assert!(!s.yc_deck && !s.svideo_out && !s.hq);
        assert_eq!((s.tape, s.speed.as_str()), (Tape::Mp, "sp"));
        assert_eq!(s.deck, Tier::Consumer.deck());
        assert_eq!(s.settings.condition, typical(Family::Vhs));
        // ME sheds three times as many dropouts; a Hi8 deck takes the Hi8 classes.
        let base = s.settings.condition.dropouts_per_s;
        let me = spec_of(&[
            ("tape_type", e("me")),
            ("deck", e("hi8")),
            ("tier", e("prosumer")),
        ]);
        assert_eq!(me.tape, Tape::Me);
        assert_eq!(me.settings.condition.dropouts_per_s, 3.0 * base);
        assert!(me.yc_deck);
        assert_eq!(me.deck, Tier::Prosumer.yc_deck());
    }
}
