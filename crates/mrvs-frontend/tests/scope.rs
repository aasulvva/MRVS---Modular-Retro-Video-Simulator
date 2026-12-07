//! The preview's scopes (#25): waveforms, vectors and the full raster of known signals.

use std::sync::{Arc, Mutex};

use mrvs_core::Rational;
use mrvs_core::graph::{BuildOptions, Graph, RunOptions, TapFn};
use mrvs_core::module::{ParamValue, TimeRange};
use mrvs_core::signal::{
    AnalogField, ChromaSiting, ColorModel, Colorimetry, Frame, FrameFormat, Range, Scan, Signal,
    Subsampling,
};
use mrvs_frontend::registry;
use mrvs_frontend::scope::{
    Arrangement, Bars, RasterSettings, Source, VectorSettings, Vectors, WAVEFORM_HEIGHT,
    WaveformMode, WaveformSettings, bar_targets, raster, vectorscope, waveform,
};
use mrvs_video::colour::Matrix;

/// The first frame's fields of the analog test pattern with these settings.
fn pattern(set: &[(&str, &str)]) -> Vec<AnalogField> {
    let r = registry();
    let mut values: Vec<(&str, ParamValue)> = set
        .iter()
        .map(|(k, v)| (*k, ParamValue::Enum((*v).into())))
        .collect();
    values.push(("duration_s", ParamValue::Float(0.1)));
    let params = r
        .params_for("input.analog_test_pattern", None, &values)
        .unwrap();
    let mut g = Graph::new();
    let node = g.add_node("input.analog_test_pattern", "Pattern", params);
    let units: Arc<Mutex<Vec<AnalogField>>> = Arc::default();
    let into = Arc::clone(&units);
    let tap: TapFn = Arc::new(move |_, u| {
        if let Signal::AnalogVideo(f) = &*u {
            into.lock().unwrap().push(f.clone());
        }
    });
    let options = BuildOptions {
        range: Some(TimeRange {
            start: 0.0,
            end: Some(0.05),
        }),
        ..BuildOptions::default()
    };
    let (pipeline, _) = g.build_tapped(&r, &options, &[(node, 0)], tap).unwrap();
    pipeline.run(&RunOptions::default()).unwrap();
    let mut fields = units.lock().unwrap().clone();
    fields.truncate(2);
    assert_eq!(fields.len(), 2);
    fields
}

fn refs(fields: &[AnalogField]) -> Vec<&AnalogField> {
    fields.iter().collect()
}

/// Of the samples within `radius` bins of (u, v), the share of all of them.
fn share_near(vectors: &Vectors, u: f64, v: f64, radius: f64) -> f64 {
    let t = &vectors.trace;
    let (px, py) = vectors.position(u, v);
    let (cx, cy) = (px * t.width as f64, py * t.height as f64);
    let mut n = 0u64;
    for y in 0..t.height {
        for x in 0..t.width {
            if (x as f64 + 0.5 - cx).hypot(y as f64 + 0.5 - cy) <= radius {
                n += u64::from(t.counts[y * t.width + x]);
            }
        }
    }
    n as f64 / t.total().max(1) as f64
}

/// Every bar's target collects a good share of the samples.
fn bars_on_target(vectors: &Vectors, what: &str) {
    for target in &vectors.targets {
        let share = share_near(vectors, target.u, target.v, 4.0);
        assert!(
            share > 0.01,
            "{what}: {} at ({:.3}, {:.3}) has {:.4}",
            target.label,
            target.u,
            target.v,
            share
        );
    }
}

fn frame(model: ColorModel, subsampling: Subsampling, scan: Scan, w: u32, h: u32) -> Frame {
    Frame::new(FrameFormat {
        width: w,
        height: h,
        color_model: model,
        subsampling,
        siting: ChromaSiting::Left,
        bit_depth: 10,
        range: Range::Limited,
        colorimetry: Colorimetry::Bt601_525,
        scan,
        frame_rate: Rational::NTSC_FRAME,
        par: Rational::ONE,
    })
    .unwrap()
}

/// 75% bars across a 4:4:4 Y'CbCr frame, six stripes.
fn digital_bars() -> Frame {
    let mut f = frame(
        ColorModel::YCbCr,
        Subsampling::S444,
        Scan::Progressive,
        120,
        20,
    );
    let colours = [
        [0.75, 0.75, 0.0],
        [0.0, 0.75, 0.75],
        [0.0, 0.75, 0.0],
        [0.75, 0.0, 0.75],
        [0.75, 0.0, 0.0],
        [0.0, 0.0, 0.75],
    ];
    for p in 0..3 {
        let plane = f.plane_mut(p);
        let w = plane.width() as usize;
        for (i, v) in plane.data_mut().iter_mut().enumerate() {
            let ypbpr = Matrix::BT601.to_ypbpr(colours[(i % w) * 6 / w]);
            *v = ypbpr[p] as f32;
        }
    }
    f
}

#[test]
fn a_flat_frame_is_one_line_on_the_waveform() {
    let mut f = frame(
        ColorModel::YCbCr,
        Subsampling::S420,
        Scan::Interlaced(mrvs_core::signal::FieldOrder::Bff),
        64,
        32,
    );
    f.plane_mut(0).data_mut().fill(0.5);
    let w = waveform(Source::Frame(&f), &WaveformSettings::default()).unwrap();
    assert_eq!(w.trace.total(), 64 * 32);
    let (_, y) = w.trace.peak();
    // 50% between −10% (bottom) and 110% (top).
    assert_eq!(y, WAVEFORM_HEIGHT / 2);
    let row: u64 = w.trace.counts[y * w.trace.width..(y + 1) * w.trace.width]
        .iter()
        .map(|&c| u64::from(c))
        .sum();
    assert_eq!(row, 64 * 32);
    assert!(w.graticule.iter().any(|g| g.label == "100%"));

    // One line only.
    let one = WaveformSettings {
        line: Some(3),
        ..WaveformSettings::default()
    };
    assert_eq!(waveform(Source::Frame(&f), &one).unwrap().trace.total(), 64);
}

#[test]
fn the_rgb_parade_of_bars_is_at_0_and_75_percent() {
    let f = digital_bars();
    let settings = WaveformSettings {
        mode: WaveformMode::Parade,
        ..WaveformSettings::default()
    };
    let w = waveform(Source::Frame(&f), &settings).unwrap();
    assert_eq!(w.columns, ["R'", "G'", "B'"]);
    let bin = |v: f64| ((1.1 - v) / 1.2 * WAVEFORM_HEIGHT as f64) as usize;
    let at: u64 = (0..w.trace.height)
        .filter(|&y| y == bin(0.0) || y == bin(0.75))
        .map(|y| {
            w.trace.counts[y * w.trace.width..(y + 1) * w.trace.width]
                .iter()
                .map(|&c| u64::from(c))
                .sum::<u64>()
        })
        .sum();
    assert_eq!(at, w.trace.total(), "every sample is at 0 or 75%");
    assert_eq!(w.trace.total(), 3 * 120 * 20);
}

#[test]
fn digital_bars_land_on_their_targets() {
    let f = digital_bars();
    let v = vectorscope(Source::Frame(&f), &VectorSettings::default()).unwrap();
    assert_eq!(v.targets.len(), 6);
    bars_on_target(&v, "digital");
    // All of it, nothing else.
    let on: f64 = v
        .targets
        .iter()
        .map(|t| share_near(&v, t.u, t.v, 1.5))
        .sum();
    assert!(on > 0.99, "{on}");
    // 100% targets are further out than 75%'s.
    let full = bar_targets(Matrix::BT601, Bars::Percent100, false);
    assert!(full[4].u.hypot(full[4].v) > v.targets[4].u.hypot(v.targets[4].v));
}

#[test]
fn composite_bars_land_on_their_targets() {
    let ntsc = pattern(&[("standard", "525"), ("system", "ntsc_m")]);
    let v = vectorscope(Source::Fields(&refs(&ntsc)), &VectorSettings::default()).unwrap();
    assert_eq!(v.burst.len(), 1);
    assert!((v.burst[0].v.atan2(v.burst[0].u).to_degrees().abs() - 180.0).abs() < 1e-6);
    bars_on_target(&v, "NTSC");

    // S-Video's C is read the same way.
    let svideo = pattern(&[
        ("standard", "525"),
        ("system", "ntsc_m"),
        ("form", "svideo"),
    ]);
    let v = vectorscope(Source::Fields(&refs(&svideo)), &VectorSettings::default()).unwrap();
    bars_on_target(&v, "S-Video");
}

#[test]
fn pal_shows_both_phases_or_one() {
    let pal = pattern(&[
        ("standard", "625"),
        ("system", "pal"),
        ("pattern", "ebu_bars"),
    ]);
    let fields = refs(&pal);
    let both = VectorSettings {
        pal_both: true,
        ..VectorSettings::default()
    };
    let v = vectorscope(Source::Fields(&fields), &both).unwrap();
    assert_eq!(v.targets.len(), 12);
    assert_eq!(v.burst.len(), 2);
    bars_on_target(&v, "PAL ±V");

    let plus = vectorscope(Source::Fields(&fields), &VectorSettings::default()).unwrap();
    assert_eq!(plus.targets.len(), 6);
    bars_on_target(&plus, "PAL +V");
    // Red's mirror image is empty with the V-switch undone, and full as received.
    let red = &plus.targets[4];
    assert!(share_near(&plus, red.u, -red.v, 3.0) < 0.001);
    assert!(share_near(&v, red.u, -red.v, 3.0) > 0.01);
}

#[test]
fn component_bars_land_on_their_targets() {
    let ypbpr = pattern(&[
        ("standard", "625"),
        ("system", "pal"),
        ("form", "ypbpr"),
        ("pattern", "ebu_bars"),
    ]);
    let v = vectorscope(Source::Fields(&refs(&ypbpr)), &VectorSettings::default()).unwrap();
    assert!(v.burst.is_empty());
    bars_on_target(&v, "YPbPr");
}

#[test]
fn secam_has_no_vectors() {
    let secam = pattern(&[("standard", "625"), ("system", "secam")]);
    let e = vectorscope(Source::Fields(&refs(&secam)), &VectorSettings::default()).unwrap_err();
    assert!(e.contains("SECAM"), "{e}");
}

#[test]
fn the_analog_waveform_covers_the_whole_line() {
    let ntsc = pattern(&[("standard", "525"), ("system", "ntsc_m")]);
    let fields = refs(&ntsc);
    let w = waveform(Source::Fields(&fields), &WaveformSettings::default()).unwrap();
    assert_eq!(w.columns, ["CVBS"]);
    let spl = fields[0].samples_per_line() as u64;
    let lines = u64::from(fields[0].line_count() + fields[1].line_count());
    assert_eq!(w.trace.total(), spl * lines);
    // The sync tip (−40 IRE) is the most common level after blanking: it shows.
    let tip = w.graticule.iter().find(|g| g.label == "-40 IRE").unwrap();
    let y = (tip.y * WAVEFORM_HEIGHT as f32) as usize;
    let row: u32 = w.trace.counts[y.saturating_sub(1) * w.trace.width..(y + 2) * w.trace.width]
        .iter()
        .sum();
    assert!(u64::from(row) > spl * lines / 50, "{row}");
    // A frame line: just that line.
    let one = WaveformSettings {
        line: Some(100),
        ..WaveformSettings::default()
    };
    assert_eq!(
        waveform(Source::Fields(&fields), &one)
            .unwrap()
            .trace
            .total(),
        spl
    );
    // 625 lines are in mV.
    let pal = pattern(&[("standard", "625"), ("system", "pal")]);
    let w = waveform(Source::Fields(&refs(&pal)), &WaveformSettings::default()).unwrap();
    assert!(w.graticule.iter().any(|g| g.label == "-300 mV" && g.major));
    assert!(w.graticule.iter().any(|g| g.label == "700 mV"));
}

#[test]
fn the_full_raster_shows_every_line_and_the_dropouts() {
    let mut ntsc = pattern(&[("standard", "525"), ("system", "ntsc_m")]);
    // Field line 99 is frame line 100.
    ntsc[0].add_dropout(99, 1000..1400).unwrap();
    let fields = refs(&ntsc);
    let spl = fields[0].samples_per_line() as usize;
    let settings = RasterSettings {
        dropouts: true,
        ..RasterSettings::default()
    };
    let image = raster(&fields, &settings).unwrap();
    assert_eq!(image.height, 525);
    assert_eq!(
        image.width * image.step,
        spl.div_ceil(image.step) * image.step
    );
    let px =
        |x: usize, y: usize| &image.rgba[(y * image.width + x) * 4..(y * image.width + x) * 4 + 4];

    // 2 µs into a picture line is sync: black.
    let fs = spl as f64 / 63.555_555;
    let x = (2.0 * fs) as usize / image.step;
    let row = image.row_of(&fields, 100).unwrap();
    assert!(px(x, row)[0] < 10, "{:?}", px(x, row));
    let probe = image.probe(&fields, x, row).unwrap();
    assert_eq!(probe.line, 100);
    assert!((probe.us - 2.0).abs() < 0.1, "{}", probe.us);
    assert!((probe.volts + 40.0 / 140.0).abs() < 0.01, "{}", probe.volts);

    // The dropout is tinted red.
    let x = 1200 / image.step;
    let p = px(x, row);
    assert!(p[0] == 255 && p[1] < p[0] / 2, "{p:?}");
    assert!(image.probe(&fields, x, row).unwrap().dropout);

    // Woven: line 283 (the second field's first picture line) is just above line 21.
    assert_eq!(
        image.row_of(&fields, 283).unwrap() + 1,
        image.row_of(&fields, 21).unwrap()
    );
    // One field, or both stacked.
    let one = raster(
        &fields,
        &RasterSettings {
            arrangement: Arrangement::Field(1),
            ..settings
        },
    )
    .unwrap();
    assert_eq!(one.height, 262);
    let stacked = raster(
        &fields,
        &RasterSettings {
            arrangement: Arrangement::Stacked,
            ..settings
        },
    )
    .unwrap();
    assert_eq!(stacked.row_of(&fields, 264), Some(263));
}
