//! `convert.a2a` in a pipeline: pattern source → A2A → capture. Each path (encode, split,
//! decode, transcode, pass through) against the module or engine it wires in.

use mrvs_core::module::{ParamValue, Registry};
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm, SignalFormat, SyncType};
use mrvs_core::standards::{ColorSystem, HdRate, HdScan, LineStandard};
use mrvs_measure::harness::{Captured, Source, Stage, capture};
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
        .configure(&[SignalFormat::Analog(input)])
        .map_err(|e| e.to_string())?;
    Ok(out[0].clone())
}

#[test]
fn refusals() {
    let r = test_registry();
    let secam = AnalogFormat::composite(ColorSystem::Secam, 4);
    for form in ["ypbpr", "composite", "svideo"] {
        let err = configure(&r, &[("form", e(form))], secam).unwrap_err();
        assert!(err.contains("#15"), "{form}: {err}");
    }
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
    assert!(err.contains("#66"), "{err}");
    let rf = AnalogFormat {
        form: SignalForm::Rf,
        ..pal
    };
    let err = configure(&r, &[("form", e("composite"))], rf).unwrap_err();
    assert!(err.contains("#16"), "{err}");
    assert!(configure(&r, &[], rf).is_err());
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
            .configure(&[SignalFormat::Digital(input)])
            .map_err(|e| e.to_string())?;
        Ok(out[0].clone())
    };
    assert!(configure("1080i50", &[]).is_ok());
    assert!(configure("1080i50", &[("form", e("composite"))]).is_err());
    let SignalFormat::Analog(out) = configure("576i", &[("raster", e("480i"))]).unwrap() else {
        panic!("analog out");
    };
    assert_eq!(out.line_standard, LineStandard::Sd525);
}
