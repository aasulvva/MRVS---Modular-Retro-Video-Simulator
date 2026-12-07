//! `signal.composite` and `signal.svideo` in a pipeline: pattern source → module → capture.

use mrvs_core::module::{ParamValue, Registry};
use mrvs_core::signal::{AnalogFormat, SignalForm, SignalFormat};
use mrvs_core::standards::{ColorSystem, HdRate, LineStandard, SampleRate};
use mrvs_measure::harness::{Source, Stage, capture};
use mrvs_measure::measure::bar_vectors;
use mrvs_measure::test_registry;
use mrvs_video::generate::render_field;
use mrvs_video::pattern::Pattern;

fn e(id: &str) -> ParamValue {
    ParamValue::Enum(id.into())
}

#[test]
fn encodes_component_patterns() {
    let r = test_registry();
    for (source, module, form, system, bars, pattern) in [
        (
            Source::YPBPR_525,
            "signal.composite",
            SignalForm::Composite,
            ColorSystem::NtscM,
            7,
            Pattern::SmpteBars,
        ),
        (
            Source::YPBPR_625,
            "signal.svideo",
            SignalForm::SVideo,
            ColorSystem::Pal,
            8,
            Pattern::EbuBars,
        ),
    ] {
        let pattern_id = if bars == 7 { "smpte_bars" } else { "ebu_bars" };
        let stage = Stage {
            module,
            preset: None,
            params: &[],
        };
        let got = capture(&r, source, &[("pattern", e(pattern_id))], Some(&stage));
        let fields = got.fields();
        assert_eq!(fields.len(), 1);
        let f = fields[0];
        assert_eq!(
            (f.format().form, f.format().color_system),
            (form, Some(system))
        );
        // Against the ideal encoder, on the luma/composite channel's luma and on chroma.
        let ideal = AnalogFormat {
            form,
            ..AnalogFormat::composite(system, 4)
        };
        let reference = render_field(&pattern, &ideal, 0).unwrap();
        let n = 100;
        if form == SignalForm::Composite {
            let (a, b) = (
                bar_vectors(&got.geometry, f, n, bars),
                bar_vectors(&got.geometry, &reference, n, bars),
            );
            for (k, (a, b)) in a.iter().zip(&b).enumerate() {
                assert!((a.amplitude() - b.amplitude()).abs() < 0.01, "bar {k}");
                assert!((a.luma - b.luma).abs() < 0.01, "bar {k}");
            }
        } else {
            // S-Video: luma on Y, chroma on C.
            assert!(f.line(1, n).iter().any(|v| v.abs() > 0.1));
            assert!(f.line(0, n).iter().any(|v| *v < -0.25), "Y carries sync");
        }
    }
}

/// Instantiates `module` with `preset` and `params` and configures it for `input`.
fn configure(
    r: &Registry,
    module: &str,
    preset: Option<&str>,
    params: &[(&str, ParamValue)],
    input: AnalogFormat,
) -> Result<SignalFormat, String> {
    let p = r
        .params_for(module, preset, params)
        .map_err(|e| e.to_string())?;
    let mut m = r.instantiate(module, &p).map_err(|e| e.to_string())?;
    let out = m
        .configure(&[SignalFormat::AnalogVideo(input)])
        .map_err(|e| e.to_string())?;
    Ok(out[0].clone())
}

#[test]
fn presets_and_refusals() {
    let r = test_registry();
    let ypbpr = |standard| AnalogFormat::component(standard, SignalForm::YPbPr, 4);
    let (sd525, sd625) = (ypbpr(LineStandard::Sd525), ypbpr(LineStandard::Sd625));
    for module in ["signal.composite", "signal.svideo"] {
        for preset in &r.get(module).unwrap().presets {
            let input = if preset.id == "broadcast_pal" {
                sd625
            } else {
                sd525
            };
            configure(&r, module, Some(preset.id), &[], input)
                .unwrap_or_else(|err| panic!("{module} {}: {err}", preset.id));
        }
        // I/Q is NTSC only.
        assert!(configure(&r, module, Some("broadcast_ntsc"), &[], sd625).is_err());
        // Hybrids on their raster.
        let out = configure(&r, module, None, &[("system", e("pal_60"))], sd525).unwrap();
        let SignalFormat::AnalogVideo(out) = out else {
            panic!()
        };
        assert_eq!(out.color_system, Some(ColorSystem::Pal60));
        assert!(configure(&r, module, None, &[("system", e("ntsc_50"))], sd525).is_err());
        // HD and a 13.5 MHz sample rate are refused.
        let hd = LineStandard::Hd1080 {
            rate: HdRate::R25,
            scan: mrvs_core::standards::HdScan::Interlaced,
        };
        let hd_fmt = AnalogFormat {
            sample_rate: SampleRate::for_standard(hd, 2),
            ..AnalogFormat::component(hd, SignalForm::YPbPr, 2)
        };
        assert!(configure(&r, module, None, &[], hd_fmt).is_err());
        let slow = AnalogFormat::component(LineStandard::Sd525, SignalForm::YPbPr, 1);
        assert!(configure(&r, module, None, &[], slow).is_err());
    }
    // Composite in: composite out (errors) is fine, and S-Video out goes through the Y/C
    // separator.
    let cvbs = AnalogFormat::composite(ColorSystem::Pal, 4);
    assert!(configure(&r, "signal.composite", None, &[], cvbs).is_ok());
    let out = configure(&r, "signal.svideo", None, &[], cvbs).unwrap();
    let SignalFormat::AnalogVideo(out) = out else {
        panic!()
    };
    assert_eq!(
        (out.form, out.color_system),
        (SignalForm::SVideo, Some(ColorSystem::Pal))
    );
    // An encoded input keeps its system.
    let err = configure(
        &r,
        "signal.composite",
        None,
        &[("system", e("pal_n"))],
        cvbs,
    )
    .unwrap_err();
    assert!(err.contains("already"), "{err}");
    // SECAM composite takes link errors, and splits into S-Video.
    let secam = AnalogFormat::composite(ColorSystem::Secam, 4);
    assert!(configure(&r, "signal.composite", None, &[], secam).is_ok());
    let out = configure(&r, "signal.svideo", None, &[], secam).unwrap();
    assert_eq!(
        out,
        SignalFormat::AnalogVideo(AnalogFormat {
            form: SignalForm::SVideo,
            ..secam
        })
    );
    // SECAM is 625-line only.
    let sd525 = AnalogFormat::component(LineStandard::Sd525, SignalForm::YPbPr, 4);
    assert!(
        configure(
            &r,
            "signal.composite",
            None,
            &[("system", e("secam"))],
            sd525
        )
        .is_err()
    );
}

/// The SECAM pattern source is the YPbPr pattern through the SECAM encoder; `signal.composite`
/// and `signal.svideo` make the same from YPbPr or RGB, and its settings reach the encoder.
#[test]
fn secam_from_the_modules() {
    let r = test_registry();
    let reference = render_field(
        &Pattern::EbuBars,
        &AnalogFormat::composite(ColorSystem::Secam, 4),
        0,
    )
    .unwrap();
    let pattern = [("pattern", e("ebu_bars"))];
    let source = capture(
        &r,
        Source::analog("625", "composite", "secam"),
        &pattern,
        None,
    );
    assert_eq!(source.fields()[0], &reference);
    let secam = [("system", e("secam"))];
    for (source, module) in [
        (Source::YPBPR_625, "signal.composite"),
        (Source::analog("625", "rgb", "pal"), "signal.composite"),
        (Source::YPBPR_625, "signal.svideo"),
    ] {
        let stage = Stage {
            module,
            preset: None,
            params: &secam,
        };
        let got = capture(&r, source, &pattern, Some(&stage));
        let field = got.fields()[0];
        assert_eq!(field.format().color_system, Some(ColorSystem::Secam));
        if module == "signal.composite" {
            let worst = field
                .channel(0)
                .iter()
                .zip(reference.channel(0))
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            assert!(worst < 1e-3, "{module}: {worst}");
        }
    }
    // The SECAM settings change the signal.
    let mut wide = secam.to_vec();
    wide.push(("secam_deviation", ParamValue::Float(140.0)));
    let stage = Stage {
        module: "signal.composite",
        preset: None,
        params: &wide,
    };
    let got = capture(&r, Source::YPBPR_625, &pattern, Some(&stage));
    assert_ne!(got.fields()[0], &reference);
    // Link errors on SECAM composite.
    let hue = [("hue", ParamValue::Float(45.0))];
    let stage = Stage {
        module: "signal.composite",
        preset: None,
        params: &hue,
    };
    let got = capture(
        &r,
        Source::analog("625", "composite", "secam"),
        &pattern,
        Some(&stage),
    );
    assert_ne!(got.fields()[0], &reference);
}

#[test]
fn composite_passes_through_untouched() {
    let r = test_registry();
    let stage = Stage {
        module: "signal.composite",
        preset: None,
        params: &[],
    };
    let got = capture(&r, Source::PAL, &[("pattern", e("ebu_bars"))], Some(&stage));
    let reference = render_field(
        &Pattern::EbuBars,
        &AnalogFormat::composite(ColorSystem::Pal, 4),
        0,
    )
    .unwrap();
    assert_eq!(got.fields()[0], &reference);
}

/// Composite into `signal.svideo`: split by the adaptive comb (which holds fields back and
/// sends them at the end), so Y + C is the composite input, field for field.
#[test]
fn svideo_splits_composite() {
    let r = test_registry();
    let stage = Stage {
        module: "signal.svideo",
        preset: None,
        params: &[("separation", e("adaptive_3d"))],
    };
    let pattern = [
        ("pattern", e("smpte_bars")),
        ("duration_s", ParamValue::Float(0.08)),
    ];
    let got = capture(&r, Source::NTSC, &pattern, Some(&stage));
    let direct = capture(&r, Source::NTSC, &pattern, None);
    let (fields, inputs) = (got.fields(), direct.fields());
    assert!(fields.len() >= 4, "{}", fields.len());
    assert_eq!(fields.len(), inputs.len());
    for (f, x) in fields.iter().zip(&inputs) {
        assert_eq!(f.format().form, SignalForm::SVideo);
        assert_eq!(f.field_index(), x.field_index());
        for ((y, c), x) in f.channel(0).iter().zip(f.channel(1)).zip(x.channel(0)) {
            assert!((y + c - x).abs() < 1e-6);
        }
    }
}

/// Transform PAL 3D in `signal.svideo`: PAL composite splits (Y + C = x), and its seven fields
/// of delay drain at the end.
#[test]
fn svideo_splits_pal_with_transform_pal() {
    let r = test_registry();
    let stage = Stage {
        module: "signal.svideo",
        preset: None,
        params: &[("separation", e("transform_pal_3d"))],
    };
    let pattern = [
        ("pattern", e("ebu_bars")),
        ("duration_s", ParamValue::Float(0.2)),
    ];
    let got = capture(&r, Source::PAL, &pattern, Some(&stage));
    let direct = capture(&r, Source::PAL, &pattern, None);
    let (fields, inputs) = (got.fields(), direct.fields());
    assert!(fields.len() >= 8, "{}", fields.len());
    assert_eq!(fields.len(), inputs.len());
    for (f, x) in fields.iter().zip(&inputs) {
        assert_eq!(f.format().form, SignalForm::SVideo);
        assert_eq!(f.field_index(), x.field_index());
        for ((y, c), x) in f.channel(0).iter().zip(f.channel(1)).zip(x.channel(0)) {
            assert!((y + c - x).abs() < 1e-6);
        }
    }
}
