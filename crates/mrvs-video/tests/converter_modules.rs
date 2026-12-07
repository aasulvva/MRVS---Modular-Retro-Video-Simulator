//! The converters in a pipeline: pattern source → converter → capture. `convert.a2a`'s paths
//! (encode, split, decode, transcode, pass through) against the modules and engines it wires
//! in; `convert.dac` against the analog pattern; `convert.adc` with #14's zone-plate acceptance
//! and a DAC → ADC round trip.

use mrvs_core::Rational;
use mrvs_core::graph::Graph;
use mrvs_core::module::{ParamValue, Registry};
use mrvs_core::signal::{
    AnalogField, AnalogFormat, Frame, PlaneKind, Range, Signal, SignalForm, SignalFormat,
    SignalKind, SyncType,
};
use mrvs_core::standards::{ColorSystem, HdRate, HdScan, LineStandard};
use mrvs_measure::harness::{Captured, Source, Stage, capture, capture_graph};
use mrvs_measure::measure::{Vector, bar_vectors, component_vectors};
use mrvs_measure::{Line, test_registry};
use mrvs_video::generate::render_field;
use mrvs_video::pattern::Pattern;
use mrvs_video::raster::Raster;

fn e(id: &str) -> ParamValue {
    ParamValue::Enum(id.into())
}

const A2A: &str = "convert.a2a";

/// `pattern` (with `extra` source params) from `source` through `module` with `params`.
fn run(
    r: &Registry,
    source: Source,
    pattern: &str,
    extra: &[(&str, ParamValue)],
    module: &str,
    params: &[(&str, ParamValue)],
) -> Captured {
    let stage = Stage {
        module,
        preset: None,
        params,
    };
    let mut p = vec![("pattern", e(pattern))];
    p.extend(extra.iter().cloned());
    capture(r, source, &p, Some(&stage))
}

fn same(a: &Captured, b: &Captured) {
    let (fa, fb) = (a.fields(), b.fields());
    assert_eq!(fa.len(), fb.len());
    for (x, y) in fa.iter().zip(&fb) {
        assert_eq!(x, y);
    }
}

/// Fields for about `s` seconds.
fn duration(s: f64) -> (&'static str, ParamValue) {
    ("duration_s", ParamValue::Float(s))
}

#[test]
fn encodes_like_signal_composite() {
    let r = test_registry();
    for form in ["composite", "svideo"] {
        let a = run(
            &r,
            Source::YPBPR_525,
            "smpte_bars",
            &[],
            A2A,
            &[("form", e(form))],
        );
        let module = if form == "composite" {
            "signal.composite"
        } else {
            "signal.svideo"
        };
        let b = run(&r, Source::YPBPR_525, "smpte_bars", &[], module, &[]);
        same(&a, &b);
    }
}

#[test]
fn splits_like_signal_svideo() {
    let r = test_registry();
    let sep = [("separation", e("adaptive_3d"))];
    let mut params = sep.to_vec();
    params.push(("form", e("svideo")));
    let extra = [duration(0.1)];
    let a = run(&r, Source::NTSC, "zone_plate", &extra, A2A, &params);
    let b = run(
        &r,
        Source::NTSC,
        "zone_plate",
        &extra,
        "signal.svideo",
        &sep,
    );
    assert!(a.fields().len() > 4);
    same(&a, &b);
}

fn angle_diff(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(360.0);
    d.min(360.0 - d)
}

fn close(got: &[Vector], want: &[Vector], what: &str) {
    for (k, (g, w)) in got.iter().zip(want).enumerate() {
        assert!(
            (g.luma - w.luma).abs() < 0.01,
            "{what} bar {k} luma: {g:?} {w:?}"
        );
        if w.amplitude() > 0.05 {
            assert!(
                (g.amplitude() / w.amplitude() - 1.0).abs() < 0.02,
                "{what} bar {k} saturation: {g:?} {w:?}"
            );
            assert!(
                angle_diff(g.angle_deg(), w.angle_deg()) < 2.0,
                "{what} bar {k} hue: {g:?} {w:?}"
            );
        }
    }
}

#[test]
fn decodes_to_component() {
    let r = test_registry();
    for (source, standard, pattern, id, bars) in [
        (
            Source::NTSC,
            LineStandard::Sd525,
            Pattern::SmpteBars,
            "smpte_bars",
            7,
        ),
        (
            Source::PAL,
            LineStandard::Sd625,
            Pattern::EbuBars,
            "ebu_bars",
            8,
        ),
    ] {
        let got = run(&r, source, id, &[], A2A, &[]);
        let field = got.fields()[0];
        assert_eq!(field.format().form, SignalForm::YPbPr);
        let want = render_field(
            &pattern,
            &AnalogFormat::component(standard, SignalForm::YPbPr, 4),
            0,
        )
        .unwrap();
        let n = 100;
        close(
            &component_vectors(&got.geometry, field, n, bars),
            &component_vectors(&got.geometry, &want, n, bars),
            &format!("{standard:?}"),
        );

        // RGBHV, and Betacam levels on 525.
        let params = [("form", e("rgb")), ("sync", e("separate_hv"))];
        let got = run(&r, source, id, &[], A2A, &params);
        let fmt = got.fields()[0].format();
        assert_eq!(
            (fmt.form, fmt.sync, fmt.channel_count()),
            (SignalForm::Rgb, SyncType::SeparateHv, 5)
        );
        if standard == LineStandard::Sd525 {
            let got = run(&r, source, id, &[], A2A, &[("levels", e("betacam_us"))]);
            assert!((got.fields()[0].format().levels.chroma_peak_v - 0.4667).abs() < 1e-9);
        }
    }
}

/// Fields held back by the 3D separators all arrive, in order, with their own indices.
#[test]
fn latency_is_drained() {
    let r = test_registry();
    for (source, separation) in [
        (Source::NTSC, "adaptive_3d"),
        (Source::PAL, "adaptive_3d"),
        (Source::PAL, "transform_pal_3d"),
    ] {
        let extra = [duration(0.2)];
        let input = capture(
            &r,
            source,
            &[("pattern", e("ebu_bars")), duration(0.2)],
            None,
        );
        let got = run(
            &r,
            source,
            "ebu_bars",
            &extra,
            A2A,
            &[("separation", e(separation))],
        );
        let indices: Vec<u64> = got.fields().iter().map(|f| f.field_index()).collect();
        let want: Vec<u64> = input.fields().iter().map(|f| f.field_index()).collect();
        assert!(want.len() >= 10);
        assert_eq!(indices, want, "{separation}");
    }
}

/// NTSC-M to PAL-M (both 525 lines): decoded and encoded again, the bars land where encoding
/// the same bars straight to PAL-M puts them.
#[test]
fn transcodes_between_systems() {
    let r = test_registry();
    let got = run(
        &r,
        Source::NTSC,
        "smpte_bars",
        &[],
        A2A,
        &[("form", e("composite")), ("system", e("pal_m"))],
    );
    let field = got.fields()[0];
    assert_eq!(field.format().color_system, Some(ColorSystem::PalM));
    let want = render_field(
        &Pattern::SmpteBars,
        &AnalogFormat::composite(ColorSystem::PalM, 4),
        0,
    )
    .unwrap();
    for n in [100, 101] {
        close(
            &bar_vectors(&got.geometry, field, n, 7),
            &bar_vectors(&got.geometry, &want, n, 7),
            &format!("line {n}"),
        );
    }
}

/// R.m.s. Pb and Pr over the middle of the picture.
fn chroma_rms(field: &AnalogField) -> f64 {
    let raster = Raster::new(*field.format()).unwrap();
    let w = raster.active_width_us();
    let fim = field.field_in_frame();
    let lines: Vec<u32> = (0..field.line_count())
        .filter(|&n| raster.active(raster.frame_line(fim, n)).is_some())
        .collect();
    let lines = &lines[4..lines.len() - 4];
    let mut sum = 0.0;
    let mut count = 0usize;
    for &n in lines {
        for ch in [1, 2] {
            let line = Line::from_field(field, ch, n);
            for i in line.range(1.5, w - 1.5) {
                sum += f64::from(line.samples[i]).powi(2);
                count += 1;
            }
        }
    }
    libm::sqrt(sum / count as f64)
}

/// A still PAL zone plate decoded with the notch shows far more false colour than with the 3D
/// comb (#14's acceptance asks the same of the ADC).
#[test]
fn notch_and_3d_comb_differ_on_the_zone_plate() {
    let r = test_registry();
    let extra = [duration(0.25), ("zone_speed", ParamValue::Float(0.0))];
    let rms = |separation: &str| {
        let got = run(
            &r,
            Source::PAL,
            "zone_plate",
            &extra,
            A2A,
            &[("separation", e(separation))],
        );
        let fields = got.fields();
        assert!(fields.len() >= 12);
        chroma_rms(fields[8])
    };
    let (notch, comb) = (rms("notch"), rms("adaptive_3d"));
    println!("zone plate false colour: notch {notch:.4}, 3D comb {comb:.4}");
    assert!(notch > 4.0 * comb, "notch {notch}, 3D comb {comb}");
}

#[test]
fn passes_the_same_form_through() {
    let r = test_registry();
    let got = run(
        &r,
        Source::PAL,
        "ebu_bars",
        &[],
        A2A,
        &[("form", e("composite"))],
    );
    let want = render_field(
        &Pattern::EbuBars,
        &AnalogFormat::composite(ColorSystem::Pal, 4),
        0,
    )
    .unwrap();
    assert_eq!(got.fields()[0], &want);
    let got = run(&r, Source::YPBPR_625, "ebu_bars", &[], A2A, &[]);
    let want = render_field(
        &Pattern::EbuBars,
        &AnalogFormat::component(LineStandard::Sd625, SignalForm::YPbPr, 4),
        0,
    )
    .unwrap();
    assert_eq!(got.fields()[0], &want);
}

/// Instantiates the A2A with `params` and configures it for `input`.
fn configure(
    r: &Registry,
    params: &[(&str, ParamValue)],
    input: AnalogFormat,
) -> Result<SignalFormat, String> {
    let p = r.params_for(A2A, None, params).map_err(|e| e.to_string())?;
    let mut m = r.instantiate(A2A, &p).map_err(|e| e.to_string())?;
    let out = m
        .configure(&[SignalFormat::AnalogVideo(input)])
        .map_err(|e| e.to_string())?;
    Ok(out[0].clone())
}

#[test]
fn refusals() {
    let r = test_registry();
    // SECAM decodes, splits and passes through; a component signal encodes to SECAM; SECAM
    // stays on 625 lines.
    let secam = AnalogFormat::composite(ColorSystem::Secam, 4);
    for form in ["ypbpr", "svideo"] {
        assert!(configure(&r, &[("form", e(form))], secam).is_ok(), "{form}");
    }
    let to_ntsc = [("form", e("composite")), ("system", e("ntsc_m"))];
    assert!(configure(&r, &to_ntsc, secam).is_err());
    let out = configure(&r, &[("form", e("composite"))], secam).unwrap();
    assert_eq!(out, SignalFormat::AnalogVideo(secam));
    let ypbpr = AnalogFormat::component(LineStandard::Sd625, SignalForm::YPbPr, 4);
    let params = [("form", e("composite")), ("system", e("secam"))];
    assert_eq!(
        configure(&r, &params, ypbpr).unwrap(),
        SignalFormat::AnalogVideo(secam)
    );
    let hd = AnalogFormat::component(
        LineStandard::Hd1080 {
            rate: HdRate::R25,
            scan: HdScan::Interlaced,
        },
        SignalForm::YPbPr,
        2,
    );
    assert!(configure(&r, &[("form", e("composite"))], hd).is_err());
    assert!(configure(&r, &[("form", e("rgb"))], hd).is_ok());
    let pal = AnalogFormat::composite(ColorSystem::Pal, 4);
    let err = configure(
        &r,
        &[("form", e("composite")), ("system", e("ntsc_m"))],
        pal,
    )
    .unwrap_err();
    assert!(err.contains("convert.standards_converter"), "{err}");
    let rf = AnalogFormat {
        form: SignalForm::Rf,
        ..pal
    };
    // RF is received first; the receiver's system must have the signal's lines.
    assert_eq!(
        configure(&r, &[("form", e("composite"))], rf).unwrap(),
        SignalFormat::AnalogVideo(pal)
    );
    let err = configure(&r, &[("rf_system", e("m"))], rf).unwrap_err();
    assert!(err.contains("525-line"), "{err}");
}

// --- convert.dac -----------------------------------------------------------------------------

const DAC: &str = "convert.dac";

/// Digital bars through the DAC land on the analog pattern source's bars, in every form.
#[test]
fn dac_renders_every_form() {
    let r = test_registry();
    for (raster, standard, system, pattern, id, bars) in [
        (
            "480i",
            LineStandard::Sd525,
            ColorSystem::NtscM,
            Pattern::SmpteBars,
            "smpte_bars",
            7,
        ),
        (
            "576i",
            LineStandard::Sd625,
            ColorSystem::Pal,
            Pattern::EbuBars,
            "ebu_bars",
            8,
        ),
    ] {
        let source = Source::digital(raster);
        let got = run(&r, source, id, &[], DAC, &[]);
        let field = got.fields()[0];
        assert_eq!(field.format().form, SignalForm::YPbPr);
        assert_eq!(field.format().line_standard, standard);
        let want = render_field(
            &pattern,
            &AnalogFormat::component(standard, SignalForm::YPbPr, 4),
            0,
        )
        .unwrap();
        close(
            &component_vectors(&got.geometry, field, 100, bars),
            &component_vectors(&got.geometry, &want, 100, bars),
            &format!("{raster} YPbPr"),
        );
        for form in ["composite", "svideo"] {
            let got = run(&r, source, id, &[], DAC, &[("form", e(form))]);
            let field = got.fields()[0];
            assert_eq!(field.format().color_system, Some(system));
            if form == "composite" {
                let want = render_field(&pattern, &AnalogFormat::composite(system, 4), 0).unwrap();
                close(
                    &bar_vectors(&got.geometry, field, 100, bars),
                    &bar_vectors(&got.geometry, &want, 100, bars),
                    &format!("{raster} composite"),
                );
            } else {
                assert_eq!(field.format().form, SignalForm::SVideo);
            }
        }
        let got = run(
            &r,
            source,
            id,
            &[],
            DAC,
            &[("form", e("rgb")), ("sync", e("separate_hv"))],
        );
        let fmt = got.fields()[0].format();
        assert_eq!(
            (fmt.form, fmt.sync, fmt.channel_count()),
            (SignalForm::Rgb, SyncType::SeparateHv, 5)
        );
    }
}

/// Two fields per interlaced frame, in order.
#[test]
fn dac_sends_both_fields() {
    let r = test_registry();
    let got = run(
        &r,
        Source::digital("576i"),
        "ebu_bars",
        &[duration(0.1)],
        DAC,
        &[],
    );
    let indices: Vec<u64> = got.fields().iter().map(|f| f.field_index()).collect();
    assert!(indices.len() >= 4);
    assert_eq!(indices, (0..indices.len() as u64).collect::<Vec<_>>());
}

#[test]
fn dac_refusals() {
    let r = test_registry();
    let configure = |raster: &str, params: &[(&str, ParamValue)]| -> Result<SignalFormat, String> {
        let p = r.params_for(DAC, None, params).map_err(|e| e.to_string())?;
        let mut m = r.instantiate(DAC, &p).map_err(|e| e.to_string())?;
        let input = mrvs_video::generate::DigitalRaster::find(raster)
            .unwrap()
            .format(false, 10);
        let out = m
            .configure(&[SignalFormat::DigitalVideo(input)])
            .map_err(|e| e.to_string())?;
        Ok(out[0].clone())
    };
    assert!(configure("1080i50", &[]).is_ok());
    assert!(configure("1080i50", &[("form", e("composite"))]).is_err());
    let SignalFormat::AnalogVideo(out) = configure("576i", &[("raster", e("480i"))]).unwrap()
    else {
        panic!("analog out");
    };
    assert_eq!(out.line_standard, LineStandard::Sd525);
}

// --- convert.adc -----------------------------------------------------------------------------

const ADC: &str = "convert.adc";

/// R.m.s. Cb and Cr over the middle of a frame.
fn frame_chroma_rms(frame: &Frame) -> f64 {
    let (w, h) = (
        frame.format().width as usize,
        frame.format().height as usize,
    );
    let mut sum = 0.0;
    let mut count = 0usize;
    for p in [1, 2] {
        let plane = frame.plane(p);
        for y in h / 8..h - h / 8 {
            for v in &plane.row(y)[w / 16..w - w / 16] {
                sum += f64::from(*v).powi(2);
                count += 1;
            }
        }
    }
    libm::sqrt(sum / count as f64)
}

/// #14's acceptance: a still zone plate through composite and the ADC shows far more false
/// colour with the notch than with the 3D comb.
#[test]
fn adc_notch_and_3d_comb_differ_on_the_zone_plate() {
    let r = test_registry();
    let extra = [duration(0.2), ("zone_speed", ParamValue::Float(0.0))];
    for (source, name) in [(Source::PAL, "PAL"), (Source::NTSC, "NTSC")] {
        let rms = |separation: &str| {
            let got = run(
                &r,
                source,
                "zone_plate",
                &extra,
                ADC,
                &[("separation", e(separation))],
            );
            let frames = got.frames();
            assert!(frames.len() >= 5);
            frame_chroma_rms(frames[4])
        };
        let (notch, comb) = (rms("notch"), rms("adaptive_3d"));
        println!(
            "{name} zone plate false colour through the ADC: notch {notch:.4}, 3D comb {comb:.4}"
        );
        assert!(notch > 4.0 * comb, "{name}: notch {notch}, 3D comb {comb}");
    }
}

/// Frames held back by the decoder all arrive, one per field pair.
#[test]
fn adc_drains_the_decoder() {
    let r = test_registry();
    for source in [Source::NTSC, Source::PAL] {
        let input = capture(
            &r,
            source,
            &[("pattern", e("ebu_bars")), duration(0.2)],
            None,
        );
        let got = run(
            &r,
            source,
            "ebu_bars",
            &[duration(0.2)],
            ADC,
            &[("separation", e("adaptive_3d"))],
        );
        assert_eq!(got.frames().len(), input.fields().len().div_ceil(2));
    }
}

/// 576i digital bars through the DAC and back through the ADC: the codes inside each bar are
/// the input's within 2 (only the filters stand between them).
#[test]
fn dac_then_adc_round_trips() {
    let r = test_registry();
    let source = Source::digital("576i");
    let input = capture(&r, source, &[("pattern", e("ebu_bars"))], None);
    let want = input.frames()[0];
    let pattern = r
        .params_for(
            "input.test_pattern",
            None,
            &[
                ("pattern", e("ebu_bars")),
                ("raster", e("576i")),
                ("model", e("ycbcr")),
                duration(0.001),
            ],
        )
        .unwrap();
    let mut g = Graph::new();
    let a = g.add_node("input.test_pattern", "Pattern", pattern);
    let b = g.add_node(DAC, "DAC", r.params_for(DAC, None, &[]).unwrap());
    let c = g.add_node(ADC, "ADC", r.params_for(ADC, None, &[]).unwrap());
    g.connect(a, 0, b, 0).unwrap();
    g.connect(b, 0, c, 0).unwrap();
    let got = capture_graph(&r, g, c, SignalKind::DigitalVideo, None);
    let Signal::DigitalVideo(frame) = &*got.units[0] else {
        panic!("a frame");
    };
    assert_eq!(
        (frame.format().width, frame.format().height),
        (want.format().width, want.format().height)
    );
    let mut worst = 0.0f32;
    for p in 0..3 {
        let (g, w) = (frame.plane(p), want.plane(p));
        for y in (40..540).step_by(7) {
            for bar in 0..8 {
                for x in bar * 90 + 25..bar * 90 + 65 {
                    worst = worst.max((g.row(y)[x] - w.row(y)[x]).abs());
                }
            }
        }
    }
    println!(
        "DAC → ADC: worst difference inside the bars {:.2} codes",
        worst * 876.0
    );
    assert!(worst < 2.0 / 876.0, "{worst}");
}

/// The 4fsc widths and pixel aspect ratios, from composite.
#[test]
fn adc_sample_rates() {
    let r = test_registry();
    for (source, width, par) in [
        (Source::NTSC, 768, Rational::new(6, 7)),
        (
            Source::PAL,
            948,
            Rational::new(12, 11).mul(Rational::new(13_500_000, 17_734_475)),
        ),
    ] {
        let got = run(
            &r,
            source,
            "ebu_bars",
            &[],
            ADC,
            &[("sample_rate", e("4fsc"))],
        );
        let fmt = got.frames()[0].format();
        assert_eq!((fmt.width, fmt.par), (width, par));
    }
    let got = run(
        &r,
        Source::YPBPR_525,
        "ebu_bars",
        &[],
        ADC,
        &[("active_width", e("full")), ("bits", e("8"))],
    );
    let frame = got.frames()[0];
    assert_eq!((frame.format().width, frame.format().height), (858, 526));
    // 8-bit: every value is on an 8-bit code.
    let codes = frame
        .plane(0)
        .export_u16(PlaneKind::Luma, 8, Range::Limited);
    let mut back = frame.plane(0).clone();
    back.import_u16(&codes, PlaneKind::Luma, 8, Range::Limited);
    assert_eq!(&back, frame.plane(0));
    // RGB with separate sync is converted first.
    let got = run(
        &r,
        Source::analog("625", "rgb", "pal"),
        "ebu_bars",
        &[("sync", e("separate_hv"))],
        ADC,
        &[],
    );
    let y = got.frames()[0].plane(0).row(300)[45];
    assert!((y - 1.0).abs() < 0.01, "{y}");
}

#[test]
fn adc_refusals() {
    let r = test_registry();
    let configure = |input: AnalogFormat, params: &[(&str, ParamValue)]| {
        let p = r.params_for(ADC, None, params).unwrap();
        let mut m = r.instantiate(ADC, &p).unwrap();
        m.configure(&[SignalFormat::AnalogVideo(input)])
            .map_err(|e| e.to_string())
    };
    let rf = AnalogFormat {
        form: SignalForm::Rf,
        ..AnalogFormat::composite(ColorSystem::Pal, 4)
    };
    // RF is received first; the receiver's system must have the signal's lines.
    assert!(configure(rf, &[]).is_ok());
    let err = configure(rf, &[("rf_system", ParamValue::Enum("m".into()))]).unwrap_err();
    assert!(err.contains("525-line"), "{err}");
    let hd = AnalogFormat::component(
        LineStandard::Hd1080 {
            rate: HdRate::R25,
            scan: HdScan::Interlaced,
        },
        SignalForm::YPbPr,
        2,
    );
    assert!(configure(hd, &[]).is_ok());
    assert!(configure(hd, &[("active_width", e("704"))]).is_err());
}

/// The vectors of the first seven EBU bars on line `n` of a YPbPr field, each from 60% to 90%
/// across: where SECAM's clipped steps between saturated bars have settled.
fn settled_vectors(field: &AnalogField, n: u32) -> Vec<Vector> {
    let raster = Raster::new(*field.format()).unwrap();
    let w = mrvs_video::generate::analog_geometry(&raster).width_us / 8.0;
    let [y, pb, pr] = [0, 1, 2].map(|ch| Line::from_field_with(&raster, field, ch, n));
    (0..7)
        .map(|k| {
            let (a, b) = ((k as f64 + 0.6) * w, (k as f64 + 0.9) * w);
            let (u, v) = mrvs_video::colour::pbpr_to_uv(pb.mean(a, b), pr.mean(a, b));
            Vector {
                luma: y.mean(a, b),
                u,
                v,
            }
        })
        .collect()
}

/// SECAM through the converters: the A2A decodes it (within 2°, 3% and 1% luma of the bars,
/// as `tests/secam_decode.rs`) and splits it; PAL → SECAM → YPbPr transcodes; the
/// identification setting reaches the decoder; the ADC samples it at 13.5 MHz or PAL's 4fsc.
#[test]
fn secam_through_the_converters() {
    let r = test_registry();
    let secam = Source::analog("625", "composite", "secam");
    let want = render_field(
        &Pattern::EbuBars,
        &AnalogFormat::component(LineStandard::Sd625, SignalForm::YPbPr, 4),
        0,
    )
    .unwrap();
    let check = |field: &AnalogField, what: &str| {
        for n in [100, 101] {
            for (k, (g, w)) in settled_vectors(field, n)
                .iter()
                .zip(&settled_vectors(&want, n))
                .enumerate()
            {
                assert!(
                    (g.luma - w.luma).abs() < 0.01,
                    "{what} bar {k}: {g:?} {w:?}"
                );
                if w.amplitude() > 0.05 {
                    assert!(
                        (g.amplitude() / w.amplitude() - 1.0).abs() < 0.03,
                        "{what} bar {k}: {g:?} {w:?}"
                    );
                    assert!(
                        angle_diff(g.angle_deg(), w.angle_deg()) < 2.0,
                        "{what} bar {k}: {g:?} {w:?}"
                    );
                }
            }
        }
    };
    let got = run(&r, secam, "ebu_bars", &[], A2A, &[]);
    check(got.fields()[0], "SECAM → YPbPr");
    let split = run(&r, secam, "ebu_bars", &[], A2A, &[("form", e("svideo"))]);
    assert_eq!(split.fields()[0].format().form, SignalForm::SVideo);
    assert_eq!(
        split.fields()[0].format().color_system,
        Some(ColorSystem::Secam)
    );
    // The line switch locked the wrong way: wrong colours.
    let swapped = run(
        &r,
        secam,
        "ebu_bars",
        &[],
        A2A,
        &[("secam_ident", e("swapped"))],
    );
    assert_ne!(swapped.fields()[0], got.fields()[0]);

    // PAL → SECAM → YPbPr.
    let mut g = Graph::new();
    let pattern = r
        .params_for(
            "input.analog_test_pattern",
            None,
            &[
                ("pattern", e("ebu_bars")),
                ("standard", e("625")),
                ("form", e("composite")),
                ("system", e("pal")),
                duration(0.001),
            ],
        )
        .unwrap();
    let a = g.add_node("input.analog_test_pattern", "Pattern", pattern);
    let to_secam = r
        .params_for(
            A2A,
            None,
            &[("form", e("composite")), ("system", e("secam"))],
        )
        .unwrap();
    let b = g.add_node(A2A, "To SECAM", to_secam);
    let c = g.add_node(A2A, "To YPbPr", r.params_for(A2A, None, &[]).unwrap());
    g.connect(a, 0, b, 0).unwrap();
    g.connect(b, 0, c, 0).unwrap();
    let out = capture_graph(&r, g, c, SignalKind::AnalogVideo, None);
    let Signal::AnalogVideo(field) = &*out.units[0] else {
        panic!("a field");
    };
    check(field, "PAL → SECAM → YPbPr");

    // The ADC: 13.5 MHz, and PAL's 4fsc.
    let got = run(&r, secam, "ebu_bars", &[], ADC, &[]);
    assert_eq!(got.frames()[0].format().width, 720);
    let got = run(
        &r,
        secam,
        "ebu_bars",
        &[],
        ADC,
        &[("sample_rate", e("4fsc"))],
    );
    let fmt = got.frames()[0].format();
    assert_eq!(
        (fmt.width, fmt.par),
        (
            948,
            Rational::new(12, 11).mul(Rational::new(13_500_000, 17_734_475))
        )
    );
}
