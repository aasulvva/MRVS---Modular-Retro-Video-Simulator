//! Helpers the tape tests share.
#![allow(dead_code)]

use mrvs_core::graph::Graph;
use mrvs_core::module::{ParamValue, Registry};
use mrvs_core::signal::{AnalogField, AnalogFormat, Signal, SignalKind};
use mrvs_core::standards::ColorSystem;
use mrvs_measure::harness::capture_graph;
use mrvs_measure::{Line, test_registry};
use mrvs_video::generate::analog_geometry;
use mrvs_video::pattern::Geometry;
use mrvs_video::raster::Raster;

pub const VHS: &str = "format.vhs";
pub const SVHS: &str = "format.svhs";
pub const VIDEO8: &str = "format.video8";
pub const HI8: &str = "format.hi8";
pub const BETAMAX: &str = "format.betamax";
pub const ED_BETA: &str = "format.ed_beta";
pub const UMATIC: &str = "format.umatic";
pub const A2A: &str = "convert.a2a";
pub const PATTERN: &str = "input.analog_test_pattern";

pub fn e(id: &str) -> ParamValue {
    ParamValue::Enum(id.into())
}

pub fn registry() -> Registry {
    let mut r = test_registry();
    mrvs_tape::modules::register(&mut r).unwrap();
    r
}

/// One module in a chain: type and parameter overrides.
pub type Step<'a> = (&'a str, &'a [(&'a str, ParamValue)]);

pub const NTSC_Y_C: (&str, &str, &str) = ("525", "svideo", "ntsc_m");
pub const PAL_Y_C: (&str, &str, &str) = ("625", "svideo", "pal");
pub const PAL_M_Y_C: (&str, &str, &str) = ("525", "svideo", "pal_m");
pub const PAL_N_Y_C: (&str, &str, &str) = ("625", "svideo", "pal_n");

/// The S-Video pattern source for a colour system.
pub fn y_c(system: ColorSystem) -> (&'static str, &'static str, &'static str) {
    match system {
        ColorSystem::NtscM => NTSC_Y_C,
        ColorSystem::Pal => PAL_Y_C,
        ColorSystem::PalM => PAL_M_Y_C,
        ColorSystem::PalN => PAL_N_Y_C,
        other => panic!("no source for {other:?}"),
    }
}

/// The colour system of a pattern source.
pub fn system_of((_, _, system): (&str, &str, &str)) -> ColorSystem {
    match system {
        "ntsc_m" => ColorSystem::NtscM,
        "pal" => ColorSystem::Pal,
        "pal_m" => ColorSystem::PalM,
        "pal_n" => ColorSystem::PalN,
        other => panic!("no system {other}"),
    }
}

/// A system's line count.
pub fn lines_of(system: ColorSystem) -> u32 {
    if y_c(system).0 == "625" { 625 } else { 525 }
}

/// An analog pattern (`standard`, `form`, `system` and `pattern` overrides, `fields` of it)
/// through `steps`.
pub fn chain(
    r: &Registry,
    (standard, form, system): (&str, &str, &str),
    pattern: &[(&str, ParamValue)],
    fields: u32,
    steps: &[Step],
) -> Vec<AnalogField> {
    let rate = if standard == "625" {
        50.0
    } else {
        60_000.0 / 1001.0
    };
    let mut params = vec![
        ("standard", e(standard)),
        ("form", e(form)),
        ("system", e(system)),
        // A little under `fields` fields.
        (
            "duration_s",
            ParamValue::Float((f64::from(fields) - 0.5) / rate),
        ),
    ];
    params.extend(pattern.iter().cloned());
    let mut g = Graph::new();
    let mut last = g.add_node(
        PATTERN,
        "Pattern",
        r.params_for(PATTERN, None, &params).unwrap(),
    );
    for (k, (module, params)) in steps.iter().enumerate() {
        let p = r
            .params_for(module, None, params)
            .unwrap_or_else(|e| panic!("{module}: {e}"));
        let node = g.add_node(module, &format!("Step {k}"), p);
        g.connect(last, 0, node, 0).unwrap();
        last = node;
    }
    capture_graph(r, g, last, SignalKind::AnalogVideo, None)
        .units
        .iter()
        .map(|u| match &**u {
            Signal::AnalogVideo(f) => f.clone(),
            _ => panic!("an analog field"),
        })
        .collect()
}

pub fn geometry(format: AnalogFormat) -> Geometry {
    analog_geometry(&Raster::new(format).unwrap())
}

/// Eight lines from the middle of `field`'s channel `ch`.
pub fn lines(field: &AnalogField, ch: usize) -> Vec<Line> {
    let raster = Raster::new(*field.format()).unwrap();
    let n = field.line_count();
    (0..8)
        .map(|k| Line::from_field_with(&raster, field, ch, n / 3 + k * n / 24))
        .collect()
}

/// VHS with S-Video out (hypothetical) so luma is measured without a Y/C separator.
/// The module with S-Video out, a perfect tape and transport and a flat picture control, so
/// what's measured is the format; plus `extra`.
pub fn deck(extra: &[(&'static str, ParamValue)]) -> Vec<(&'static str, ParamValue)> {
    let zero = |id| (id, ParamValue::Float(0.0));
    let mut p = vec![
        ("output", e("svideo")),
        ("hypothetical", ParamValue::Bool(true)),
        ("picture", e("edit")),
        zero("dropouts"),
        zero("jitter"),
        zero("wow"),
        zero("switch_skew"),
        zero("switch_transient"),
    ];
    p.extend(extra.iter().cloned());
    p
}

/// FNV-1a over the samples and offsets.
pub fn checksum(fields: &[AnalogField]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut eat = |bits: u32| {
        for b in bits.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100_0000_01b3);
        }
    };
    for f in fields {
        for ch in 0..f.format().channel_count() {
            f.channel(ch).iter().for_each(|v| eat(v.to_bits()));
        }
        f.timing_offsets().iter().for_each(|v| eat(v.to_bits()));
    }
    h
}
