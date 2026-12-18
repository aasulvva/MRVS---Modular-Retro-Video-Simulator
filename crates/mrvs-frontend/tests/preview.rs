//! The preview (#25): tapped runs, ranged runs that match a whole run, fast quality, and the
//! preview's cache following the graph.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mrvs_core::Rational;
use mrvs_core::graph::{BuildOptions, Graph, NodeId, Quality, RunOptions, TapFn};
use mrvs_core::module::{ParamValue, Registry, TimeRange};
use mrvs_core::signal::{
    AnalogField, ChromaSiting, ColorModel, Colorimetry, Frame, FrameFormat, Range, Scan, Signal,
    SignalFormat, Subsampling,
};
use mrvs_frontend::preview::{Preview, Target};
use mrvs_frontend::registry;
use mrvs_io::{Container, EncoderSettings, VideoTrack, Writer};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mrvs-frontend-preview-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    let _ = std::fs::remove_file(&path);
    path
}

/// A lossless 29.97 fps clip of `n` frames that change from frame to frame.
fn clip(name: &str, n: u64) -> PathBuf {
    let path = scratch(name);
    let format = FrameFormat {
        width: 64,
        height: 48,
        color_model: ColorModel::YCbCr,
        subsampling: Subsampling::S420,
        siting: ChromaSiting::Left,
        bit_depth: 8,
        range: Range::Limited,
        colorimetry: Colorimetry::Bt601_525,
        scan: Scan::Progressive,
        frame_rate: Rational::NTSC_FRAME,
        par: Rational::ONE,
    };
    let video = VideoTrack::Encode {
        format,
        settings: EncoderSettings::x264_lossless().option("preset", "ultrafast"),
    };
    let mut w = Writer::create(&path, Container::Mkv, video, None).unwrap();
    for i in 0..n {
        let mut f = Frame::new(format).unwrap();
        for (k, v) in f.plane_mut(0).data_mut().iter_mut().enumerate() {
            *v = 0.1 + 0.8 * (((k as u64 + 7 * i) % 64) as f32 / 64.0);
        }
        f.plane_mut(1).data_mut().fill(0.1);
        w.write_frame(&f).unwrap();
    }
    w.finish().unwrap();
    path
}

fn add(g: &mut Graph, r: &Registry, type_id: &str, set: &[(&str, ParamValue)]) -> NodeId {
    let params = r.params_for(type_id, None, set).unwrap();
    g.add_node(type_id, type_id, params)
}

/// Every unit of `taps` in a run of `graph` over `range`, per tap.
fn tapped(
    graph: &Graph,
    r: &Registry,
    taps: &[(NodeId, usize)],
    options: &BuildOptions,
) -> (Vec<SignalFormat>, Vec<Vec<Arc<Signal>>>) {
    let units: Arc<Mutex<Vec<Vec<Arc<Signal>>>>> =
        Arc::new(Mutex::new(vec![Vec::new(); taps.len()]));
    let into = Arc::clone(&units);
    let tap: TapFn = Arc::new(move |t, unit| into.lock().unwrap()[t].push(unit));
    let (pipeline, formats) = graph.build_tapped(r, options, taps, tap).unwrap();
    pipeline.run(&RunOptions::default()).unwrap();
    let units = units.lock().unwrap().clone();
    (formats, units)
}

fn field(unit: &Signal) -> &AnalogField {
    match unit {
        Signal::AnalogVideo(f) => f,
        other => panic!("{other:?}"),
    }
}

fn rms_difference(a: &AnalogField, b: &AnalogField) -> f64 {
    let (a, b) = (a.channel(0), b.channel(0));
    let sum: f64 = a.iter().zip(b).map(|(x, y)| f64::from(x - y).powi(2)).sum();
    (sum / a.len() as f64).sqrt()
}

/// A run of part of a file numbers its fields from the start of the file, so a VHS deck's
/// noise and head switching over that part are the whole run's: the preview of frame k looks
/// the same wherever the preview started.
#[test]
fn a_ranged_run_is_that_part_of_the_whole_run() {
    let r = registry();
    let input = clip("ranged.mkv", 40);
    let mut g = Graph::new();
    let path = ParamValue::Path(input.display().to_string());
    let source = add(&mut g, &r, "input.analog_video", &[("path", path)]);
    let composite = add(&mut g, &r, "signal.composite", &[]);
    let vhs = add(&mut g, &r, "format.vhs", &[]);
    g.connect(source, 0, composite, 0).unwrap();
    g.connect(composite, 0, vhs, 0).unwrap();
    let taps = [(source, 0), (vhs, 0)];
    let (_, whole) = tapped(&g, &r, &taps, &BuildOptions::default());
    // From 1 s: frame 30 (1.001 s), field 60.
    let options = BuildOptions {
        range: Some(TimeRange {
            start: 1.0,
            end: None,
        }),
        ..BuildOptions::default()
    };
    let (_, part) = tapped(&g, &r, &taps, &options);
    assert_eq!(whole[0].len(), 80);
    assert_eq!(part[0].len(), 80 - 60);
    for (i, unit) in part[0].iter().enumerate() {
        let (a, b) = (field(unit), field(&whole[0][60 + i]));
        assert_eq!(a.field_index(), 60 + i as u64);
        assert_eq!(a.channel(0), b.channel(0), "source field {}", 60 + i);
    }
    // The deck: the same fields; the noise matches once its few field-to-field chains have
    // caught up (the neighbouring track's crosstalk, the comb, the NR).
    assert_eq!(part[1].len(), 80 - 60);
    let same = rms_difference(field(&part[1][8]), field(&whole[1][68]));
    let other = rms_difference(field(&part[1][8]), field(&whole[1][70]));
    assert_eq!(field(&part[1][8]).field_index(), 68);
    assert!(
        same < other / 10.0,
        "field 68 of the part differs from the whole's by {same:.5} V rms (a frame apart: {other:.5})"
    );
}

/// Fast quality halves the analog rate: the pattern's, the VHS RF's and so what the deck hands
/// on.
#[test]
fn fast_quality_halves_the_analog_rate() {
    let r = registry();
    let mut g = Graph::new();
    let pattern = add(
        &mut g,
        &r,
        "input.analog_test_pattern",
        &[("duration_s", ParamValue::Float(0.1))],
    );
    let vhs = add(&mut g, &r, "format.vhs", &[]);
    g.connect(pattern, 0, vhs, 0).unwrap();
    for (quality, spl) in [(Quality::Full, 3432), (Quality::Fast, 1716)] {
        let options = BuildOptions {
            quality,
            ..BuildOptions::default()
        };
        let (formats, units) = tapped(&g, &r, &[(vhs, 0)], &options);
        let SignalFormat::AnalogVideo(f) = &formats[0] else {
            panic!("analog")
        };
        assert_eq!(f.samples_per_line().unwrap(), spl, "{quality:?}");
        assert_eq!(units[0].len(), 6);
        assert_eq!(field(&units[0][0]).samples_per_line(), spl);
    }
}

/// The VHS pipeline the preview tests use: pattern → composite → VHS → ADC → file.
struct Pipeline {
    graph: Graph,
    vhs: NodeId,
    adc: NodeId,
    output: NodeId,
    file: PathBuf,
}

fn vhs_pipeline(name: &str) -> Pipeline {
    let r = registry();
    let file = scratch(name);
    let mut g = Graph::new();
    let pattern = add(
        &mut g,
        &r,
        "input.analog_test_pattern",
        &[("duration_s", ParamValue::Float(1.0))],
    );
    let vhs = add(&mut g, &r, "format.vhs", &[]);
    let adc = add(&mut g, &r, "convert.adc", &[]);
    let output = g.add_node(
        "output.video_file",
        "Output",
        r.params_for(
            "output.video_file",
            Some("lossless"),
            &[("path", ParamValue::Path(file.display().to_string()))],
        )
        .unwrap(),
    );
    g.connect(pattern, 0, vhs, 0).unwrap();
    g.connect(vhs, 0, adc, 0).unwrap();
    g.connect(adc, 0, output, 0).unwrap();
    Pipeline {
        graph: g,
        vhs,
        adc,
        output,
        file,
    }
}

/// Updates the preview until frame `n` is in, or panics after a while.
fn wait_for(preview: &mut Preview, graph: &Graph, target: Target, n: u64) -> Duration {
    let started = Instant::now();
    loop {
        preview.update(graph, Some(target), &[], Quality::Full, n);
        if let Some(error) = preview.error() {
            panic!("the preview failed: {error}");
        }
        if preview.entry(n).is_some() {
            return started.elapsed();
        }
        assert!(started.elapsed() < Duration::from_secs(120), "no frame {n}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_sink_is_previewed_at_its_input() {
    let p = vhs_pipeline("target.mkv");
    let r = registry();
    assert_eq!(
        Target::for_node(&p.graph, &r, p.output),
        Some(Target {
            node: p.adc,
            port: 0
        })
    );
    assert_eq!(
        Target::for_node(&p.graph, &r, p.vhs),
        Some(Target {
            node: p.vhs,
            port: 0
        })
    );
    assert_eq!(Target::for_node(&p.graph, &r, NodeId(99)), None);
}

/// Previewing the deck: its frames through the preview ADC, its raw fields alongside, nothing
/// written; the cache stays through edits that don't change the deck's input and goes with
/// one that does.
#[test]
fn the_preview_follows_the_graph() {
    let mut p = vhs_pipeline("follows.mkv");
    let r = Arc::new(registry());
    let mut preview = Preview::new(Arc::clone(&r), Arc::new(|| {}));
    let target = Target {
        node: p.vhs,
        port: 0,
    };
    wait_for(&mut preview, &p.graph, target, 10);
    let info = preview.info().unwrap().clone();
    assert_eq!(info.fields_per_frame, 2);
    assert_eq!(info.frame_rate, Rational::NTSC_FRAME);
    assert_eq!(info.frames, Some(30));
    let entry = preview.entry(10).unwrap();
    assert_eq!(entry.frame().format().width, 720);
    assert_eq!(entry.picture.width, 720);
    let fields: Vec<u64> = preview
        .fields(10)
        .iter()
        .map(|f| field(f).field_index())
        .collect();
    assert_eq!(fields, [20, 21]);
    let labels: Vec<&str> = preview.costs().iter().map(|c| c.label.as_str()).collect();
    assert!(labels.contains(&"Preview ADC"), "{labels:?}");
    assert!(!labels.contains(&"Preview"), "{labels:?}");
    assert!(preview.updated_in().is_some());
    assert!(!p.file.exists(), "the preview wrote the output");

    // Moving a node, or changing the output, keeps the cache.
    p.graph.node_mut(p.vhs).unwrap().position = Some([500.0, 20.0]);
    p.graph
        .node_mut(p.output)
        .unwrap()
        .params
        .set("path", ParamValue::Path("/elsewhere.mkv".into()))
        .unwrap();
    preview.update(&p.graph, Some(target), &[], Quality::Full, 10);
    assert!(preview.entry(10).is_some());

    // The deck's noise doesn't.
    let before = preview.entry(10).unwrap().picture.clone();
    p.graph
        .node_mut(p.vhs)
        .unwrap()
        .params
        .set("noise", ParamValue::Float(5.0))
        .unwrap();
    preview.update(&p.graph, Some(target), &[], Quality::Full, 10);
    assert!(preview.entry(10).is_none());
    wait_for(&mut preview, &p.graph, target, 10);
    assert_ne!(preview.entry(10).unwrap().picture, before);

    // Stepping on carries on with the same run; the last frame is the last there is.
    wait_for(&mut preview, &p.graph, target, 12);
    wait_for(&mut preview, &p.graph, target, 29);
    preview.update(&p.graph, Some(target), &[], Quality::Full, 1000);
    assert!(preview.entry(29).is_some());
    assert!(!p.file.exists());
}

/// What can't be previewed says why.
#[test]
fn a_raw_stream_has_no_picture() {
    let r = Arc::new(registry());
    let mut g = Graph::new();
    let pattern = add(
        &mut g,
        &r,
        "input.test_pattern",
        &[("duration_s", ParamValue::Float(0.2))],
    );
    let dv = add(&mut g, &r, "format.minidv", &[]);
    g.connect(pattern, 0, dv, 0).unwrap();
    let ports = r
        .instantiate("format.minidv", &g.node(dv).unwrap().params)
        .unwrap()
        .ports();
    let Some(raw) = ports
        .outputs
        .iter()
        .position(|p| p.kind == mrvs_core::signal::SignalKind::RawVideo)
    else {
        return;
    };
    let mut preview = Preview::new(r, Arc::new(|| {}));
    let target = Target {
        node: dv,
        port: raw,
    };
    let started = Instant::now();
    while preview.error().is_none() {
        preview.update(&g, Some(target), &[], Quality::Full, 0);
        assert!(started.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(preview.error().unwrap().contains("RAW-VIDEO"));
}

/// A preview meters the audio that goes with its frames (#228): the test pattern's tone, a
/// frame's worth of it, with the blocks before it for the momentary loudness.
#[test]
fn a_preview_meters_the_audio_of_its_frames() {
    let r = Arc::new(registry());
    let mut g = Graph::new();
    let pattern = add(
        &mut g,
        &r,
        "input.test_pattern",
        &[
            ("duration_s", ParamValue::Float(1.0)),
            ("raster", ParamValue::Enum("576i".into())),
            ("tone_level_dbfs", ParamValue::Float(-18.0)),
        ],
    );
    let audio = Target::audio_for(&g, &r, pattern);
    assert_eq!(audio.len(), 1, "{audio:?}");
    assert_eq!((audio[0].node, audio[0].port), (pattern, 1));
    let target = Target::for_node(&g, &r, pattern).unwrap();
    let mut preview = Preview::new(r, Arc::new(|| {}));
    let started = Instant::now();
    let views = loop {
        preview.update(&g, Some(target), &audio, Quality::Full, 15);
        assert!(preview.error().is_none(), "{:?}", preview.error());
        let views = preview.audio(15);
        if preview.entry(15).is_some() && views.first().is_some_and(|v| !v.blocks.is_empty()) {
            break views;
        }
        assert!(started.elapsed() < Duration::from_secs(120), "no audio");
        std::thread::sleep(Duration::from_millis(5));
    };
    let v = &views[0];
    assert_eq!(v.label, audio[0].label);
    let samples: usize = v.blocks.iter().map(|b| audio_len(b)).sum();
    assert_eq!(samples, 48_000 / 25);
    assert!(!v.history.is_empty());
    let reading = v.reading(&[]);
    assert_eq!(reading.peak.len(), 2);
    let peak = 20.0 * reading.peak[0].log10();
    assert!((peak + 18.0).abs() < 0.05, "{peak}");
    assert_eq!(reading.over, [0, 0]);
}

fn audio_len(s: &Signal) -> usize {
    match s {
        Signal::DigitalAudio(b) => b.len(),
        Signal::AnalogAudio(b) => b.len(),
        _ => 0,
    }
}

/// An audio port can be the target itself: a frame is one of its blocks, with no picture.
#[test]
fn an_audio_port_is_previewed_block_by_block() {
    let r = Arc::new(registry());
    let mut g = Graph::new();
    let pattern = add(
        &mut g,
        &r,
        "input.test_pattern",
        &[("duration_s", ParamValue::Float(1.0))],
    );
    let dac = add(&mut g, &r, "convert.audio_dac", &[]);
    g.connect(pattern, 1, dac, 0).unwrap();
    let target = Target { node: dac, port: 0 };
    let audio = Target::audio_for(&g, &r, dac);
    let mut preview = Preview::new(r, Arc::new(|| {}));
    let started = Instant::now();
    while !preview.has(20) {
        preview.update(&g, Some(target), &audio, Quality::Full, 20);
        assert!(preview.error().is_none(), "{:?}", preview.error());
        assert!(started.elapsed() < Duration::from_secs(120), "no block 20");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(preview.audio_target());
    assert!(preview.entry(20).is_none());
    let info = preview.info().unwrap();
    assert_eq!(info.frame_rate, info.format.unit_rate());
    let views = preview.audio(20);
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].scale.unit(), "dBu");
    assert_eq!(views[0].blocks.len(), 1);
    match &*views[0].blocks[0] {
        Signal::AnalogAudio(b) => assert_eq!(b.block_index(), 20),
        other => panic!("not analog audio: {other:?}"),
    }
    assert!(preview.cached().iter().any(|run| run.contains(&20)));
}

/// A test pattern that promises a frame more than it has, as a file's container duration can
/// (a webm whose audio runs past its last frame).
struct Overpromising(Box<dyn mrvs_core::module::Module>);

static PATTERN: std::sync::OnceLock<mrvs_core::module::ModuleDescriptor> =
    std::sync::OnceLock::new();

fn overpromising(
    params: &mrvs_core::module::Params,
) -> Result<Box<dyn mrvs_core::module::Module>, mrvs_core::module::ModuleError> {
    let inner = (PATTERN.get().expect("registered").factory)(params)?;
    Ok(Box::new(Overpromising(inner)))
}

impl mrvs_core::module::Module for Overpromising {
    fn ports(&self) -> mrvs_core::module::Ports {
        self.0.ports()
    }
    fn setup(&mut self, setup: &mrvs_core::module::Setup) {
        self.0.setup(setup);
    }
    fn connect(&mut self, connections: &mrvs_core::module::Connections) {
        self.0.connect(connections);
    }
    fn configure(
        &mut self,
        inputs: &[SignalFormat],
    ) -> Result<Vec<SignalFormat>, mrvs_core::module::ModuleError> {
        self.0.configure(inputs)
    }
    fn generate(
        &mut self,
        out: &mut mrvs_core::module::Outputs,
        ctx: &mrvs_core::module::Context,
    ) -> Result<mrvs_core::module::Flow, mrvs_core::module::ModuleError> {
        self.0.generate(out, ctx)
    }
    fn finish(
        &mut self,
        out: &mut mrvs_core::module::Outputs,
        ctx: &mrvs_core::module::Context,
    ) -> Result<(), mrvs_core::module::ModuleError> {
        self.0.finish(out, ctx)
    }
    fn expected_units(&self) -> Option<u64> {
        Some(self.0.expected_units()? + 1)
    }
}

/// The last frame the source promises isn't there: the preview settles on the last one that
/// is, for a picture and for an audio port, instead of running again and again for it (#246).
#[test]
fn a_source_that_ends_early_ends_the_timeline() {
    let mut r = registry();
    let pattern = r.get("input.test_pattern").unwrap().clone();
    let _ = PATTERN.set(pattern.clone());
    r.register(mrvs_core::module::ModuleDescriptor {
        type_id: "test.overpromising_pattern",
        factory: overpromising,
        ..pattern
    })
    .unwrap();
    let r = Arc::new(r);
    let mut g = Graph::new();
    let source = add(
        &mut g,
        &r,
        "test.overpromising_pattern",
        &[("duration_s", ParamValue::Float(1.0))],
    );
    for port in [0, 1] {
        let target = Target { node: source, port };
        let audio = Target::audio_for(&g, &r, source);
        let mut preview = Preview::new(Arc::clone(&r), Arc::new(|| {}));
        // The first frame, for the length the source promises.
        let started = Instant::now();
        while !preview.has(0) {
            preview.update(&g, Some(target), &audio, Quality::Full, 0);
            assert!(preview.error().is_none(), "{:?}", preview.error());
            assert!(started.elapsed() < Duration::from_secs(60), "no frame 0");
            std::thread::sleep(Duration::from_millis(5));
        }
        let promised = preview.info().and_then(|i| i.frames).unwrap();
        // Then its last frame, as the GUI asks: the position kept inside the frames it knows.
        let mut position = promised - 1;
        let started = Instant::now();
        loop {
            preview.update(&g, Some(target), &audio, Quality::Full, position);
            assert!(preview.error().is_none(), "{:?}", preview.error());
            if let Some(frames) = preview.info().and_then(|i| i.frames) {
                position = position.min(frames - 1);
            }
            if preview.has(position) && !preview.busy() {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "port {port}: frame {position} of {promised} never came"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let frames = preview.info().and_then(|i| i.frames).unwrap();
        assert!(frames < promised, "port {port}: {frames} of {promised}");
        assert_eq!(position, frames - 1, "port {port}");
        assert_eq!(preview.audio_target(), port == 1);
    }
}
