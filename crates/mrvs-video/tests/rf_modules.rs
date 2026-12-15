//! RF in a pipeline (#16): `signal.rf` against the modulator, the RF pattern source, the level
//! change, the receiver in `convert.a2a` and `convert.adc`, its settings, B/W, and the refusals.

use mrvs_core::graph::Graph;
use mrvs_core::graph::NodeId;
use mrvs_core::module::{ParamValue, Registry, Seeder};
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SignalFormat};
use mrvs_core::signal::{Signal, SignalKind};
use mrvs_core::standards::ColorSystem;
use mrvs_measure::harness::{Captured, Source, Stage, capture, capture_graph};
use mrvs_measure::measure::{component_vectors, fit_tone};
use mrvs_measure::{Line, test_registry};
use mrvs_video::generate::render_field;
use mrvs_video::pattern::Pattern;
use mrvs_video::rf::{
    Channel, ChannelSpec, Echo, Interference, InterfererKind, Modulator, ModulatorSpec, Receiver,
    ReceiverSpec,
};

const RF: &str = "signal.rf";
const A2A: &str = "convert.a2a";
const ADC: &str = "convert.adc";
const RF_525: Source = Source::analog("525", "rf", "ntsc_m");
const RF_625: Source = Source::analog("625", "rf", "pal");

fn e(id: &str) -> ParamValue {
    ParamValue::Enum(id.into())
}

fn f(v: f64) -> ParamValue {
    ParamValue::Float(v)
}

fn run(
    r: &Registry,
    source: Source,
    pattern: &[(&str, ParamValue)],
    module: &str,
    params: &[(&str, ParamValue)],
) -> Captured {
    let stage = Stage {
        module,
        preset: None,
        params,
    };
    capture(r, source, pattern, Some(&stage))
}

fn bars() -> Vec<(&'static str, ParamValue)> {
    vec![("pattern", e("smpte_bars"))]
}

fn flat_colour() -> Vec<(&'static str, ParamValue)> {
    vec![("pattern", e("flat")), ("flat_pb", f(0.2))]
}

fn field(c: &Captured) -> &AnalogField {
    c.fields()[0]
}

/// The biggest difference between two fields' channels, against the largest sample.
fn relative_difference(a: &AnalogField, b: &AnalogField) -> f64 {
    assert_eq!(a.format(), b.format());
    let (mut diff, mut peak) = (0.0f32, 0.0f32);
    for ch in 0..a.format().channel_count() {
        for (x, y) in a.channel(ch).iter().zip(b.channel(ch)) {
            diff = diff.max((x - y).abs());
            peak = peak.max(x.abs());
        }
    }
    f64::from(diff / peak)
}

/// `signal.rf` is the modulator, from composite and from S-Video (summed); the RF pattern
/// source is composite through `signal.rf`'s defaults.
#[test]
fn signal_rf_is_the_modulator() {
    let r = test_registry();
    let got = run(&r, Source::NTSC, &bars(), RF, &[]);
    let composite = AnalogFormat::composite(ColorSystem::NtscM, 4);
    let picture = render_field(&Pattern::SmpteBars, &composite, 0).unwrap();
    let modulator = Modulator::new(composite, &ModulatorSpec::default()).unwrap();
    let want = modulator
        .process(&picture, &Seeder::new(0, NodeId(0)))
        .unwrap();
    assert_eq!(field(&got), &want);
    let svideo = Source::analog("525", "svideo", "ntsc_m");
    let from_svideo = run(&r, svideo, &bars(), RF, &[]);
    assert!(relative_difference(&want, field(&from_svideo)) < 1e-5);
    let source = capture(&r, RF_525, &bars(), None);
    assert_eq!(field(&source), &want);
    assert_eq!(field(&got).format().form, SignalForm::Rf);
}

/// The settings reach the modulator, and an RF input gets the level change only.
#[test]
fn settings_and_level_change() {
    let r = test_registry();
    let params = [
        ("rf_system", e("i")),
        ("strength_dbuv", f(40.0)),
        ("sound_carrier", ParamValue::Bool(false)),
    ];
    let got = run(&r, Source::PAL, &bars(), RF, &params);
    let composite = AnalogFormat::composite(ColorSystem::Pal, 4);
    let picture = render_field(&Pattern::SmpteBars, &composite, 0).unwrap();
    let spec = ModulatorSpec {
        system: Some(mrvs_video::rf::RfSystem::I),
        strength_dbuv: 40.0,
        sound_carrier: false,
        ..ModulatorSpec::default()
    };
    let want = Modulator::new(composite, &spec)
        .unwrap()
        .process(&picture, &Seeder::new(0, NodeId(0)))
        .unwrap();
    assert_eq!(field(&got), &want);

    let source = capture(&r, RF_625, &bars(), None);
    let same = run(&r, RF_625, &bars(), RF, &[]);
    assert_eq!(field(&same), field(&source));
    let down = run(&r, RF_625, &bars(), RF, &[("level_change_db", f(-20.0))]);
    for ch in 0..2 {
        for (a, b) in field(&source)
            .channel(ch)
            .iter()
            .zip(field(&down).channel(ch))
        {
            assert!((a * 0.1 - b).abs() <= a.abs() * 1e-6 + 1e-12, "{a} {b}");
        }
    }
}

/// A2A receives RF: bars come out as the composite source's do.
#[test]
fn a2a_receives_rf() {
    let r = test_registry();
    for (rf, composite) in [(RF_525, Source::NTSC), (RF_625, Source::PAL)] {
        let want = run(&r, composite, &bars(), A2A, &[]);
        let got = run(&r, rf, &bars(), A2A, &[]);
        let g = &want.geometry;
        let vectors = |c: &Captured| component_vectors(g, field(c), 100, 7);
        for (a, b) in vectors(&got).iter().zip(&vectors(&want)) {
            assert!((a.luma - b.luma).abs() < 0.01, "{a:?} vs {b:?}");
            assert!(
                (a.amplitude() - b.amplitude()).abs() < 0.02,
                "{a:?} vs {b:?}"
            );
        }
        let cvbs = run(&r, rf, &bars(), A2A, &[("form", e("composite"))]);
        assert_eq!(field(&cvbs).format().form, SignalForm::Composite);
    }
}

/// B/W through RF (#64): the pattern source's B/W system, systems M and G by default, received
/// by A2A and the ADC with no chroma at all, and the same grey scale as the colour picture's
/// luma.
#[test]
fn black_and_white_rf() {
    let r = test_registry();
    for (lines, mono, colour, system) in [
        ("525", "mono_525", RF_525, "m"),
        ("625", "mono_625", RF_625, "g"),
    ] {
        let rf = Source::analog(lines, "rf", mono);
        let source = capture(&r, rf, &bars(), None);
        assert_eq!(
            field(&source)
                .format()
                .color_system
                .map(|s| s.is_monochrome()),
            Some(true)
        );
        let want = run(&r, colour, &bars(), A2A, &[]);
        for module in [A2A, ADC] {
            let got = run(&r, rf, &bars(), module, &[("rf_system", e(system))]);
            let what = format!("{mono} {module}");
            for f in got.fields() {
                if module == A2A {
                    for n in 0..f.line_count() {
                        assert!(
                            f.line(1, n).iter().chain(f.line(2, n)).all(|v| *v == 0.0),
                            "{what}: chroma on line {n}"
                        );
                    }
                }
            }
            // The ADC's Cb and Cr are neutral everywhere.
            assert_eq!(got.frames().is_empty(), module == A2A, "{what}");
            for f in got.frames() {
                for p in 1..3 {
                    assert!(
                        f.plane(p).data().iter().all(|v| *v == 0.0),
                        "{what}: plane {p}"
                    );
                }
            }
            if module == A2A {
                let g = &want.geometry;
                let vectors = |c: &Captured| component_vectors(g, field(c), 100, 7);
                for (a, b) in vectors(&got).iter().zip(&vectors(&want)) {
                    assert!((a.luma - b.luma).abs() < 0.01, "{what}: {a:?} vs {b:?}");
                    assert!(a.amplitude() == 0.0, "{what}: {a:?}");
                }
            }
        }
    }
}

/// The chroma level of a received flat colour field (luma units), line 100.
fn chroma(c: &Captured) -> f64 {
    let fsc = ColorSystem::NtscM.fsc().unwrap().to_f64() / 1.0e6;
    fit_tone(&Line::from_field(field(c), 0, 100), 10.0, 45.0, fsc).amplitude
}

/// The receiver's settings: fine tuning low loses colour down the Nyquist slope, and a weak
/// signal brings snow.
#[test]
fn receiver_settings() {
    let r = test_registry();
    let to_cvbs = [("form", e("composite"))];
    let tuned = run(&r, RF_525, &flat_colour(), A2A, &to_cvbs);
    let low = run(
        &r,
        RF_525,
        &flat_colour(),
        A2A,
        &[("form", e("composite")), ("fine_tuning_khz", f(-600.0))],
    );
    let loss = 20.0 * libm::log10(chroma(&low) / chroma(&tuned));
    let rf = AnalogFormat {
        form: SignalForm::Rf,
        ..AnalogFormat::composite(ColorSystem::NtscM, 4)
    };
    let gain = |khz: f64| {
        let spec = ReceiverSpec {
            fine_tuning_hz: khz * 1.0e3,
            ..ReceiverSpec::default()
        };
        let r = Receiver::new(rf, &spec).unwrap();
        r.if_response(ColorSystem::NtscM.fsc().unwrap().to_f64()) / r.if_response(0.0)
    };
    let want = 20.0 * libm::log10(gain(-600.0) / gain(0.0));
    assert!(
        want < -15.0 && (loss - want).abs() < 1.0,
        "{loss} dB, not {want}"
    );
    let envelope = run(
        &r,
        RF_525,
        &flat_colour(),
        A2A,
        &[("form", e("composite")), ("detector", e("envelope"))],
    );
    assert_ne!(field(&envelope), field(&tuned));
    // Noise against the source's 70 dBµV: a 20 dB worse noise figure is 20 dB more snow.
    let rms = |c: &Captured| {
        let l = Line::from_field(field(c), 0, 100);
        let r = l.range(10.0, 45.0);
        let mean = l.mean(10.0, 45.0);
        let sum: f64 = r
            .clone()
            .map(|k| (f64::from(l.samples[k]) - mean).powi(2))
            .sum();
        libm::sqrt(sum / r.len() as f64)
    };
    let flat = [("pattern", e("flat"))];
    let quiet = run(&r, RF_525, &flat, A2A, &to_cvbs);
    let noisy = run(
        &r,
        RF_525,
        &flat,
        A2A,
        &[("form", e("composite")), ("noise_figure_db", f(20.0))],
    );
    let more = 20.0 * libm::log10(rms(&noisy) / rms(&quiet));
    assert!((more - 14.0).abs() < 1.5, "{more} dB");
}

/// The ADC receives RF as A2A does, then samples.
#[test]
fn adc_receives_rf() {
    let r = test_registry();
    let want = run(&r, Source::PAL, &bars(), ADC, &[]);
    let got = run(&r, RF_625, &bars(), ADC, &[]);
    let (a, b) = (want.frames()[0], got.frames()[0]);
    assert_eq!(a.format(), b.format());
    for plane in 0..3 {
        let (pa, pb) = (a.plane(plane), b.plane(plane));
        let (mut worst, mut sum, mut count) = (0.0f32, 0.0f64, 0usize);
        for row in 50..250 {
            for (x, y) in pa.row(row)[40..680].iter().zip(&pb.row(row)[40..680]) {
                worst = worst.max((x - y).abs());
                sum += f64::from((x - y).abs());
                count += 1;
            }
        }
        // The IF's upper edge softens chroma edges and trims the burst, which ACC makes up
        // on the chroma (a few per cent); the rest matches.
        let mean = sum / count as f64;
        assert!(worst < 0.1 && mean < 0.01, "plane {plane}: {worst} {mean}");
    }
}

#[test]
fn refusals() {
    let r = test_registry();
    let configure = |module: &str, params: &[(&str, ParamValue)], input: AnalogFormat| {
        let p = r.params_for(module, None, params).unwrap();
        let mut m = r.instantiate(module, &p).unwrap();
        m.configure(&[SignalFormat::AnalogVideo(input)])
            .map_err(|e| e.to_string())
    };
    let ypbpr = AnalogFormat::component(
        mrvs_core::standards::LineStandard::Sd625,
        SignalForm::YPbPr,
        4,
    );
    let err = configure(RF, &[], ypbpr).unwrap_err();
    assert!(err.contains("encode it first"), "{err}");
    let pal = AnalogFormat::composite(ColorSystem::Pal, 4);
    let err = configure(RF, &[("rf_system", e("m"))], pal).unwrap_err();
    assert!(err.contains("525-line"), "{err}");
    let rf = AnalogFormat {
        form: SignalForm::Rf,
        ..pal
    };
    let err = configure("signal.composite", &[], rf).unwrap_err();
    assert!(err.contains("convert.a2a"), "{err}");
    // RF passes through signal.rf with its format.
    assert_eq!(
        configure(RF, &[], rf).unwrap(),
        vec![SignalFormat::AnalogVideo(rf)]
    );
}

/// A pattern source's parameters: RF on 525 lines, `pattern`, `fields` long.
fn rf_source(r: &Registry, pattern: &str, fields: f64) -> mrvs_core::module::Params {
    r.params_for(
        "input.analog_test_pattern",
        None,
        &[
            ("standard", e("525")),
            ("form", e("rf")),
            ("system", e("ntsc_m")),
            ("pattern", e(pattern)),
            ("duration_s", f(fields / 59.94 - 0.001)),
        ],
    )
    .unwrap()
}

/// With interference on, `signal.rf` takes the other station on a second input, pairs the
/// fields in order and adds it as the channel does; wanted fields left without a partner go
/// out without one.
#[test]
fn interferer_input() {
    let r = test_registry();
    let channel_params = [
        ("interference", e("co_channel")),
        ("interferer_offset_khz", f(1.5)),
        ("interferer_timing_lines", f(40.0)),
        ("ghosts", ParamValue::Int(1)),
    ];
    let p = r.params_for(RF, None, &channel_params).unwrap();
    let ports = r.instantiate(RF, &p).unwrap().ports();
    assert_eq!(ports.inputs.len(), 3);
    assert_eq!(ports.inputs[1].name, "interferer");
    assert_eq!(ports.inputs[2].name, "audio");
    let mut g = Graph::new();
    let wanted = g.add_node(
        "input.analog_test_pattern",
        "Wanted",
        rf_source(&r, "smpte_bars", 3.0),
    );
    let other = g.add_node(
        "input.analog_test_pattern",
        "Other",
        rf_source(&r, "pulse_bar", 1.0),
    );
    let weaker = g.add_node(
        RF,
        "Weaker",
        r.params_for(RF, None, &[("level_change_db", f(-30.0))])
            .unwrap(),
    );
    let mix = g.add_node(RF, "Channel", p);
    g.connect(other, 0, weaker, 0).unwrap();
    g.connect(wanted, 0, mix, 0).unwrap();
    g.connect(weaker, 0, mix, 1).unwrap();
    let out = capture_graph(&r, g, mix, SignalKind::AnalogVideo, None);
    assert_eq!(out.units.len(), 3);
    let fields: Vec<&AnalogField> = out
        .units
        .iter()
        .map(|u| match &**u {
            Signal::AnalogVideo(f) => f,
            _ => panic!("a field"),
        })
        .collect();
    // The engine, from the same sources.
    let bars = capture(&r, RF_525, &bars(), None);
    let pulse = capture(&r, RF_525, &[("pattern", e("pulse_bar"))], None);
    let quieter = Channel::new(
        *pulse.fields()[0].format(),
        &ChannelSpec {
            level_change_db: -30.0,
            ..ChannelSpec::default()
        },
    )
    .unwrap()
    .process(pulse.fields()[0], None, &Seeder::new(0, NodeId(0)))
    .unwrap();
    let spec = ChannelSpec {
        echoes: vec![Echo {
            delay_us: 2.0,
            level_db: -10.0,
            phase_deg: 0.0,
        }],
        interference: Some(Interference {
            kind: InterfererKind::CoChannel,
            offset_hz: 1500.0,
            timing_lines: 40.0,
        }),
        ..ChannelSpec::default()
    };
    let channel = Channel::new(*bars.fields()[0].format(), &spec).unwrap();
    let seeder = Seeder::new(0, NodeId(0));
    let want = channel
        .process(bars.fields()[0], Some(&quieter), &seeder)
        .unwrap();
    assert!(relative_difference(&want, fields[0]) < 1e-6);
    // The later fields had no partner: the ghost only.
    let mut g = Graph::new();
    let source = g.add_node(
        "input.analog_test_pattern",
        "Wanted",
        rf_source(&r, "smpte_bars", 3.0),
    );
    let alone = capture_graph(&r, g, source, SignalKind::AnalogVideo, None);
    for (k, unit) in alone.units.iter().enumerate().skip(1) {
        let Signal::AnalogVideo(wanted) = &**unit else {
            panic!("a field")
        };
        let want = channel.process(wanted, None, &seeder).unwrap();
        assert!(relative_difference(&want, fields[k]) < 1e-6, "field {k}");
    }
}

/// The presets set the modulator's quality.
#[test]
fn presets() {
    let r = test_registry();
    let plain = run(&r, Source::NTSC, &bars(), RF, &[]);
    for preset in ["transmitter", "vcr", "console"] {
        let stage = Stage {
            module: RF,
            preset: Some(preset),
            params: &[],
        };
        let got = capture(&r, Source::NTSC, &bars(), Some(&stage));
        assert_ne!(field(&got), field(&plain), "{preset}");
    }
    let p = r.params_for(RF, Some("console"), &[]).unwrap();
    assert_eq!(p.f64("video_gain_db"), 2.0);
    assert_eq!(p.f64("chroma_delay_ns"), 150.0);
}

/// The receiver's overload and selectivity reach the engine.
#[test]
fn receiver_overload_and_selectivity() {
    let r = test_registry();
    let to_cvbs = [("form", e("composite"))];
    let normal = run(&r, RF_525, &flat_colour(), A2A, &to_cvbs);
    let overloaded = run(
        &r,
        RF_525,
        &flat_colour(),
        A2A,
        &[("form", e("composite")), ("overload_dbuv", f(70.0))],
    );
    let level = |c: &Captured| Line::from_field(field(c), 0, 100).mean(10.0, 45.0);
    // At its overload point the sync tips compress and the AGC lifts the picture's carrier
    // levels: less contrast against blanking.
    assert!(
        level(&overloaded) < level(&normal) - 0.02,
        "{} vs {}",
        level(&overloaded),
        level(&normal)
    );
    let p = r
        .params_for(A2A, None, &[("selectivity_db", f(30.0))])
        .unwrap();
    assert_eq!(p.f64("selectivity_db"), 30.0);
}

/// A field's sync depth, from its tip against blanking (0 V), as a fraction of nominal.
fn tip_depth(field: &AnalogField) -> f64 {
    let fs = field.format().sample_rate.hz().to_f64() / 1.0e6;
    let lines = 40..200u32;
    let count = lines.len() as f64;
    let tip = lines
        .map(|n| Line::new(field.line(0, n).to_vec(), fs, 0.0).mean(0.8, 3.5))
        .sum::<f64>()
        / count;
    tip / field.format().levels.sync_tip_v
}

/// The receiver's sensitivity reaches the engine (#116): the 70 dBµV source through a receiver
/// that needs 80 comes out 10 dB down.
#[test]
fn receiver_sensitivity() {
    let r = test_registry();
    let flat = [("pattern", e("flat"))];
    let to_cvbs = [("form", e("composite"))];
    let full = run(&r, RF_525, &flat, A2A, &to_cvbs);
    let short = run(
        &r,
        RF_525,
        &flat,
        A2A,
        &[("form", e("composite")), ("sensitivity_dbuv", f(80.0))],
    );
    let (a, b) = (tip_depth(field(&full)), tip_depth(field(&short)));
    assert!((a - 1.0).abs() < 0.01, "{a}");
    let down = 20.0 * libm::log10(b / a);
    assert!((down + 10.0).abs() < 0.3, "{down} dB");
}

/// The period receivers (#116) on A2A and the ADC: each sets the receiver's sensitivity, noise
/// figure, detector, overload and selectivity, and a 40 dBµV station comes out as far down as
/// its sensitivity says: 15 dB on the 1970s portable, 5 on the 1980s set, none on the 1990s one.
#[test]
fn receiver_presets() {
    let r = test_registry();
    let table = [
        ("portable_1970s", 55.0, 10.0, "envelope", 85.0, 35.0),
        ("set_1980s", 45.0, 7.0, "envelope", 90.0, 45.0),
        ("good_1990s", 30.0, 5.0, "synchronous", 100.0, 60.0),
    ];
    for module in [A2A, ADC] {
        for (id, sensitivity, nf, detector, overload, selectivity) in table {
            let p = r.params_for(module, Some(id), &[]).unwrap();
            assert_eq!(p.f64("sensitivity_dbuv"), sensitivity, "{module} {id}");
            assert_eq!(p.f64("noise_figure_db"), nf, "{module} {id}");
            assert_eq!(p.enum_id("detector"), detector, "{module} {id}");
            assert_eq!(p.f64("overload_dbuv"), overload, "{module} {id}");
            assert_eq!(p.f64("selectivity_db"), selectivity, "{module} {id}");
            // The tuning and the system are left alone.
            let d = r.params_for(module, None, &[]).unwrap();
            assert_eq!(p.f64("fine_tuning_khz"), d.f64("fine_tuning_khz"));
            assert_eq!(p.enum_id("rf_system"), d.enum_id("rf_system"));
        }
    }
    for (id, sensitivity, ..) in table {
        let mut g = Graph::new();
        let source = g.add_node(
            "input.analog_test_pattern",
            "Station",
            rf_source(&r, "flat", 2.0),
        );
        let fade = g.add_node(
            RF,
            "Fringe",
            r.params_for(RF, None, &[("level_change_db", f(-30.0))])
                .unwrap(),
        );
        let set = g.add_node(
            A2A,
            "Set",
            r.params_for(A2A, Some(id), &[("form", e("composite"))])
                .unwrap(),
        );
        g.connect(source, 0, fade, 0).unwrap();
        g.connect(fade, 0, set, 0).unwrap();
        let out = capture_graph(&r, g, set, SignalKind::AnalogVideo, None);
        let Signal::AnalogVideo(last) = &*out.units[1] else {
            panic!("a field")
        };
        let down = 20.0 * libm::log10(tip_depth(last));
        let want = (40.0 - sensitivity).min(0.0);
        assert!((down - want).abs() < 1.0, "{id}: {down} dB, not {want}");
    }
}
