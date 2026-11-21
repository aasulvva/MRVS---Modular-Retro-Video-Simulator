//! #142: Simple mode's macros. Each level is legal and recognised once set, the levels get
//! monotonically worse, level 0 is clean (at least as clean as the defaults), and a module's
//! defaults sit on a level, so a new node doesn't open as "Custom".

use mrvs_core::module::{LEVELS, Macro, ModuleDescriptor, ParamValue, Params};
use mrvs_frontend::registry;

/// The macros each module must have.
const EXPECTED: &[(&str, &[&str])] = &[
    ("format.vhs", &["tape", "transport", "heads"]),
    ("format.minidv", &["tape", "heads"]),
    ("format.digital8", &["tape", "heads"]),
    ("format.dvd", &["disc"]),
    ("signal.rf", &["reception", "ghosting", "electrical_noise"]),
    ("input.analog_video", &["bandwidth"]),
    ("signal.composite", &["quality", "bandwidth"]),
    ("signal.svideo", &["quality", "bandwidth"]),
    ("signal.ypbpr", &["quality", "bandwidth"]),
    ("signal.rgb", &["quality", "bandwidth"]),
];

#[test]
fn the_modules_have_their_macros() {
    let registry = registry();
    for (type_id, ids) in EXPECTED {
        let d = registry.get(type_id).unwrap();
        let have: Vec<&str> = d.macros.iter().map(|m| m.id).collect();
        assert_eq!(have, *ids, "{type_id}");
    }
}

/// The defaults and every preset: the settings a macro is used on.
fn bases(d: &ModuleDescriptor) -> Vec<(String, Params)> {
    let defaults = Params::defaults(&d.params);
    let mut out = vec![("defaults".to_string(), defaults.clone())];
    for p in &d.presets {
        let mut params = defaults.clone();
        params.apply_preset(p).unwrap();
        out.push((format!("preset `{}`", p.id), params));
    }
    out
}

/// A numeric value, `None` for a parameter's special value ("none", "as it comes", "auto"):
/// the clean end of its scale.
fn number(params: &Params, id: &str, value: &ParamValue) -> Option<f64> {
    let spec = params.specs().iter().find(|s| s.id == id).unwrap();
    let v = match value {
        ParamValue::Float(v) => *v,
        ParamValue::Int(v) => *v as f64,
        other => panic!("{id}: a macro sets numbers, not {other:?}"),
    };
    match spec.hints.special {
        Some(s) if s.value == v => None,
        _ => Some(v),
    }
}

fn check(d: &ModuleDescriptor, m: &Macro, what: &str, base: &Params) -> Vec<String> {
    let mut wrong = Vec::new();
    let at = |level| m.values_at(base, level);
    for level in 0..LEVELS {
        let mut p = base.clone();
        if let Err(e) = p.apply_macro(m, level) {
            wrong.push(format!("level {level}: {e}"));
            continue;
        }
        if m.level(&p) != Some(level) {
            wrong.push(format!("level {level} set reads as {:?}", m.level(&p)));
        }
    }
    if at(0) == at(LEVELS - 1) {
        wrong.push("level 0 and 7 are the same".into());
    }
    for id in m.params {
        // The levels that set it, in order.
        let values: Vec<(usize, Option<f64>)> = (0..LEVELS)
            .filter_map(|l| {
                at(l)
                    .into_iter()
                    .find(|(i, _)| i == id)
                    .map(|(_, v)| (l, number(base, id, &v)))
            })
            .collect();
        // The special value only at the clean end, then numbers that only ever get worse.
        let numbers: Vec<f64> = values.iter().filter_map(|(_, v)| *v).collect();
        let first_number = values.iter().position(|(_, v)| v.is_some());
        if let Some(i) = first_number
            && values[i..].iter().any(|(_, v)| v.is_none())
        {
            wrong.push(format!("{id}: its special value after a number"));
        }
        let worse = match (numbers.first(), numbers.last()) {
            (Some(a), Some(b)) if b > a => 1.0,
            (Some(a), Some(b)) if b < a => -1.0,
            _ => 0.0,
        };
        if numbers.windows(2).any(|w| (w[1] - w[0]) * worse < 0.0) {
            wrong.push(format!("{id}: not monotonic: {numbers:?}"));
        }
        // Level 0 at least as clean as the defaults.
        let defaults = Params::defaults(&d.params);
        if let Some((0, clean)) = values.first().copied() {
            let default = number(&defaults, id, defaults.get(id).unwrap());
            let fine = match (clean, default) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some(c), Some(d)) => (d - c) * worse >= 0.0,
            };
            if !fine {
                wrong.push(format!(
                    "{id}: level 0 ({clean:?}) is worse than the default ({default:?})"
                ));
            }
        }
    }
    wrong
        .into_iter()
        .map(|w| format!("{} {} ({what}): {w}", d.type_id, m.id))
        .collect()
}

#[test]
fn every_macros_levels_are_legal_monotonic_and_clean_at_0() {
    let registry = registry();
    let mut wrong = Vec::new();
    for d in registry.iter() {
        for m in &d.macros {
            for (what, base) in bases(d) {
                wrong.extend(check(d, m, &what, &base));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_new_node_sits_on_a_level() {
    for d in registry().iter() {
        let defaults = Params::defaults(&d.params);
        for m in &d.macros {
            assert!(
                m.level(&defaults).is_some(),
                "{} {}: the defaults aren't one of its levels",
                d.type_id,
                m.id
            );
        }
    }
}

/// The analog source's bandwidth follows the raster: SD and HD get their own figures.
#[test]
fn the_source_bandwidth_follows_the_raster() {
    let registry = registry();
    let d = registry.get("input.analog_video").unwrap();
    let m = &d.macros[0];
    let luma = |raster: &str| {
        let mut p = Params::defaults(&d.params);
        p.set("raster", ParamValue::Enum(raster.into())).unwrap();
        p.apply_macro(m, 5).unwrap();
        (p.f64("bandwidth_1"), p.f64("bandwidth_2"))
    };
    assert_eq!(luma("576i"), (2.2, 1.1));
    assert_eq!(luma("1080i50"), (12.0, 6.0));
}

/// The component link's bandwidth is a share of the standard's, so a level means the same on
/// SD and HD; on the I/Q axes the composite encoder's Q follows I.
#[test]
fn link_bandwidths_follow_the_raster_and_the_axes() {
    let registry = registry();
    let d = registry.get("signal.ypbpr").unwrap();
    let m = d.macros.iter().find(|m| m.id == "bandwidth").unwrap();
    let mut p = Params::defaults(&d.params);
    p.apply_macro(m, 5).unwrap();
    assert_eq!(p.f64("link_bandwidth"), 40.0);

    let d = registry.get("signal.composite").unwrap();
    let m = d.macros.iter().find(|m| m.id == "bandwidth").unwrap();
    let mut p = Params::defaults(&d.params);
    let ntsc = d.presets.iter().find(|p| p.id == "broadcast_ntsc").unwrap();
    p.apply_preset(ntsc).unwrap();
    assert_eq!(
        m.level(&p),
        Some(2),
        "the NTSC broadcast encoder is level 2"
    );
    let pal = d.presets.iter().find(|p| p.id == "broadcast_pal").unwrap();
    let mut q = Params::defaults(&d.params);
    q.apply_preset(pal).unwrap();
    assert_eq!(m.level(&q), Some(1), "the PAL broadcast encoder is level 1");
    p.apply_macro(m, 5).unwrap();
    let got = (
        p.f64("luma_bandwidth"),
        p.f64("chroma_bandwidth"),
        p.f64("q_bandwidth"),
    );
    assert_eq!(got, (3.0, 0.5, 0.2));
}
