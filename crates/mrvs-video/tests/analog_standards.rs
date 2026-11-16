//! The analog standards converter (#66): PAL composite → NTSC-M composite end to end, field
//! blend's double image on motion against motion compensation, and colour transcodes that keep
//! every field (PAL → SECAM → PAL loses chroma, not timing).

use mrvs_core::graph::Graph;
use mrvs_core::module::{ParamValue, Registry};
use mrvs_core::signal::{AnalogField, AnalogFormat, Signal, SignalForm, SignalFormat, SignalKind};
use mrvs_core::standards::{ColorSystem, HdRate, HdScan, LineStandard};
use mrvs_measure::harness::{Source, capture, capture_graph};
use mrvs_measure::measure::{Vector, bar_vectors, multiburst_response};
use mrvs_measure::{Line, test_registry};
use mrvs_video::generate::analog_geometry;
use mrvs_video::pattern::{Channel, Geometry};
use mrvs_video::raster::Raster;

const CONVERTER: &str = "convert.standards_converter";
const A2A: &str = "convert.a2a";
const PATTERN: &str = "input.analog_test_pattern";

fn e(id: &str) -> ParamValue {
    ParamValue::Enum(id.into())
}

fn duration(s: f64) -> (&'static str, ParamValue) {
    ("duration_s", ParamValue::Float(s))
}

/// One module in a chain: type, preset and parameter overrides.
type Step<'a> = (&'a str, Option<&'a str>, &'a [(&'a str, ParamValue)]);

/// An analog pattern (`standard`, `form`, `system` and `pattern` overrides) through `steps`.
fn chain(
    r: &Registry,
    (standard, form, system): (&str, &str, &str),
    pattern: &[(&str, ParamValue)],
    steps: &[Step],
) -> Vec<AnalogField> {
    let mut params = vec![
        ("standard", e(standard)),
        ("form", e(form)),
        ("system", e(system)),
    ];
    params.extend(pattern.iter().cloned());
    let mut g = Graph::new();
    let mut last = g.add_node(
        PATTERN,
        "Pattern",
        r.params_for(PATTERN, None, &params).unwrap(),
    );
    for (k, (module, preset, params)) in steps.iter().enumerate() {
        let p = r
            .params_for(module, *preset, params)
            .unwrap_or_else(|e| panic!("{module}: {e}"));
        let node = g.add_node(module, &format!("Step {k}"), p);
        g.connect(last, 0, node, 0).unwrap();
        last = node;
    }
    capture_graph(r, g, last, SignalKind::Analog, None)
        .units
        .iter()
        .map(|u| match &**u {
            Signal::Analog(f) => f.clone(),
            _ => panic!("an analog field"),
        })
        .collect()
}

fn geometry(format: AnalogFormat) -> Geometry {
    analog_geometry(&Raster::new(format).unwrap())
}

fn indices(fields: &[AnalogField]) -> Vec<u64> {
    fields.iter().map(|f| f.field_index()).collect()
}

/// Whether `got`'s bars are within tolerance of `want`'s.
fn close(got: &[Vector], want: &[Vector], what: &str) {
    for (k, (g, w)) in got.iter().zip(want).enumerate() {
        let angle = (g.angle_deg() - w.angle_deg() + 540.0).rem_euclid(360.0) - 180.0;
        println!(
            "{what} bar {k}: luma {:.3}/{:.3} amplitude {:.3}/{:.3} angle {:+.1}°",
            g.luma,
            w.luma,
            g.amplitude(),
            w.amplitude(),
            angle
        );
        assert!((g.luma - w.luma).abs() < 0.02, "{what} bar {k} luma");
        assert!(
            (g.amplitude() - w.amplitude()).abs() < 0.04,
            "{what} bar {k} amplitude"
        );
        if w.amplitude() > 0.1 {
            assert!(angle.abs() < 5.0, "{what} bar {k} angle {angle:+.1}°");
        }
    }
}

#[test]
fn pal_composite_to_ntsc_composite() {
    let r = test_registry();
    let pal = ("625", "composite", "pal");
    let bars = [("pattern", e("ebu_bars")), duration(0.2)];
    let got = chain(
        &r,
        pal,
        &bars,
        &[(CONVERTER, Some("field_store_1970s"), &[])],
    );
    // 10 fields at 50 Hz are 12 at 59.94, counted from 0.
    assert_eq!(indices(&got), (0..12).collect::<Vec<_>>());
    let ntsc = AnalogFormat::composite(ColorSystem::NtscM, 4);
    for f in &got {
        assert_eq!(*f.format(), ntsc);
    }
    // The bars come out as NTSC-M bars: the same vectors as NTSC-M drawn directly.
    let want = capture(&r, Source::NTSC, &[("pattern", e("ebu_bars"))], None);
    let g = geometry(ntsc);
    for n in [80, 160] {
        close(
            &bar_vectors(&g, &got[4], n, 8),
            &bar_vectors(&g, want.fields()[0], n, 8),
            &format!("line {n}"),
        );
    }
}

/// Luma samples between the moving edges' two levels on the middle line of each field, over the
/// stripes on the left half: the edges' own slopes and any ghost of an earlier field.
fn between_levels(field: &AnalogField) -> usize {
    let raster = Raster::new(*field.format()).unwrap();
    let w = raster.active_width_us();
    let line = Line::from_field_with(&raster, field, 0, field.line_count() / 2);
    // Yellow is 0.665 and blue 0.085 at 75%: a half-and-half mix is about 0.375.
    line.range(1.0, 0.45 * w)
        .filter(|&i| (0.25..0.5).contains(&line.samples[i]))
        .count()
}

#[test]
fn field_blend_doubles_motion_and_mc_does_not() {
    let r = test_registry();
    let pal = ("625", "composite", "pal");
    let moving = [
        ("pattern", e("moving_edges")),
        ("edge_speed_us", ParamValue::Float(0.8)),
        duration(0.28),
    ];
    let ypbpr = [("form", e("ypbpr"))];
    let count = |preset| {
        let fields = chain(&r, pal, &moving, &[(CONVERTER, Some(preset), &ypbpr)]);
        // The first and last fields have no neighbour on one side.
        let n: Vec<usize> = fields[2..fields.len() - 2]
            .iter()
            .map(between_levels)
            .collect();
        println!("{preset}: {n:?}");
        n.iter().sum::<usize>() as f64 / n.len() as f64
    };
    let blend = count("field_store_1970s");
    let mc = count("motion_compensated_1990s");
    println!("samples between levels per line: field blend {blend:.1}, motion-compensated {mc:.1}");
    assert!(blend > 2.0 * mc, "field blend {blend:.1}, MC {mc:.1}");
}

#[test]
fn pal_secam_pal_keeps_timing_and_loses_chroma() {
    let r = test_registry();
    let pal = ("625", "composite", "pal");
    let burst = [("pattern", e("chroma_multiburst")), duration(0.1)];
    let to = |system: &str| vec![("system", e(system))];
    let (secam, back) = (to("secam"), to("pal"));
    let source = chain(&r, pal, &burst, &[]);
    let there = chain(&r, pal, &burst, &[(CONVERTER, None, &secam)]);
    let round = chain(
        &r,
        pal,
        &burst,
        &[(CONVERTER, None, &secam), (CONVERTER, None, &back)],
    );
    // Every field, with its index and lines.
    assert_eq!(indices(&round), indices(&source));
    assert_eq!(indices(&there), indices(&source));
    assert_eq!(there[0].format().color_system, Some(ColorSystem::Secam));
    for (a, b) in round.iter().zip(&source) {
        assert_eq!(a.format(), b.format());
        assert_eq!(a.line_count(), b.line_count());
    }
    // Decoded, the round trip has less chroma at the high packets than PAL decoded directly.
    let decode = [("form", e("ypbpr"))];
    let response = |steps: &[Step]| {
        let fields = chain(&r, pal, &burst, steps);
        let raster = Raster::new(*fields[2].format()).unwrap();
        let n = fields[2].line_count();
        let lines: Vec<Line> = (0..8)
            .map(|k| Line::from_field_with(&raster, &fields[2], 1, n / 3 + k * n / 24))
            .collect();
        let g = geometry(AnalogFormat::composite(ColorSystem::Pal, 4));
        multiburst_response(&g, Channel::Chroma, &lines)
    };
    let direct = response(&[(A2A, None, &decode)]);
    let transcoded = response(&[
        (CONVERTER, None, &secam),
        (CONVERTER, None, &back),
        (A2A, None, &decode),
    ]);
    for ((mhz, d), (_, t)) in direct.iter().zip(&transcoded) {
        println!("{mhz:.2} MHz: direct {d:+.2} dB, PAL → SECAM → PAL {t:+.2} dB");
    }
    let (_, d) = direct.last().unwrap();
    let (_, t) = transcoded.last().unwrap();
    assert!(
        t < &(d - 1.0),
        "the round trip lost no chroma: {t:.2} against {d:.2} dB"
    );
}

/// R.m.s. Pb and Pr over the middle of the picture.
fn chroma_rms(field: &AnalogField) -> f64 {
    let raster = Raster::new(*field.format()).unwrap();
    let w = raster.active_width_us();
    let n = field.line_count();
    let mut sum = 0.0;
    let mut count = 0usize;
    for line in n / 4..3 * n / 4 {
        for ch in [1, 2] {
            let l = Line::from_field_with(&raster, field, ch, line);
            for i in l.range(2.0, w - 2.0) {
                sum += f64::from(l.samples[i]).powi(2);
                count += 1;
            }
        }
    }
    (sum / count as f64).sqrt()
}

#[test]
fn other_transcodes_and_bw() {
    let r = test_registry();
    let bars = [("pattern", e("smpte_bars")), duration(0.04)];
    for (source, system, want) in [
        (("525", "composite", "ntsc_m"), "pal_m", ColorSystem::PalM),
        (("525", "composite", "pal_m"), "ntsc_m", ColorSystem::NtscM),
        (("625", "composite", "pal"), "pal_n", ColorSystem::PalN),
        (("625", "svideo", "pal_n"), "pal", ColorSystem::Pal),
        (("625", "composite", "secam"), "pal", ColorSystem::Pal),
    ] {
        let params = [("system", e(system))];
        let got = chain(&r, source, &bars, &[(CONVERTER, None, &params)]);
        let input = chain(&r, source, &bars, &[]);
        assert_eq!(indices(&got), indices(&input), "{system}");
        assert_eq!(got[0].format().color_system, Some(want));
        assert_eq!(got[0].format().line_standard, want.line_standard());
    }
    // B/W 625 converts to B/W 525 (auto), and has no chroma once decoded.
    let mono = ("625", "composite", "mono_625");
    let got = chain(
        &r,
        mono,
        &[("pattern", e("ebu_bars")), duration(0.1)],
        &[(CONVERTER, None, &[]), (A2A, None, &[("form", e("ypbpr"))])],
    );
    assert!(got.len() > 4);
    assert_eq!(got[0].format().line_standard, LineStandard::Sd525);
    let rms = chroma_rms(&got[3]);
    println!("B/W chroma r.m.s. {rms:.5} V");
    assert!(rms < 1e-3, "{rms}");
}

#[test]
fn component_and_rf_inputs() {
    let r = test_registry();
    let bars = [("pattern", e("ebu_bars")), duration(0.04)];
    // Component 625 to component 525 by its target system.
    let to_525 = [("form", e("ypbpr")), ("system", e("ntsc_m"))];
    let got = chain(
        &r,
        ("625", "ypbpr", "pal"),
        &bars,
        &[(CONVERTER, None, &to_525)],
    );
    assert_eq!(
        *got[0].format(),
        AnalogFormat::component(LineStandard::Sd525, SignalForm::YPbPr, 4)
    );
    // RF is received first.
    let got = chain(&r, ("625", "rf", "pal"), &bars, &[(CONVERTER, None, &[])]);
    assert_eq!(got[0].format().color_system, Some(ColorSystem::NtscM));
}

/// Instantiates the converter with `params` and configures it for `input`.
fn configure(
    r: &Registry,
    params: &[(&str, ParamValue)],
    input: AnalogFormat,
) -> Result<SignalFormat, String> {
    let p = r
        .params_for(CONVERTER, None, params)
        .map_err(|e| e.to_string())?;
    let mut m = r.instantiate(CONVERTER, &p).map_err(|e| e.to_string())?;
    let out = m
        .configure(&[SignalFormat::Analog(input)])
        .map_err(|e| e.to_string())?;
    Ok(out[0].clone())
}

#[test]
fn routes_and_refusals() {
    let r = test_registry();
    let pal = AnalogFormat::composite(ColorSystem::Pal, 4);
    let ntsc = AnalogFormat::composite(ColorSystem::NtscM, 4);
    // Auto: the other lines.
    assert_eq!(configure(&r, &[], pal).unwrap(), SignalFormat::Analog(ntsc));
    assert_eq!(configure(&r, &[], ntsc).unwrap(), SignalFormat::Analog(pal));
    // The same system on the same lines passes through.
    let same = [("system", e("pal"))];
    assert_eq!(
        configure(&r, &same, pal).unwrap(),
        SignalFormat::Analog(pal)
    );
    // HD and progressive inputs have no other standard to go to.
    let hd = AnalogFormat::component(
        LineStandard::Hd1080 {
            rate: HdRate::R25,
            scan: HdScan::Interlaced,
        },
        SignalForm::YPbPr,
        2,
    );
    let err = configure(&r, &[("form", e("ypbpr"))], hd).unwrap_err();
    assert!(err.contains("525/59.94 and 625/50"), "{err}");
    let p240 = AnalogFormat {
        line_standard: LineStandard::P240 { lines: 262 },
        ..ntsc
    };
    assert!(configure(&r, &[], p240).is_err());
}

#[test]
fn deterministic_checksum() {
    let r = test_registry();
    let got = chain(
        &r,
        ("625", "composite", "pal"),
        &[("pattern", e("ebu_bars")), duration(0.08)],
        &[(CONVERTER, Some("field_store_1970s"), &[])],
    );
    let all: Vec<f32> = got
        .iter()
        .flat_map(|f| f.channel(0).iter().copied())
        .collect();
    let sum = mrvs_dsp::math::checksum(&all);
    println!("analog standards converter checksum: {sum:#018x}");
    // Locked once the conversion is final; see docs/DEVELOPMENT.md.
    assert_eq!(
        sum, CHECKSUM,
        "analog standards converter output changed: {sum:#018x}"
    );
}

const CHECKSUM: u64 = 0x6cca_a439_01c2_618b;
