//! The pipeline modules: `input.digital_video` → `output.video_file`, with render ranges,
//! presets, validation without side effects, and audio kept in sync when a range skips the
//! start.

mod common;

use std::path::{Path, PathBuf};

use common::{decode_audio, scratch, ycbcr};
use mrvs_core::graph::{BuildOptions, Graph, GraphError, RunOptions};
use mrvs_core::module::{ParamValue, Registry, TimeRange};
use mrvs_core::signal::{FieldOrder, Frame, FrameFormat, Scan, SignalFormat, Subsampling};
use mrvs_io::{
    AudioSource, Container, EncoderSettings, Input, InputOverrides, VideoCodec, VideoTrack, Writer,
};

fn registry() -> Registry {
    let mut r = Registry::new();
    mrvs_io::modules::register(&mut r).unwrap();
    r
}

fn grey(format: FrameFormat, level: f32) -> Frame {
    let mut f = Frame::new(format).unwrap();
    f.plane_mut(0).data_mut().fill(level);
    f
}

/// The level that marks frame `i` (distinct 8-bit codes, decoded back by [`index_of`]).
fn level(i: u64) -> f32 {
    0.1 + 0.01 * i as f32
}

fn index_of(frame: &Frame) -> u64 {
    let d = frame.plane(0).data();
    let mean = d.iter().sum::<f32>() / d.len() as f32;
    ((mean - 0.1) / 0.01).round() as u64
}

/// A lossless 2 s 25 fps clip whose frames carry their index.
fn indexed_clip(dir: &Path, format: FrameFormat) -> PathBuf {
    let path = dir.join("indexed.mkv");
    let video = VideoTrack::Encode {
        format,
        settings: EncoderSettings::x264_lossless().option("preset", "ultrafast"),
    };
    let mut w = Writer::create(&path, Container::Mkv, video, None).unwrap();
    for i in 0..50 {
        w.write_frame(&grey(format, level(i))).unwrap();
    }
    w.finish().unwrap();
    path
}

fn graph(r: &Registry, input: &Path, output: &Path, preset: &str) -> Graph {
    let path = |p: &Path| ParamValue::Path(p.to_str().unwrap().into());
    let mut g = Graph::new();
    let src = r
        .params_for("input.digital_video", None, &[("path", path(input))])
        .unwrap();
    let src = g.add_node("input.digital_video", "Source", src);
    let out = r
        .params_for("output.video_file", Some(preset), &[("path", path(output))])
        .unwrap();
    let out = g.add_node("output.video_file", "Output", out);
    g.connect(src, 0, out, 0).unwrap();
    g
}

fn render(g: &Graph, r: &Registry, range: Option<TimeRange>) -> u64 {
    let pipeline = g
        .build_with(
            r,
            &BuildOptions {
                range,
                ..BuildOptions::default()
            },
        )
        .unwrap();
    let report = pipeline.run(&RunOptions::default()).unwrap();
    assert_eq!(report.source_units, report.sink_units);
    report.source_units
}

fn read_all(path: &Path) -> (FrameFormat, Vec<Frame>) {
    let mut input = Input::open(path, &InputOverrides::default()).unwrap();
    let format = *input.format();
    let mut frames = Vec::new();
    while let Some(f) = input.next_frame().unwrap() {
        frames.push(f);
    }
    (format, frames)
}

#[test]
fn a_range_renders_only_its_frames() {
    let dir = scratch("modules-range");
    let format = ycbcr(64, 48, Subsampling::S420, 8, Scan::Progressive);
    let clip = indexed_clip(&dir, format);
    let r = registry();
    let out = dir.join("out.mkv");
    let g = graph(&r, &clip, &out, "lossless");

    // 0.5 s is between frames 12 and 13; 1.5 s between 37 and 38.
    let range = TimeRange {
        start: 0.5,
        end: Some(1.5),
    };
    let pipeline = g
        .build_with(
            &r,
            &BuildOptions {
                range: Some(range),
                ..BuildOptions::default()
            },
        )
        .unwrap();
    assert!(!out.exists(), "building must not create the output");
    let progress_total = std::sync::Arc::new(std::sync::Mutex::new(None));
    let seen = progress_total.clone();
    let options = RunOptions {
        progress: Some(std::sync::Arc::new(move |p: mrvs_core::graph::Progress| {
            *seen.lock().unwrap() = p.source_total;
        })),
        ..RunOptions::default()
    };
    assert_eq!(pipeline.run(&options).unwrap().source_units, 25);
    assert_eq!(*progress_total.lock().unwrap(), Some(25));
    let (_, frames) = read_all(&out);
    let indices: Vec<u64> = frames.iter().map(index_of).collect();
    assert_eq!(indices, (13..38).collect::<Vec<_>>());

    // Open-ended ranges, and the whole clip without one.
    assert_eq!(
        render(
            &g,
            &r,
            Some(TimeRange {
                start: 1.0,
                end: None
            })
        ),
        25
    );
    assert_eq!(index_of(&read_all(&out).1[0]), 25);
    assert_eq!(render(&g, &r, None), 50);

    // Ranges outside the clip are errors when building, before anything is written.
    std::fs::remove_file(&out).unwrap();
    for (range, message) in [
        (
            TimeRange {
                start: 3.0,
                end: None,
            },
            "the range starts at 3 s, after the end of",
        ),
        (
            TimeRange {
                start: 0.5,
                end: Some(0.51),
            },
            "the range 0.5–0.51 s contains no frames at 25.000 fps",
        ),
    ] {
        let err = g
            .build_with(
                &r,
                &BuildOptions {
                    range: Some(range),
                    ..BuildOptions::default()
                },
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains(message), "{err}");
    }
    assert!(!out.exists());
}

#[test]
fn every_preset_reads_back_in_the_source_format() {
    let dir = scratch("modules-presets");
    let r = registry();
    let tff = Scan::Interlaced(FieldOrder::Tff);
    let s420 = indexed_clip(&dir, ycbcr(64, 48, Subsampling::S420, 8, tff));
    let s422_dir = dir.join("422");
    std::fs::create_dir_all(&s422_dir).unwrap();
    let s422 = indexed_clip(&s422_dir, ycbcr(64, 48, Subsampling::S422, 8, tff));
    for (preset, clip, file, depth) in [
        ("lossless", &s420, "lossless.mkv", 8),
        ("archive", &s422, "archive.mov", 10),
        ("high_quality", &s420, "hq.mp4", 8),
        ("web", &s420, "web.mp4", 8),
        ("small", &s420, "small.mkv", 10),
    ] {
        let out = dir.join(file);
        let g = graph(&r, clip, &out, preset);
        assert_eq!(render(&g, &r, None), 50, "{preset}");
        let (source, _) = read_all(clip);
        let (format, frames) = read_all(&out);
        assert_eq!(frames.len(), 50, "{preset}");
        assert_eq!(
            format,
            FrameFormat {
                bit_depth: depth,
                ..source
            },
            "{preset}"
        );
        assert_eq!(index_of(&frames[49]), 49, "{preset}");
    }
}

/// Archive (ProRes 422) and Web (High, 4:2:0 8-bit) used to refuse input they can't store;
/// now they convert it, and say so.
#[test]
fn presets_convert_what_they_cant_store() {
    let dir = scratch("modules-convert");
    let r = registry();
    let tff = Scan::Interlaced(FieldOrder::Tff);
    let s420 = indexed_clip(&dir, ycbcr(64, 48, Subsampling::S420, 8, tff));
    let out = dir.join("archive.mov");
    let g = graph(&r, &s420, &out, "archive");
    let pipeline = g.build(&r).unwrap();
    let notices: Vec<String> = pipeline.notices().iter().map(|n| n.to_string()).collect();
    assert_eq!(
        notices,
        ["Output: 4:2:0 converted to 4:2:2 per field: ProRes 422 HQ can't store 4:2:0"]
    );
    assert_eq!(render(&g, &r, None), 50);
    let (format, frames) = read_all(&out);
    assert_eq!(format.subsampling, Subsampling::S422);
    assert_eq!(index_of(&frames[49]), 49);
}

/// A format-1 pipeline's `preset` migrates to the parameters the descriptor preset of the same
/// name sets (and keeps rounding, as format 1 did).
#[test]
fn old_presets_migrate_to_the_descriptor_presets() {
    let r = registry();
    for preset in ["lossless", "archive", "high_quality", "web", "small"] {
        let v1 = format!(
            r#"{{ "mrvs_pipeline": 1, "seed": 0, "nodes": [{{ "id": 0, "type": "output.video_file",
                 "label": "Output", "params": {{ "audio": "source", "container": "auto",
                 "path": "", "preset": "{preset}" }} }}], "edges": [] }}"#
        );
        let loaded = mrvs_core::file::load(&v1, &r, &Default::default()).unwrap();
        let (_, node) = loaded.graph.nodes().next().unwrap();
        let mut expected = r
            .params_for("output.video_file", Some(preset), &[])
            .unwrap();
        expected.set("dither", ParamValue::Bool(false)).unwrap();
        assert_eq!(node.params, expected, "{preset}");
    }
}

#[test]
fn invalid_outputs_fail_before_writing() {
    let dir = scratch("modules-invalid");
    let r = registry();
    let clip = indexed_clip(&dir, ycbcr(64, 48, Subsampling::S420, 8, Scan::Progressive));
    let check = |file: &str, preset: &str, container: Option<&str>, message: &str| {
        let out = dir.join(file);
        let mut g = graph(&r, &clip, &out, preset);
        if let Some(c) = container {
            let (id, _) = g.nodes().nth(1).unwrap();
            let params = &mut g.node_mut(id).unwrap().params;
            params.set("container", ParamValue::Enum(c.into())).unwrap();
        }
        let err = g.build(&r).unwrap_err();
        assert!(matches!(err, GraphError::Configure { .. }), "{err:?}");
        let err = err.to_string();
        assert!(err.contains(message), "{file}: {err}");
        assert!(!out.exists(), "{file} was created");
    };
    check("a.mp4", "archive", None, "ProRes can't be written to .mp4");
    check("b.avi", "lossless", None, "can't tell the container from");
    check("c.mxf", "lossless", None, "H.264 can't be written to .mxf");
    check(
        "d.mkv",
        "lossless",
        Some("mxf"),
        "H.264 can't be written to .mxf",
    );

    // `check_encode` on its own.
    let format = ycbcr(64, 48, Subsampling::S422, 8, Scan::Progressive);
    let prores = EncoderSettings::new(VideoCodec::ProRes);
    assert!(mrvs_io::check_encode(Container::Mov, &format, &prores).is_ok());
    assert!(mrvs_io::check_encode(Container::Mp4, &format, &prores).is_err());
    let s420 = FrameFormat {
        subsampling: Subsampling::S420,
        ..format
    };
    let err = mrvs_io::check_encode(Container::Mov, &s420, &prores).unwrap_err();
    assert!(err.to_string().contains("prores_ks can't store"), "{err}");

    // Without paths, the modules say what is missing.
    let mut g = Graph::new();
    let src = g.add_node(
        "input.digital_video",
        "Source",
        r.params_for("input.digital_video", None, &[]).unwrap(),
    );
    let out = g.add_node(
        "output.video_file",
        "Output",
        r.params_for("output.video_file", None, &[]).unwrap(),
    );
    g.connect(src, 0, out, 0).unwrap();
    g.check(&r).unwrap();
    assert_eq!(
        g.build(&r).unwrap_err().to_string(),
        "node \"Source\": no input file: pass -i or set the `path` parameter"
    );
    let negotiated = graph(&r, &clip, Path::new(""), "lossless");
    assert_eq!(
        negotiated.build(&r).unwrap_err().to_string(),
        "node \"Output\": no output file: pass -o or set the `path` parameter"
    );
}

/// A 6 s source with a flash and a beep every 2 s (at 0, 2 and 4 s).
fn flash_clip(dir: &Path) -> PathBuf {
    const RATE: u32 = 16_000;
    let mut audio = vec![0i16; (RATE * 6) as usize];
    for k in 0..3 {
        let start = (k * 2 * RATE) as usize;
        for i in 0..(RATE / 200) as usize {
            let phase = 2.0 * std::f64::consts::PI * 1000.0 * i as f64 / f64::from(RATE);
            audio[start + i] = (phase.sin() * 16_000.0) as i16;
        }
    }
    let wav = dir.join("beeps.wav");
    common::write_wav(&wav, RATE, &audio);
    let format = ycbcr(64, 48, Subsampling::S420, 8, Scan::Progressive);
    let path = dir.join("flashes.mkv");
    let video = VideoTrack::Encode {
        format,
        settings: EncoderSettings::new(VideoCodec::X264).option("preset", "ultrafast"),
    };
    let mut w =
        Writer::create(&path, Container::Mkv, video, Some(AudioSource::copy(&wav))).unwrap();
    for i in 0..150u64 {
        let light = i % 50 < 2;
        w.write_frame(&grey(format, if light { 0.9 } else { 0.1 }))
            .unwrap();
    }
    w.finish().unwrap();
    path
}

/// Flash and beep onsets, in seconds from the file's first video frame.
fn onsets(path: &Path) -> (Vec<f64>, Vec<f64>) {
    let mut input = Input::open(path, &InputOverrides::default()).unwrap();
    let start = input.start_time().unwrap_or(0.0);
    let fps = input.format().frame_rate.to_f64();
    let (mut video, mut j, mut was_light) = (Vec::new(), 0u64, false);
    while let Some(frame) = input.next_frame().unwrap() {
        let d = frame.plane(0).data();
        let light = d.iter().sum::<f32>() / d.len() as f32 > 0.5;
        if light && !was_light {
            video.push(j as f64 / fps);
        }
        was_light = light;
        j += 1;
    }
    let a = decode_audio(path);
    let (mut audio, mut last) = (Vec::new(), f64::NEG_INFINITY);
    for (i, s) in a.samples.iter().enumerate() {
        let t = a.start - start + i as f64 / f64::from(a.rate);
        if s.abs() > 0.1 && t - last > 0.5 {
            audio.push(t);
            last = t;
        }
    }
    (video, audio)
}

#[test]
fn audio_follows_the_range() {
    let dir = scratch("modules-audio");
    let clip = flash_clip(&dir);
    let r = registry();
    for (file, start) in [("copy.mkv", 1.0), ("aac.mp4", 1.3)] {
        let out = dir.join(file);
        let g = graph(&r, &clip, &out, "high_quality");
        let range = TimeRange { start, end: None };
        render(&g, &r, Some(range));
        let (video, audio) = onsets(&out);
        // The flashes at 2 and 4 s of the source.
        assert_eq!(video.len(), 2, "{file}: {video:?}");
        assert_eq!(audio.len(), 2, "{file}: {audio:?}");
        let first = (start * 25.0).ceil() / 25.0;
        for ((v, a), source) in video.iter().zip(&audio).zip([2.0, 4.0]) {
            assert!((v - (source - first)).abs() < 1e-6, "{file}: flash at {v}");
            assert!((v - a).abs() < 0.04, "{file}: flash {v} s, beep {a} s");
        }
    }
}

#[test]
fn source_negotiates_the_files_format() {
    let dir = scratch("modules-format");
    let format = ycbcr(
        64,
        48,
        Subsampling::S422,
        8,
        Scan::Interlaced(FieldOrder::Bff),
    );
    let clip = indexed_clip(&dir, format);
    let r = registry();
    let g = graph(&r, &clip, &dir.join("out.mkv"), "lossless");
    let formats = g.build(&r).unwrap().edge_formats();
    assert_eq!(formats[0].format, SignalFormat::DigitalVideo(format));
}
