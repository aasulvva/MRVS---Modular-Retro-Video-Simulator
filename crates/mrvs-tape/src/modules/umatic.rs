//! `format.umatic`: a U-matic deck recording its input and playing it back (SPEC §2.4), on the
//! shared colour-under deck implementation ([`super::colour_under`]) with the U-matic parameter
//! set ([`crate::formats::umatic`]): Low Band, High Band and SP, guard bands instead of azimuth,
//! and generations of dubbing; NTSC and PAL.

use mrvs_core::module::{Category, ModuleDescriptor, ParamValue, Preset};

use super::colour_under::{Family, factory, hints, macros, params};

pub const TYPE_ID: &str = "format.umatic";

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "U-matic",
        category: Category::Format,
        description: "A U-matic deck recording its input and playing it back: luma \
                      FM-modulated at 3.8–5.4 MHz on Low Band (4.8–6.4 MHz on High Band, \
                      5.6–7.2 MHz on SP; about 3.2 MHz of luma on Low Band, 4.2 MHz on the \
                      others), chroma under at about 688 kHz (924 kHz on PAL High Band and SP), \
                      tracks kept apart by guard bands instead of the heads' azimuth (no \
                      crosstalk, no phase scheme, no comb), the tape's head losses, noise and \
                      dropouts, the transport's timing errors, head wear and clogging, and \
                      playback through DOC, TBC and noise reduction by deck class, from an \
                      industrial deck to a broadcast BVU. The final tape can play on a deck \
                      of another band (a Low Band deck plays High Band in black and white). \
                      NTSC (525) and PAL (625), up to 10 generations. The sound goes on the \
                      two linear audio tracks.",
        params: {
            let mut p = params(Family::Umatic);
            hints(&mut p);
            p
        },
        presets: presets(),
        macros: macros(Family::Umatic),
        factory: |p| factory(Family::Umatic, p),
    }
}

fn presets() -> Vec<Preset> {
    let f = ParamValue::Float;
    let e = |id: &str| ParamValue::Enum(id.into());
    vec![
        Preset {
            id: "lb_industrial",
            name: "Low Band, industrial deck",
            description: "A Low Band recording played on an industrial deck without a TBC: a \
                          school's or a corporate video department's tape, soft with smeared \
                          colour.",
            values: vec![("band", e("low")), ("tier", e("consumer"))],
        },
        Preset {
            id: "hb_broadcast",
            name: "High Band, broadcast deck",
            description: "A PAL High Band (BVU) news recording played on a broadcast deck \
                          with a full TBC: sharper, and steady. Needs a 625-line (PAL) input: \
                          High Band was a PAL format.",
            values: vec![
                ("band", e("high")),
                ("tier", e("pro")),
                ("jitter", f(10.0)),
                ("wow", f(0.5)),
                ("audio_flutter", f(0.1)),
                ("switch_skew", f(0.5)),
            ],
        },
        Preset {
            id: "sp_broadcast",
            name: "SP, broadcast deck",
            description: "An SP recording on a broadcast deck with a full TBC: U-matic at its \
                          best, an ENG camera's tape of the late 1980s.",
            values: vec![
                ("band", e("sp")),
                ("tier", e("pro")),
                ("jitter", f(10.0)),
                ("wow", f(0.5)),
                ("audio_flutter", f(0.1)),
                ("switch_skew", f(0.5)),
            ],
        },
        Preset {
            id: "no_tbc",
            name: "Played without a TBC",
            description: "An old Low Band tape on a tired industrial deck without a TBC: the \
                          top of the picture flags sideways, the head switch tears the bottom \
                          lines, verticals wobble.",
            values: vec![
                ("band", e("low")),
                ("tier", e("consumer")),
                ("tension", f(6.0)),
                ("switch_skew", f(4.0)),
                ("jitter", f(60.0)),
                ("wow", f(3.0)),
                ("audio_flutter", f(0.5)),
                ("dropouts", f(8.0)),
                ("head_wear", f(0.3)),
            ],
        },
        Preset {
            id: "dub",
            name: "Copy to another U-matic deck",
            description: "A Low Band tape copied once to another U-matic deck over the dub \
                          link (Y/688), as edit suites did: the noise builds, but the colour \
                          stays under and keeps more of its detail than over composite.",
            values: vec![
                ("band", e("low")),
                ("tier", e("consumer")),
                ("generations", ParamValue::Int(2)),
                ("dub_link", e("dub")),
            ],
        },
        Preset {
            id: "hb_on_lb",
            name: "High Band tape on a Low Band deck",
            description: "A PAL High Band (BVU) tape played on an industrial Low Band deck: \
                          the deck finds no colour-under where it looks, so the picture is \
                          black and white, and softer through the Low Band deck's low-pass. \
                          Needs a 625-line (PAL) input.",
            values: vec![
                ("band", e("high")),
                ("deck", e("low")),
                ("tier", e("consumer")),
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
    use crate::formats::umatic::UmaticBand;

    fn registry() -> Registry {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        r
    }

    fn spec_of(values: &[(&str, ParamValue)]) -> Spec {
        spec(
            Family::Umatic,
            &registry().params_for(TYPE_ID, None, values).unwrap(),
        )
    }

    #[test]
    fn parameters_map_to_the_spec() {
        let e = |s: &str| ParamValue::Enum(s.into());
        let s = spec_of(&[]);
        assert_eq!(s.family, Family::Umatic);
        assert!(!s.yc_deck && !s.svideo_out && !s.hq);
        assert_eq!((s.tape, s.speed.as_str()), (Tape::Standard, "std"));
        assert_eq!(s.band, UmaticBand::Low);
        assert_eq!(s.deck, Tier::Consumer.deck());
        assert_eq!(s.settings.condition, typical(Family::Umatic));
        assert_eq!(spec_of(&[("band", e("high"))]).band, UmaticBand::High);
        assert_eq!(spec_of(&[("band", e("sp"))]).band, UmaticBand::Sp);
        assert_eq!(s.umatic_deck, None);
        for (id, band) in [
            ("low", UmaticBand::Low),
            ("high", UmaticBand::High),
            ("sp", UmaticBand::Sp),
        ] {
            assert_eq!(spec_of(&[("deck", e(id))]).umatic_deck, Some(band));
        }
        // A U-matic deck isn't another format's Y/C deck.
        assert!(!spec_of(&[("deck", e("high"))]).yc_deck);
        // No speed, tape type, HQ, tones or Betamax switches.
        let r = registry();
        let ids: Vec<&str> = r
            .get(TYPE_ID)
            .unwrap()
            .params
            .iter()
            .map(|p| p.id)
            .collect();
        assert!(ids.contains(&"band") && ids.contains(&"deck"));
        for absent in [
            "speed",
            "tape_type",
            "hq",
            "afm",
            "atf",
            "superbeta",
            "hifi",
            "comb",
        ] {
            assert!(!ids.contains(&absent), "{absent}");
        }
        // Only U-matic has a band.
        let vhs = r.get(super::super::vhs::TYPE_ID).unwrap();
        assert!(vhs.params.iter().all(|p| p.id != "band"));
    }

    /// #233: the heavier transport's jitter, wow and flutter are a good home deck's, its
    /// head-switch skew an ordinary one's; a new node is at "Ordinary", the broadcast presets at
    /// "Good deck", the no-TBC preset worse than the defaults.
    #[test]
    fn transport_defaults_are_its_own() {
        let (u, vhs) = (typical(Family::Umatic), typical(Family::Vhs));
        assert!(u.jitter_ns < vhs.jitter_ns && u.wow_us < vhs.wow_us);
        assert_eq!(u.switch_skew_us, vhs.switch_skew_us);
        assert_eq!(u.tension_us, vhs.tension_us);
        let r = registry();
        let d = r.get(TYPE_ID).unwrap();
        let transport = d.macros.iter().find(|m| m.id == "transport").unwrap();
        let params = |values: &[(&str, ParamValue)]| r.params_for(TYPE_ID, None, values).unwrap();
        let defaults = params(&[]);
        assert_eq!(defaults.f64("audio_flutter"), 0.15);
        assert_eq!(transport.level(&defaults), Some(2));
        for preset in presets() {
            let p = params(&preset.values);
            match preset.id {
                "hb_broadcast" | "sp_broadcast" => {
                    assert_eq!(transport.level(&p), Some(1), "{}", preset.id);
                }
                "no_tbc" => {
                    for id in ["jitter", "wow", "audio_flutter", "switch_skew", "tension"] {
                        assert!(p.f64(id) > defaults.f64(id), "no_tbc {id}");
                    }
                }
                _ => {}
            }
        }
    }
}
