//! `signal.ypbpr` and `signal.rgb` in a pipeline: pattern source → module → capture, with #13's
//! bandwidth acceptance measured by the response harness.

use mrvs_core::module::{ParamValue, Registry};
use mrvs_core::signal::{AnalogFormat, SignalForm, SignalFormat, SyncType};
use mrvs_core::standards::{ColorSystem, HdRate, HdScan, LineStandard};
use mrvs_measure::harness::{
    ResponseTest, Source, Stage, Stimulus, assert_response, capture, measure_response,
};
use mrvs_measure::measure::minus_3db;
use mrvs_measure::test_registry;
use mrvs_video::analog_out::{Lowpass, Shape};
use mrvs_video::generate::render_field;
use mrvs_video::pattern::{Channel, Pattern};

fn e(id: &str) -> ParamValue {
    ParamValue::Enum(id.into())
}

fn f(v: f64) -> ParamValue {
    ParamValue::Float(v)
}

/// #13's acceptance: the measured bandwidths match the settings, Y and Pb set apart.
#[test]
fn bandwidths_through_signal_ypbpr() {
    let r = test_registry();
    let params = [
        ("y_bandwidth", f(2.0)),
        ("pb_bandwidth", f(1.0)),
        ("pr_bandwidth", f(1.0)),
    ];
    let stage = Stage {
        module: "signal.ypbpr",
        preset: None,
        params: &params,
    };
    for (channel, mhz) in [(Channel::Luma, 2.0), (Channel::Chroma, 1.0)] {
        let lp = Lowpass::new(Shape::Gaussian, mhz);
        let expected: Vec<(f64, f64)> = [0.5, 1.0, 1.5, 2.0, 2.5]
            .iter()
            .map(|&k| (k * mhz, 20.0 * libm::log10(lp.response(k * mhz))))
            .collect();
        let test = ResponseTest {
            stage,
            source: Source::YPBPR_525,
            stimulus: Stimulus::Sweep,
            channel,
            expected: &expected,
            tolerance_db: 0.3,
        };
        assert_response(&r, &test);
        // From half the bandwidth (the sweep's first 0.2 MHz isn't accurate), against 0 dB.
        let points: Vec<(f64, f64)> = (10..=40).map(|k| (k as f64 * mhz / 20.0, 0.0)).collect();
        let measured: Vec<(f64, f64)> = std::iter::once((0.0, 0.0))
            .chain(
                measure_response(
                    &r,
                    &ResponseTest {
                        expected: &points,
                        ..test
                    },
                )
                .iter()
                .map(|p| (p.mhz, p.measured_db)),
            )
            .collect();
        let f3 = minus_3db(&measured).unwrap();
        assert!(
            (f3 / mhz - 1.0).abs() < 0.03,
            "{channel:?}: −3 dB at {f3} MHz, set {mhz}"
        );
    }
}

#[test]
fn converts_rgb_and_ypbpr() {
    let r = test_registry();
    for (source, module, form, pattern, pattern_id) in [
        (
            Source::YPBPR_525,
            "signal.rgb",
            SignalForm::Rgb,
            Pattern::SmpteBars,
            "smpte_bars",
        ),
        (
            Source::analog("625", "rgb", "pal"),
            "signal.ypbpr",
            SignalForm::YPbPr,
            Pattern::EbuBars,
            "ebu_bars",
        ),
    ] {
        let stage = Stage {
            module,
            preset: None,
            params: &[],
        };
        let got = capture(&r, source, &[("pattern", e(pattern_id))], Some(&stage));
        let field = got.fields()[0];
        let standard = field.format().line_standard;
        let want = render_field(&pattern, &AnalogFormat::component(standard, form, 4), 0).unwrap();
        assert_eq!(field.format(), want.format());
        let max = (0..3)
            .flat_map(|ch| field.channel(ch).iter().zip(want.channel(ch)))
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(max < 1e-3, "{module}: {max}");
    }
}

#[test]
fn sync_and_levels_from_params() {
    let r = test_registry();
    let params = [("sync", e("separate_hv"))];
    let stage = Stage {
        module: "signal.rgb",
        preset: None,
        params: &params,
    };
    let got = capture(
        &r,
        Source::YPBPR_525,
        &[("pattern", e("smpte_bars"))],
        Some(&stage),
    );
    let fmt = got.fields()[0].format();
    assert_eq!((fmt.sync, fmt.channel_count()), (SyncType::SeparateHv, 5));

    // RGBHV from the pattern source, then back to YPbPr with Betacam levels.
    let params = [("levels", e("betacam_us")), ("sync", e("embedded"))];
    let stage = Stage {
        module: "signal.ypbpr",
        preset: None,
        params: &params,
    };
    let got = capture(
        &r,
        Source::analog("525", "rgb", "ntsc_m"),
        &[("pattern", e("smpte_bars")), ("sync", e("separate_hv"))],
        Some(&stage),
    );
    let field = got.fields()[0];
    assert_eq!(field.format().sync, SyncType::Embedded);
    assert_eq!(field.format().channel_count(), 3);
    assert!((field.format().levels.black_v - 0.0536).abs() < 1e-4);
    assert!(
        field
            .line(0, 100)
            .iter()
            .any(|v| (*v + 0.2857).abs() < 1e-3)
    );
}

#[test]
fn passes_through_untouched() {
    let r = test_registry();
    let stage = Stage {
        module: "signal.ypbpr",
        preset: None,
        params: &[],
    };
    let got = capture(
        &r,
        Source::YPBPR_625,
        &[("pattern", e("ebu_bars"))],
        Some(&stage),
    );
    let want = render_field(
        &Pattern::EbuBars,
        &AnalogFormat::component(LineStandard::Sd625, SignalForm::YPbPr, 4),
        0,
    )
    .unwrap();
    assert_eq!(got.fields()[0], &want);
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
    let sd525 = AnalogFormat::component(LineStandard::Sd525, SignalForm::YPbPr, 4);
    let hd = AnalogFormat::component(
        LineStandard::Hd1080 {
            rate: HdRate::R25,
            scan: HdScan::Interlaced,
        },
        SignalForm::Rgb,
        2,
    );
    for module in ["signal.ypbpr", "signal.rgb"] {
        for preset in &r.get(module).unwrap().presets {
            configure(&r, module, Some(preset.id), &[], sd525)
                .unwrap_or_else(|err| panic!("{module} {}: {err}", preset.id));
        }
        // HD works, with tri-level sync.
        let SignalFormat::AnalogVideo(out) =
            configure(&r, module, None, &[("sync", e("embedded"))], hd).unwrap()
        else {
            panic!("analog out");
        };
        assert_eq!(out.sync, SyncType::TriLevel);
        // Composite needs a decoder first.
        let err = configure(
            &r,
            module,
            None,
            &[],
            AnalogFormat::composite(ColorSystem::NtscM, 4),
        )
        .unwrap_err();
        assert!(err.contains("convert.a2a"), "{err}");
    }
    // Betacam levels are 525-line only.
    let err = configure(&r, "signal.ypbpr", None, &[("levels", e("mii_us"))], hd).unwrap_err();
    assert!(err.contains("525-line"), "{err}");
}
