//! The Analog Video Source: every preset negotiates its line standard and produces whole
//! fields, 240p stays on one field, render ranges count fields, and impossible settings are
//! refused.

mod common;

use std::path::{Path, PathBuf};

use common::{scratch, ycbcr};
use mrvs_core::graph::Graph;
use mrvs_core::module::{ParamValue, Registry, TimeRange};
use mrvs_core::signal::{AnalogField, FrameFormat, Scan, Signal, SignalForm, SignalKind, SyncType};
use mrvs_io::{Container, EncoderSettings, VideoTrack, Writer};
use mrvs_measure::{GraphCapture, capture_graph, register_test_modules};

fn registry() -> Registry {
    let mut r = Registry::new();
    mrvs_io::modules::register(&mut r).unwrap();
    register_test_modules(&mut r).unwrap();
    r
}

/// A lossless clip of `n` mid-grey frames.
fn clip(dir: &Path, n: u64) -> PathBuf {
    let path = dir.join("in.mkv");
    let format = FrameFormat {
        colorimetry: mrvs_core::signal::Colorimetry::Bt601_625,
        ..ycbcr(
            64,
            48,
            mrvs_core::signal::Subsampling::S420,
            8,
            Scan::Progressive,
        )
    };
    let video = VideoTrack::Encode {
        format,
        settings: EncoderSettings::x264_lossless().option("preset", "ultrafast"),
    };
    let mut w = Writer::create(&path, Container::Mkv, video, None).unwrap();
    for _ in 0..n {
        let mut f = mrvs_core::signal::Frame::new(format).unwrap();
        f.plane_mut(0).data_mut().fill(0.5);
        w.write_frame(&f).unwrap();
    }
    w.finish().unwrap();
    path
}

fn graph(r: &Registry, input: &Path, preset: Option<&str>, set: &[(&str, ParamValue)]) -> Graph {
    let mut values = vec![("path", ParamValue::Path(input.to_str().unwrap().into()))];
    values.extend(set.iter().cloned());
    let params = r.params_for("input.analog_video", preset, &values).unwrap();
    let mut g = Graph::new();
    g.add_node("input.analog_video", "Source", params);
    g
}

fn run(r: &Registry, g: Graph, range: Option<TimeRange>) -> (Vec<AnalogField>, Option<u64>) {
    let node = g.nodes().next().unwrap().0;
    let GraphCapture { units, expected } =
        capture_graph(r, g, node, SignalKind::AnalogVideo, range);
    let fields = units
        .iter()
        .map(|u| match &**u {
            Signal::AnalogVideo(f) => f.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    (fields, expected)
}

fn e(id: &str) -> ParamValue {
    ParamValue::Enum(id.into())
}

#[test]
fn every_preset_gives_whole_fields() {
    let dir = scratch("analog-presets");
    let input = clip(&dir, 2);
    let r = registry();
    let presets = &r.get("input.analog_video").unwrap().presets;
    assert_eq!(presets.len(), 15);
    // One source frame each (0.04 s at 25 fps).
    let range = Some(TimeRange {
        start: 0.0,
        end: Some(0.04),
    });
    for preset in presets {
        let (fields, expected) = run(&r, graph(&r, &input, Some(preset.id), &[]), range);
        assert!(!fields.is_empty(), "{}", preset.id);
        assert_eq!(Some(fields.len() as u64), expected, "{}", preset.id);
        let fmt = *fields[0].format();
        let standard = fmt.line_standard;
        assert_eq!(
            fmt.sync == SyncType::TriLevel,
            standard.is_hd(),
            "{}",
            preset.id
        );
        assert_eq!(
            fmt.sample_rate.multiplier,
            if standard.is_hd() { 2 } else { 4 },
            "{}",
            preset.id
        );
        for (k, f) in fields.iter().enumerate() {
            assert_eq!(f.field_index(), k as u64);
            let want = standard.lines_per_field()[f.field_in_frame()];
            assert_eq!(f.line_count(), want, "{} field {k}", preset.id);
        }
        if standard.is_interlaced() {
            assert_eq!(fields.len() % 2, 0, "{}: whole frames", preset.id);
        }
    }
}

#[test]
fn console_240p_stays_on_one_field() {
    let dir = scratch("analog-240p");
    let input = clip(&dir, 3);
    let r = registry();
    let (fields, expected) = run(&r, graph(&r, &input, Some("console_240p"), &[]), None);
    // 3 frames at 25 fps last 0.12 s: 8 frames at 60.05 Hz.
    assert_eq!((fields.len(), expected), (8, Some(8)));
    for f in &fields {
        assert_eq!((f.line_count(), f.field_in_frame()), (262, 0));
        assert_eq!(f.format().form, SignalForm::Rgb);
    }
}

#[test]
fn a_range_counts_fields() {
    let dir = scratch("analog-range");
    let input = clip(&dir, 50);
    let r = registry();
    // 0.5–1.5 s is 25 source frames: 25 frames of 576i, 50 fields.
    let range = Some(TimeRange {
        start: 0.5,
        end: Some(1.5),
    });
    let g = graph(&r, &input, None, &[("raster", e("576i"))]);
    let (fields, expected) = run(&r, g, range);
    assert_eq!((fields.len(), expected), (50, Some(50)));
}

#[test]
fn impossible_settings_are_refused() {
    let dir = scratch("analog-refused");
    let input = clip(&dir, 1);
    let r = registry();
    // Instantiates and configures the module (opening the file), as a build would.
    let build = |set: &[(&str, ParamValue)]| -> Result<(), String> {
        let mut values = vec![("path", ParamValue::Path(input.to_str().unwrap().into()))];
        values.extend(set.iter().cloned());
        let p = r
            .params_for("input.analog_video", None, &values)
            .map_err(|e| e.to_string())?;
        let factory = r.get("input.analog_video").unwrap().factory;
        let mut module = factory(&p).map_err(|e| e.to_string())?;
        module.configure(&[]).map(|_| ()).map_err(|e| e.to_string())
    };
    // Sync on green needs RGB.
    assert!(build(&[("sync", e("sync_on_green"))]).is_err());
    // 20 MHz needs 80 MHz sampling; SD's default is 54.
    let err = build(&[("bandwidth_1", ParamValue::Float(20.0))]).unwrap_err();
    assert!(err.contains("raise the sample rate"), "{err}");
    assert!(
        build(&[
            ("bandwidth_1", ParamValue::Float(20.0)),
            ("sample_rate", e("8"))
        ])
        .is_ok()
    );
    // 2000 pixels at 13.5 MHz don't fit on a line.
    let err = build(&[
        ("mode", e("dac")),
        ("dot_clock", e("custom")),
        ("dac_width", ParamValue::Int(2000)),
        ("dot_clock_mhz", ParamValue::Float(13.5)),
    ])
    .unwrap_err();
    assert!(err.contains("longer than the line"), "{err}");
    // 640 px at 12.27 MHz on 625 lines is slightly wider than the active line: trimmed, allowed.
    assert!(
        build(&[
            ("raster", e("576i")),
            ("mode", e("dac")),
            ("dot_clock", e("640"))
        ])
        .is_ok()
    );
}
