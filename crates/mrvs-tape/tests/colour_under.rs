//! The colour-under engine (#19) with the VHS parameter set (#20's figures): SP luma −6 dB at
//! 3.0 ± 0.3 MHz, chroma bandwidth 0.4–0.6 MHz, unweighted luma SNR 42–46 dB (SP) and EP at
//! least 3 dB worse (PAL's LP 2.5); the playback comb cancelling the neighbouring track's chroma crosstalk;
//! chroma that holds its hue through timing offsets; refusals; and a locked checksum.

use mrvs_core::graph::Graph;
use mrvs_core::module::{ParamValue, Registry, Seeder};
use mrvs_core::signal::{AnalogField, AnalogFormat, Signal, SignalForm, SignalFormat, SignalKind};
use mrvs_core::standards::{ColorSystem, HdRate, HdScan, LineStandard};
use mrvs_measure::harness::capture_graph;
use mrvs_measure::measure::{
    Vector, component_vectors, demodulate, minus_3db, multiburst_response, snr, sweep_response,
};
use mrvs_measure::{Line, test_registry};
use mrvs_tape::colour_under::{ColourUnder, DeckSettings, PhaseScheme};
use mrvs_tape::formats::vhs::vhs;
use mrvs_video::generate::analog_geometry;
use mrvs_video::pattern::{Channel, Geometry};
use mrvs_video::raster::Raster;

const VHS: &str = "format.vhs";
const A2A: &str = "convert.a2a";
const PATTERN: &str = "input.analog_test_pattern";

fn e(id: &str) -> ParamValue {
    ParamValue::Enum(id.into())
}

fn registry() -> Registry {
    let mut r = test_registry();
    mrvs_tape::modules::register(&mut r).unwrap();
    r
}

/// One module in a chain: type and parameter overrides.
type Step<'a> = (&'a str, &'a [(&'a str, ParamValue)]);

const NTSC_Y_C: (&str, &str, &str) = ("525", "svideo", "ntsc_m");
const PAL_Y_C: (&str, &str, &str) = ("625", "svideo", "pal");

/// An analog pattern (`standard`, `form`, `system` and `pattern` overrides, `fields` of it)
/// through `steps`.
fn chain(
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

/// Eight lines from the middle of `field`'s channel `ch`.
fn lines(field: &AnalogField, ch: usize) -> Vec<Line> {
    let raster = Raster::new(*field.format()).unwrap();
    let n = field.line_count();
    (0..8)
        .map(|k| Line::from_field_with(&raster, field, ch, n / 3 + k * n / 24))
        .collect()
}

/// VHS with S-Video out (hypothetical) so luma is measured without a Y/C separator.
fn deck(extra: &[(&'static str, ParamValue)]) -> Vec<(&'static str, ParamValue)> {
    let mut p = vec![
        ("output", e("svideo")),
        ("hypothetical", ParamValue::Bool(true)),
    ];
    p.extend(extra.iter().cloned());
    p
}

fn luma_response(source: (&str, &str, &str), speed: &str) -> Vec<(f64, f64)> {
    let r = registry();
    let quiet = deck(&[]);
    let mut params = quiet.clone();
    params.extend([("noise", ParamValue::Float(0.0)), ("speed", e(speed))]);
    let out = chain(
        &r,
        source,
        &[("pattern", e("multiburst"))],
        2,
        &[(VHS, &params)],
    );
    let field = out.last().unwrap();
    multiburst_response(&geometry(*field.format()), Channel::Luma, &lines(field, 0))
}

/// The luma response at `freqs` (MHz) from the sweep.
fn sweep(source: (&str, &str, &str), freqs: &[f64]) -> Vec<(f64, f64)> {
    let r = registry();
    let params = deck(&[("noise", ParamValue::Float(0.0))]);
    let out = chain(&r, source, &[("pattern", e("sweep"))], 2, &[(VHS, &params)]);
    let field = out.last().unwrap();
    let g = geometry(*field.format());
    let max = g.family.sweep_max_mhz();
    sweep_response(&g, Channel::Luma, max, &lines(field, 0), freqs)
}

#[test]
fn luma_response_matches_vhs() {
    for source in [NTSC_Y_C, PAL_Y_C] {
        let response = luma_response(source, "sp");
        for (mhz, db) in &response {
            println!("{} luma multiburst {mhz:.2} MHz: {db:+.2} dB", source.0);
        }
        // Flat at low frequencies.
        assert!(response[0].1.abs() < 1.0, "{response:?}");
        // −6 dB at 3.0 ± 0.3 MHz: above −6 dB at 2.7, below at 3.3, from the sweep, which
        // reads between the packets.
        let swept = sweep(source, &[2.0, 2.7, 3.0, 3.3]);
        for (mhz, db) in &swept {
            println!("{} luma sweep {mhz:.2} MHz: {db:+.2} dB", source.0);
        }
        let (at_27, at_33) = (swept[1].1, swept[3].1);
        assert!(at_27 > -6.0 && at_33 < -6.0, "{swept:?}");
        // The sweep agrees with the multiburst packet at 3 MHz.
        let packet = response.iter().find(|(f, _)| *f == 3.0).unwrap().1;
        assert!((swept[2].1 - packet).abs() < 1.0, "{swept:?} {packet}");
    }
}

#[test]
fn chroma_bandwidth_matches_vhs() {
    let r = registry();
    let decode = [("form", e("ypbpr"))];
    for source in [NTSC_Y_C, PAL_Y_C] {
        let response = |steps: &[Step]| {
            let out = chain(&r, source, &[("pattern", e("chroma_multiburst"))], 3, steps);
            let field = out.last().unwrap();
            let system = if source.0 == "625" {
                ColorSystem::Pal
            } else {
                ColorSystem::NtscM
            };
            let g = geometry(AnalogFormat::composite(system, 4));
            multiburst_response(&g, Channel::Chroma, &lines(field, 1))
        };
        let quiet = deck(&[("noise", ParamValue::Float(0.0))]);
        let direct = response(&[(A2A, &decode)]);
        let taped = response(&[(VHS, &quiet), (A2A, &decode)]);
        let relative: Vec<(f64, f64)> = direct
            .iter()
            .zip(&taped)
            .map(|((f, d), (_, t))| (*f, t - d))
            .collect();
        for (mhz, db) in &relative {
            println!("{} chroma {mhz:.2} MHz: {db:+.2} dB", source.0);
        }
        let bw = minus_3db(&relative).expect("a −3 dB point");
        println!("{} chroma bandwidth {bw:.3} MHz", source.0);
        assert!((0.4..=0.6).contains(&bw), "{bw} MHz");
    }
}

fn luma_snr(source: (&str, &str, &str), speed: &str) -> f64 {
    let r = registry();
    let params = deck(&[("speed", e(speed))]);
    let flat = [("pattern", e("flat")), ("flat_y", ParamValue::Float(0.5))];
    let out = chain(&r, source, &flat, 2, &[(VHS, &params)]);
    let field = out.last().unwrap();
    let n = field.line_count();
    let lines: Vec<Line> = (40..n - 20)
        .map(|k| Line::from_field(field, 0, k))
        .collect();
    let bandwidth = if source.0 == "625" { 5.0 } else { 4.2 };
    snr(&lines, 10.0, 45.0, bandwidth).unweighted_db
}

#[test]
fn snr_matches_vhs() {
    for source in [NTSC_Y_C, PAL_Y_C] {
        let sp = luma_snr(source, "sp");
        println!("{} SP luma SNR {sp:.2} dB", source.0);
        assert!((42.0..=46.0).contains(&sp), "{sp} dB");
        // EP (NTSC's third of SP's track) at least 3 dB worse; PAL's LP, on half the track,
        // about 3 dB worse.
        let (slow, by) = if source.0 == "625" {
            ("lp", 2.5)
        } else {
            ("ep", 3.0)
        };
        let worse = luma_snr(source, slow);
        println!("{} {slow} luma SNR {worse:.2} dB", source.0);
        assert!(worse <= sp - by, "{worse} against {sp}");
    }
}

/// The seven bars' vectors on line `n` of S-Video `field`, each over the middle 60% of the bar,
/// turned back by the line's burst if `burst_locked` (what a burst-locked vectorscope shows).
fn bars(g: &Geometry, field: &AnalogField, n: u32, burst_locked: bool) -> Vec<Vector> {
    let system = field.format().color_system.unwrap();
    let spec = system.burst().unwrap();
    let fsc = system.fsc().unwrap().to_f64() / 1e6;
    // Times are on the pattern's axis, from the active line's start.
    let raster = Raster::new(*field.format()).unwrap();
    let start = spec.start_us - raster.active_start_us();
    let burst = demodulate(field, 1, n, start + 0.5, start + spec.cycles / fsc - 0.5);
    let want = mrvs_video::encode::burst_angle_deg(system, field.absolute_line(n)).unwrap();
    let turn = if burst_locked {
        (want - burst.angle_deg()).to_radians()
    } else {
        0.0
    };
    let (s, c) = (turn.sin(), turn.cos());
    let width = g.width_us / 7.0;
    (0..7)
        .map(|k| {
            let centre = (k as f64 + 0.5) * width;
            let v = demodulate(field, 1, n, centre - 0.3 * width, centre + 0.3 * width);
            Vector {
                luma: v.luma,
                u: v.u * c - v.v * s,
                v: v.u * s + v.v * c,
            }
        })
        .collect()
}

/// The colour bars after a deck, with noise off.
fn bars_through(
    system: ColorSystem,
    scheme: Option<PhaseScheme>,
    settings: DeckSettings,
    offsets: Option<f32>,
    locked: bool,
) -> Vec<Vec<Vector>> {
    let r = registry();
    let source = if system == ColorSystem::Pal {
        PAL_Y_C
    } else {
        NTSC_Y_C
    };
    let input = chain(&r, source, &[("pattern", e("smpte_bars"))], 4, &[]);
    let lines = if system == ColorSystem::Pal { 625 } else { 525 };
    let mut format = vhs(lines).unwrap();
    if let Some(s) = scheme {
        format.chroma.scheme = s;
    }
    let speed = format.speed("ep").unwrap().clone();
    let mut deck = ColourUnder::new(*input[0].format(), &format, &speed, &settings).unwrap();
    let seeder = Seeder::new(7, mrvs_core::graph::NodeId(1));
    let g = geometry(*input[0].format());
    input
        .into_iter()
        .map(|mut field| {
            if let Some(o) = offsets {
                // A different offset on every line.
                for (n, t) in field.timing_offsets_mut().iter_mut().enumerate() {
                    *t = o * ((n % 7) as f32 - 3.0);
                }
            }
            let out = deck.process(&field, &seeder).unwrap();
            let n = out.line_count() / 2;
            // Two neighbouring lines.
            let mut v = bars(&g, &out, n, locked);
            v.extend(bars(&g, &out, n + 1, locked));
            v
        })
        .collect()
}

#[test]
fn bars_survive_the_round_trip() {
    for system in [ColorSystem::NtscM, ColorSystem::Pal] {
        let quiet = DeckSettings {
            noise: 0.0,
            crosstalk: 0.0,
            ..DeckSettings::default()
        };
        let reference = bars_through(system, None, quiet.clone(), None, true);
        let r = registry();
        let source = if system == ColorSystem::Pal {
            PAL_Y_C
        } else {
            NTSC_Y_C
        };
        let input = chain(&r, source, &[("pattern", e("smpte_bars"))], 1, &[]);
        let g = geometry(*input[0].format());
        let n = input[0].line_count() / 2;
        let mut want = bars(&g, &input[0], n, true);
        want.extend(bars(&g, &input[0], n + 1, true));
        let got = reference.last().unwrap();
        for (k, (a, b)) in got.iter().zip(&want).enumerate() {
            let da = (a.angle_deg() - b.angle_deg() + 540.0).rem_euclid(360.0) - 180.0;
            println!(
                "{system:?} bar {k}: {:.3} at {:.1}° (input {:.3} at {:.1}°)",
                a.amplitude(),
                a.angle_deg(),
                b.amplitude(),
                b.angle_deg()
            );
            if b.amplitude() > 0.05 {
                assert!(da.abs() < 3.0, "bar {k}: {da:.2}°");
                assert!(
                    (a.amplitude() / b.amplitude() - 1.0).abs() < 0.1,
                    "bar {k}: {} against {}",
                    a.amplitude(),
                    b.amplitude()
                );
            }
        }
        // Timing offsets leave the hue against the burst: the chroma (burst and all) is put back
        // on the subcarrier at each line's actual time, as AFC and APC make it.
        let jittered = bars_through(system, None, quiet, Some(3.7), true);
        for (k, (a, b)) in jittered.last().unwrap().iter().zip(got).enumerate() {
            let da = (a.angle_deg() - b.angle_deg() + 540.0).rem_euclid(360.0) - 180.0;
            if b.amplitude() > 0.05 {
                assert!(da.abs() < 1.0, "{system:?} bar {k} turned {da:.2}°");
            }
        }
    }
}

/// The r.m.s. chroma (V) a grey field picks up from the neighbouring track holding colour bars:
/// bars on field 0, then grey on field 1.
fn crosstalk_error(system: ColorSystem, scheme: Option<PhaseScheme>, comb: bool) -> f64 {
    let r = registry();
    let source = if system == ColorSystem::Pal {
        PAL_Y_C
    } else {
        NTSC_Y_C
    };
    let bars = chain(&r, source, &[("pattern", e("smpte_bars"))], 2, &[]);
    let grey = chain(
        &r,
        source,
        &[("pattern", e("flat")), ("flat_y", ParamValue::Float(0.5))],
        2,
        &[],
    );
    let lines = if system == ColorSystem::Pal { 625 } else { 525 };
    let mut format = vhs(lines).unwrap();
    if let Some(s) = scheme {
        format.chroma.scheme = s;
    }
    let speed = format.speed("ep").unwrap().clone();
    let settings = DeckSettings {
        noise: 0.0,
        crosstalk: 1.0,
        comb,
    };
    let mut deck = ColourUnder::new(*bars[0].format(), &format, &speed, &settings).unwrap();
    let seeder = Seeder::new(7, mrvs_core::graph::NodeId(1));
    deck.process(&bars[0], &seeder).unwrap();
    let out = deck.process(&grey[1], &seeder).unwrap();
    let n = out.line_count();
    let (mut sum, mut count) = (0.0, 0usize);
    for k in n / 4..3 * n / 4 {
        let line = Line::from_field(&out, 1, k);
        for i in line.range(5.0, 45.0) {
            sum += f64::from(line.samples[i]).powi(2);
            count += 1;
        }
    }
    (sum / count as f64).sqrt()
}

#[test]
fn comb_cancels_the_crosstalk() {
    for system in [ColorSystem::NtscM, ColorSystem::Pal] {
        let with = crosstalk_error(system, None, true);
        let without = crosstalk_error(system, None, false);
        let unshifted = crosstalk_error(system, Some(PhaseScheme::None), true);
        println!(
            "{system:?} EP chroma crosstalk: {without:.4} without the comb, {with:.4} with it, \
             {unshifted:.4} with the comb but no phase shift"
        );
        assert!(without > 0.01, "{without}");
        assert!(with < without / 10.0, "{with} against {without}");
        assert!(unshifted > without / 2.0, "{unshifted} against {without}");
    }
}

/// `format.vhs` configured on `input` with `params`: its output format, or the refusal.
fn configure(
    r: &Registry,
    params: &[(&str, ParamValue)],
    input: AnalogFormat,
) -> Result<AnalogFormat, String> {
    let p = r.params_for(VHS, None, params).map_err(|e| e.to_string())?;
    let mut m = r.instantiate(VHS, &p).map_err(|e| e.to_string())?;
    let out = m
        .configure(&[SignalFormat::Analog(input)])
        .map_err(|e| e.to_string())?;
    match &out[..] {
        [SignalFormat::Analog(f)] => Ok(*f),
        other => panic!("{other:?}"),
    }
}

#[test]
fn routes_and_refusals() {
    let r = registry();
    let hypothetical = ("hypothetical", ParamValue::Bool(true));
    let ntsc = AnalogFormat::composite(ColorSystem::NtscM, 2);
    let pal_yc = AnalogFormat {
        form: SignalForm::SVideo,
        ..AnalogFormat::composite(ColorSystem::Pal, 2)
    };
    // Composite or S-Video in, composite out.
    assert_eq!(configure(&r, &[], ntsc).unwrap(), ntsc);
    let pal = AnalogFormat {
        form: SignalForm::Composite,
        ..pal_yc
    };
    assert_eq!(configure(&r, &[], pal_yc).unwrap(), pal);
    // S-Video out, EP on PAL and other colour systems only as hypotheticals.
    let svideo = [("output", e("svideo"))];
    let err = configure(&r, &svideo, ntsc).unwrap_err();
    assert!(err.contains("no S-Video output"), "{err}");
    let out = configure(&r, &[svideo[0].clone(), hypothetical.clone()], ntsc).unwrap();
    assert_eq!(out.form, SignalForm::SVideo);
    let ep = [("speed", e("ep"))];
    assert!(configure(&r, &ep, ntsc).is_ok());
    let err = configure(&r, &ep, pal).unwrap_err();
    assert!(err.contains("hypothetical"), "{err}");
    assert!(configure(&r, &[ep[0].clone(), hypothetical.clone()], pal).is_ok());
    let pal60 = AnalogFormat::composite(ColorSystem::Pal60, 2);
    assert!(configure(&r, &[], pal60).is_err());
    assert!(configure(&r, std::slice::from_ref(&hypothetical), pal60).is_ok());
    // B/W records luma only.
    let mono = AnalogFormat::composite(ColorSystem::Mono625, 2);
    assert_eq!(configure(&r, &[], mono).unwrap(), mono);
    // Refused: component, RF, SECAM (MESECAM is to come) and HD.
    let ypbpr = AnalogFormat::component(LineStandard::Sd525, SignalForm::YPbPr, 2);
    assert!(
        configure(&r, &[], ypbpr)
            .unwrap_err()
            .contains("encode it first")
    );
    let rf = AnalogFormat {
        form: SignalForm::Rf,
        ..ntsc
    };
    assert!(configure(&r, &[], rf).is_err());
    let secam = AnalogFormat::composite(ColorSystem::Secam, 2);
    assert!(
        configure(&r, &[hypothetical], secam)
            .unwrap_err()
            .contains("MESECAM")
    );
    let hd = AnalogFormat {
        form: SignalForm::Composite,
        color_system: Some(ColorSystem::NtscM),
        levels: ntsc.levels,
        ..AnalogFormat::component(
            LineStandard::Hd1080 {
                rate: HdRate::R25,
                scan: HdScan::Interlaced,
            },
            SignalForm::YPbPr,
            1,
        )
    };
    assert!(configure(&r, &[], hd).is_err());
}

/// The module end to end: composite colour bars through VHS EP and decoded.
#[test]
fn composite_round_trip_decodes() {
    let r = registry();
    let decode = [("form", e("ypbpr"))];
    let ep = [("speed", e("ep"))];
    let out = chain(
        &r,
        ("525", "composite", "ntsc_m"),
        &[("pattern", e("smpte_bars"))],
        3,
        &[(VHS, &ep), (A2A, &decode)],
    );
    assert_eq!(out.len(), 3);
    let field = out.last().unwrap();
    let g = geometry(AnalogFormat::composite(ColorSystem::NtscM, 2));
    let bars = component_vectors(&g, field, field.line_count() / 2, 7);
    // Yellow, cyan and green keep their order of hue and most of their saturation.
    for (k, v) in bars.iter().enumerate() {
        println!(
            "bar {k}: Y {:.3}, {:.3} at {:.1}°",
            v.luma,
            v.amplitude(),
            v.angle_deg()
        );
    }
    assert!(bars[0].luma > bars[6].luma, "white above blue");
    assert!(bars[1].amplitude() > 0.2 && bars[2].amplitude() > 0.2);
}

/// FNV-1a over the samples and offsets.
fn checksum(fields: &[AnalogField]) -> u64 {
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

/// Noise and crosstalk on (EP), the same with 1 and 7 threads.
#[test]
fn deterministic_checksum() {
    let r = registry();
    let input = chain(&r, NTSC_Y_C, &[("pattern", e("smpte_bars"))], 3, &[]);
    let format = vhs(525).unwrap();
    let speed = format.speed("ep").unwrap().clone();
    let run = |threads| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap()
            .install(|| {
                let mut deck = ColourUnder::new(
                    *input[0].format(),
                    &format,
                    &speed,
                    &DeckSettings::default(),
                )
                .unwrap();
                let seeder = Seeder::new(42, mrvs_core::graph::NodeId(3));
                let out: Vec<AnalogField> = input
                    .iter()
                    .map(|f| deck.process(f, &seeder).unwrap())
                    .collect();
                checksum(&out)
            })
    };
    let (a, b) = (run(1), run(7));
    println!("checksum {a:#018x}");
    assert_eq!(a, b);
    // Locked once the engine is final; see docs/DEVELOPMENT.md.
    assert_eq!(a, CHECKSUM);
}

const CHECKSUM: u64 = 0x04c7_cfbb_c778_b138;
