//! `utility.crop_pad` and `utility.resize` (#18) in a pipeline: the modules against their
//! engines, their presets, field order and field-aware scaling.

use mrvs_core::Rational;
use mrvs_core::module::ParamValue;
use mrvs_core::signal::{FieldOrder, Frame, Parity, Scan};
use mrvs_measure::harness::{Source, Stage, capture};
use mrvs_measure::test_registry;
use mrvs_video::digital::crop::CropPad;
use mrvs_video::digital::{Converter, Fit, ParConvention, Scaling, Spec};
use mrvs_video::generate::{DigitalRaster, render_frame};
use mrvs_video::modules::resize::{ResizeSpec, Resizer};
use mrvs_video::pattern::Pattern;

const CROP: &str = "utility.crop_pad";
const RESIZE: &str = "utility.resize";

fn e(id: &str) -> ParamValue {
    ParamValue::Enum(id.into())
}

fn i(n: i64) -> ParamValue {
    ParamValue::Int(n)
}

/// Two frames of SMPTE bars.
fn bars() -> Vec<(&'static str, ParamValue)> {
    vec![
        ("pattern", e("smpte_bars")),
        ("duration_s", ParamValue::Float(0.08)),
    ]
}

fn run(
    source: Source,
    module: &str,
    preset: Option<&str>,
    params: &[(&str, ParamValue)],
) -> Vec<Frame> {
    let r = test_registry();
    let stage = Stage {
        module,
        preset,
        params,
    };
    capture(&r, source, &bars(), Some(&stage))
        .frames()
        .into_iter()
        .cloned()
        .collect()
}

fn source(raster: &'static str) -> Vec<Frame> {
    capture(&test_registry(), Source::digital(raster), &bars(), None)
        .frames()
        .into_iter()
        .cloned()
        .collect()
}

/// The module copies exactly what the engine does, and padding is black.
#[test]
fn crop_pad_is_exact() {
    let params = [
        ("crop_left", i(10)),
        ("crop_right", i(20)),
        ("crop_top", i(2)),
        ("crop_bottom", i(4)),
        ("pad_left", i(6)),
        ("pad_bottom", i(8)),
    ];
    let got = run(Source::digital("576i"), CROP, None, &params);
    let src = source("576i");
    assert_eq!(got.len(), src.len());
    let c = CropPad {
        crop: [10, 20, 2, 4],
        pad: [6, 0, 0, 8],
    };
    let format = c.output(src[0].format()).unwrap();
    assert_eq!((format.width, format.height), (696, 578));
    assert_eq!(format.par, src[0].format().par);
    assert_eq!(got[0], c.apply(&src[0], format).unwrap());
    for p in 0..3 {
        let plane = got[0].plane(p);
        // Input column 10 of row 2 lands at column 6 of row 0.
        assert_eq!(plane.row(0)[6..], src[0].plane(p).row(2)[10..700]);
        assert!(plane.row(0)[..6].iter().all(|&v| v == 0.0));
        assert!(plane.row(577).iter().all(|&v| v == 0.0));
    }
}

/// The ITU preset keeps the 704-sample picture; the pixel aspect ratio stays, so the picture
/// is still 4:3.
#[test]
fn itu_704_preset() {
    let got = run(Source::digital("576i"), CROP, Some("itu_704"), &[]);
    let src = source("576i");
    let f = got[0].format();
    assert_eq!(
        (f.width, f.height, f.par),
        (704, 576, Rational::new(12, 11))
    );
    for y in [0, 300, 575] {
        assert_eq!(got[0].plane(0).row(y), &src[0].plane(0).row(y)[8..712]);
    }
}

/// Centre-cut keeps the middle 4:3 of an HD frame; pillarbox puts it back in 16:9 with black
/// sides.
#[test]
fn centre_cut_and_pillarbox() {
    let got = run(Source::digital("1080i50"), CROP, Some("centre_cut"), &[]);
    let src = source("1080i50");
    assert_eq!(got[0].format().width, 1440);
    assert_eq!(
        got[0].plane(0).row(500),
        &src[0].plane(0).row(500)[240..1680]
    );

    let params = [("crop_left", i(240)), ("crop_right", i(240))];
    let r = test_registry();
    let narrow = capture(
        &r,
        Source::digital("1080i50"),
        &bars(),
        Some(&Stage {
            module: CROP,
            preset: None,
            params: &params,
        }),
    );
    let c = mrvs_video::modules::crop::CropPadSpec {
        shape: mrvs_video::modules::crop::Shape::Pillarbox,
        ..Default::default()
    }
    .resolve(narrow.frames()[0].format());
    assert_eq!(c.pad, [240, 240, 0, 0]);
}

/// Moving the picture by one row swaps the fields, so the field order flips.
#[test]
fn an_odd_crop_flips_the_field_order() {
    let params = [("crop_top", i(1)), ("crop_bottom", i(1))];
    let got = run(Source::digital("576i"), CROP, None, &params);
    assert_eq!(got[0].format().scan, Scan::Interlaced(FieldOrder::Bff));
    let src = source("576i");
    // The first field in time (top, rows 0, 2, …) is now the bottom field (rows 1, 3, …) of
    // the output, less its first row.
    assert_eq!(got[0].plane(0).row(1), src[0].plane(0).row(2));
}

/// Nothing set passes frames through untouched.
#[test]
fn defaults_pass_through() {
    for module in [CROP, RESIZE] {
        let got = run(Source::digital("720p50"), module, None, &[]);
        assert_eq!(got, source("720p50"), "{module}");
    }
}

/// The resize module is the converter, scaling the whole frame onto the whole frame.
#[test]
fn resize_is_the_converter() {
    let params = [
        ("width", i(1920)),
        ("height", i(1080)),
        ("scaling", e("lanczos")),
    ];
    let got = run(Source::digital("576i"), RESIZE, None, &params);
    let src = source("576i");
    let input = *src[0].format();
    let spec = Spec {
        width: 1920,
        height: 1080,
        // The picture keeps its shape.
        par: input.par.mul(Rational::new(720 * 1080, 1920 * 576)),
        fit: Fit::Stretch,
        convention: ParConvention::Mpeg,
        scaling: Scaling::Lanczos,
        ..Spec::keep(&input)
    };
    let mut c = Converter::new(input, &spec).unwrap();
    c.push(src[0].clone()).unwrap();
    let want = c.pop().unwrap().unwrap();
    assert_eq!(got[0], want);
    let f = got[0].format();
    assert_eq!((f.width, f.height, f.scan), (1920, 1080, input.scan));
    // 4:3 stays 4:3: 1920 · PAR / 1080.
    let aspect = 1920.0 * f.par.to_f64() / 1080.0;
    assert!(
        (aspect - 720.0 * 12.0 / 11.0 / 576.0).abs() < 1e-9,
        "{aspect}"
    );
}

/// Field-aware scaling keeps the fields apart: changing one field of the input changes only
/// that field of the output. Scaling the woven frame mixes them.
#[test]
fn field_aware_scaling_keeps_the_fields_apart() {
    let raster = DigitalRaster::find("576i").unwrap();
    let pattern = Pattern::MovingEdges { speed_us: 20.0 };
    let frame = render_frame(&pattern, &raster, false, 8, 3).unwrap();
    let mut changed = frame.clone();
    // Change the bottom field.
    for y in (1..576).step_by(2) {
        changed.plane_mut(0).row_mut(y).fill(1.0);
    }
    let field_rows = |f: &Frame, parity: Parity| -> Vec<Vec<f32>> {
        let first = if parity == Parity::Top { 0 } else { 1 };
        (first..f.format().height as usize)
            .step_by(2)
            .map(|y| f.plane(0).row(y).to_vec())
            .collect()
    };
    for field_aware in [true, false] {
        let spec = ResizeSpec {
            width: 720,
            height: 480,
            field_aware,
            ..ResizeSpec::default()
        };
        let resize = |f: &Frame| {
            Resizer::new(*f.format(), &spec)
                .unwrap()
                .run(f.clone())
                .unwrap()
        };
        let (a, b) = (resize(&frame), resize(&changed));
        assert_eq!(a.format().scan, frame.format().scan);
        let top_same = field_rows(&a, Parity::Top) == field_rows(&b, Parity::Top);
        assert_eq!(top_same, field_aware, "field_aware {field_aware}");
        assert_ne!(
            field_rows(&a, Parity::Bottom),
            field_rows(&b, Parity::Bottom)
        );
    }
}

/// A size the format can't hold is refused.
#[test]
fn odd_interlaced_heights_are_refused() {
    let format = *source("576i")[0].format();
    let spec = ResizeSpec {
        height: 479,
        ..ResizeSpec::default()
    };
    let err = Resizer::new(format, &spec).unwrap_err().to_string();
    assert!(err.contains("height 479"), "{err}");
}
