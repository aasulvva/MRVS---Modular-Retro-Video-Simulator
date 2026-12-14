//! Integration tests for graphs and the executor, using the test-only modules in `common`.

mod common;

use std::sync::Arc;

use common::*;
use mrvs_core::graph::{BuildOptions, ExecMode, Graph, GraphError, NodeId, RunError};
use mrvs_core::module::{ParamValue, Params, Registry, TimeRange};
use mrvs_core::signal::SignalFormat;
// ---------------------------------------------------------------------------------------------
// Tests

/// Acceptance (#3): the same pipeline gives bit-identical output with 1 and N threads, in both
/// modes, including fan-out and a module that emits two units per input.
#[test]
fn output_is_identical_across_modes_and_thread_counts() {
    let r = registry();
    let mut hashes = Vec::new();
    for mode in MODES {
        for threads in [1, 4] {
            let (a, b) = (new_slot(), new_slot());
            let mut g = Graph::new();
            let gen_ = node(&mut g, &r, "test.generator", "Generator", &[]);
            let gain = node(&mut g, &r, "test.gain", "Gain", &[]);
            let dbl = node(&mut g, &r, "test.doubler", "Doubler", &[]);
            let pass = node(&mut g, &r, "test.passthrough", "Passthrough", &[]);
            let sink_a = node(&mut g, &r, "test.sink", "Sink A", &[("slot", a)]);
            let sink_b = node(&mut g, &r, "test.sink", "Sink B", &[("slot", b)]);
            g.connect(gen_, 0, gain, 0).unwrap();
            g.connect(gain, 0, dbl, 0).unwrap();
            g.connect(dbl, 0, pass, 0).unwrap();
            g.connect(pass, 0, sink_a, 0).unwrap();
            g.connect(pass, 0, sink_b, 0).unwrap();
            let report = g.build(&r).unwrap().run(&options(mode, threads)).unwrap();
            assert_eq!(
                (report.source_units, report.sink_units),
                (12, 48),
                "{mode:?}/{threads}"
            );
            let (ra, rb) = (result(a), result(b));
            assert_eq!(ra, rb, "fan-out branches differ ({mode:?}/{threads})");
            assert_eq!(ra.1, 24);
            hashes.push(ra.0);
        }
    }
    assert!(
        hashes.windows(2).all(|w| w[0] == w[1]),
        "hashes differ: {hashes:x?}"
    );
}

#[test]
fn passthrough_is_bit_exact() {
    let r = registry();
    let run = |with_pass: bool| {
        let slot = new_slot();
        let mut g = Graph::new();
        let gen_ = node(&mut g, &r, "test.generator", "Generator", &[("frames", 3)]);
        let sink = node(&mut g, &r, "test.sink", "Sink", &[("slot", slot)]);
        if with_pass {
            let pass = node(&mut g, &r, "test.passthrough", "Passthrough", &[]);
            g.connect(gen_, 0, pass, 0).unwrap();
            g.connect(pass, 0, sink, 0).unwrap();
        } else {
            g.connect(gen_, 0, sink, 0).unwrap();
        }
        g.build(&r)
            .unwrap()
            .run(&options(ExecMode::Pipelined, 2))
            .unwrap();
        result(slot)
    };
    assert_eq!(run(true), run(false));
}

#[test]
fn kind_mismatch_is_a_readable_error() {
    let r = registry();
    let mut g = Graph::new();
    let src = node(&mut g, &r, "test.analog-source", "VHS deck", &[]);
    let sink = node(&mut g, &r, "test.sink", "DVD recorder", &[]);
    g.connect(src, 0, sink, 0).unwrap();
    let err = g.build(&r).unwrap_err();
    assert!(matches!(err, GraphError::KindMismatch { .. }));
    assert_eq!(
        err.to_string(),
        "cannot connect \"VHS deck\" output 0 [ANALOG-VIDEO] to \"DVD recorder\" input 0 [DIGITAL-VIDEO]: \
         the signal kinds differ (convert with an ADC)"
    );
    // The same check is available per edge, for editors.
    assert_eq!(g.check_edge(&r, &g.edges()[0]).unwrap_err(), err);
}

#[test]
fn structural_errors() {
    let r = registry();
    let base = |g: &mut Graph| {
        let gen_ = node(g, &r, "test.generator", "Generator", &[]);
        let pass = node(g, &r, "test.passthrough", "Passthrough", &[]);
        let sink = node(g, &r, "test.sink", "Sink", &[]);
        (gen_, pass, sink)
    };

    let mut g = Graph::new();
    let (gen_, pass, sink) = base(&mut g);
    g.connect(gen_, 0, sink, 0).unwrap();
    let _ = pass;
    let err = g.build(&r).unwrap_err();
    assert_eq!(
        err.to_string(),
        "input 0 (\"in\") of \"Passthrough\" is not connected"
    );

    let mut g = Graph::new();
    let (gen_, pass, sink) = base(&mut g);
    g.connect(gen_, 0, pass, 0).unwrap();
    g.connect(gen_, 0, sink, 0).unwrap();
    g.connect(pass, 0, sink, 0).unwrap();
    assert!(matches!(
        g.build(&r),
        Err(GraphError::InputConnectedTwice { .. })
    ));

    let mut g = Graph::new();
    let (gen_, pass, sink) = base(&mut g);
    g.connect(gen_, 0, pass, 0).unwrap();
    g.connect(pass, 1, sink, 0).unwrap();
    let err = g.build(&r).unwrap_err();
    assert_eq!(
        err.to_string(),
        "node \"Passthrough\" has no output 1 (it has 1)"
    );

    let mut g = Graph::new();
    let (gen_, pass, sink) = base(&mut g);
    let gain = node(&mut g, &r, "test.gain", "Gain", &[]);
    g.connect(gen_, 0, sink, 0).unwrap();
    g.connect(pass, 0, gain, 0).unwrap();
    g.connect(gain, 0, pass, 0).unwrap();
    let err = g.build(&r).unwrap_err();
    assert_eq!(
        err.to_string(),
        "the graph has a cycle through: Passthrough, Gain"
    );

    let mut g = Graph::new();
    g.add_node("test.nope", "Mystery", Params::defaults(&[]));
    assert_eq!(
        g.build(&r).unwrap_err().to_string(),
        "node \"Mystery\": unknown module type `test.nope`"
    );
}

#[test]
fn negotiated_formats_are_reported() {
    let r = registry();
    let mut g = Graph::new();
    let gen_ = node(&mut g, &r, "test.generator", "Generator", &[]);
    let sink = node(&mut g, &r, "test.sink", "Sink", &[]);
    g.connect(gen_, 0, sink, 0).unwrap();
    let pipeline = g.build(&r).unwrap();
    assert_eq!(pipeline.order(), vec![gen_, sink]);
    let formats = pipeline.edge_formats();
    assert_eq!(formats.len(), 1);
    assert_eq!(formats[0].format, SignalFormat::DigitalVideo(format()));
}

/// A module that emits everything at the end through `drain` gives the same output as one
/// that passes it straight through, in both modes, with queues far shorter than what it holds.
#[test]
fn drain_streams_what_finish_held_back() {
    let r = registry();
    for mode in MODES {
        let run = |middle: &str| {
            let slot = new_slot();
            let mut g = Graph::new();
            let gen_ = node(&mut g, &r, "test.generator", "Generator", &[("frames", 20)]);
            let mid = node(&mut g, &r, middle, "Middle", &[]);
            let sink = node(&mut g, &r, "test.sink", "Sink", &[("slot", slot)]);
            g.connect(gen_, 0, mid, 0).unwrap();
            g.connect(mid, 0, sink, 0).unwrap();
            let report = g.build(&r).unwrap().run(&options(mode, 2)).unwrap();
            assert_eq!(report.sink_units, 20, "{middle} {mode:?}");
            result(slot)
        };
        assert_eq!(run("test.hoarder"), run("test.passthrough"), "{mode:?}");
    }
}

fn faulty_pipeline(r: &Registry, frames: i64, at: i64, mode: i64) -> Graph {
    let mut g = Graph::new();
    let gen_ = node(
        &mut g,
        r,
        "test.generator",
        "Generator",
        &[("frames", frames)],
    );
    let faulty = node(
        &mut g,
        r,
        "test.faulty",
        "Faulty",
        &[("at", at), ("mode", mode)],
    );
    let sink = node(&mut g, r, "test.sink", "Sink", &[("slot", new_slot())]);
    g.connect(gen_, 0, faulty, 0).unwrap();
    g.connect(faulty, 0, sink, 0).unwrap();
    g
}

#[test]
fn module_errors_stop_the_run() {
    let r = registry();
    for mode in MODES {
        let err = faulty_pipeline(&r, 20, 5, 0)
            .build(&r)
            .unwrap()
            .run(&options(mode, 2));
        assert_eq!(
            err.unwrap_err().to_string(),
            "\"Faulty\": tape snapped",
            "{mode:?}"
        );
        let err = faulty_pipeline(&r, 20, 5, 1)
            .build(&r)
            .unwrap()
            .run(&options(mode, 2));
        assert_eq!(
            err.unwrap_err().to_string(),
            "\"Faulty\" panicked: head clog",
            "{mode:?}"
        );
        let err = faulty_pipeline(&r, 20, 5, 2)
            .build(&r)
            .unwrap()
            .run(&options(mode, 2));
        assert!(
            matches!(err, Err(RunError::FormatMismatch { port: 0, .. })),
            "{mode:?}"
        );
    }
}

#[test]
fn cancellation_stops_both_modes() {
    let r = registry();
    for mode in MODES {
        // 100 000 frames would take minutes; cancel after a few reach the sink.
        let g = faulty_pipeline(&r, 100_000, 1_000_000, 0);
        let mut opts = options(mode, 2);
        let cancel = opts.cancel.clone();
        opts.progress = Some(Arc::new(move |p| {
            if p.sink_units >= 3 {
                cancel.cancel();
            }
            assert_eq!(p.source_total, Some(100_000));
        }));
        let result = g.build(&r).unwrap().run(&opts);
        assert_eq!(result, Err(RunError::Cancelled), "{mode:?}");
    }
}

fn file_source(g: &mut Graph, r: &Registry, label: &str, file: &str, slot: i64) -> NodeId {
    let id = node(g, r, "test.file-source", label, &[("slot", slot)]);
    let params = &mut g.node_mut(id).unwrap().params;
    params.set("file", ParamValue::Path(file.into())).unwrap();
    id
}

#[test]
fn setup_reaches_every_module_before_configure() {
    let r = registry();
    let mut g = Graph::new();
    let slot = new_slot();
    let a = file_source(&mut g, &r, "A", "in-a.mov", slot);
    let sink_a = node(&mut g, &r, "test.file-sink", "Out", &[]);
    let b = file_source(&mut g, &r, "B", "dir/in-b.mov", new_slot());
    let sink_b = node(&mut g, &r, "test.sink", "Sink", &[]);
    g.node_mut(sink_a)
        .unwrap()
        .params
        .set("file", ParamValue::Path("out.mkv".into()))
        .unwrap();
    g.connect(a, 0, sink_a, 0).unwrap();
    g.connect(b, 0, sink_b, 0).unwrap();

    let range = TimeRange {
        start: 1.5,
        end: Some(4.0),
    };
    let options = BuildOptions {
        range: Some(range),
        ..BuildOptions::default()
    };
    let pipeline = g.build_with(&r, &options).unwrap();
    // Sinks say what they will write; others (and `test.sink`) write nothing.
    assert_eq!(
        pipeline.output_files(),
        [std::path::PathBuf::from("out.mkv")]
    );
    let setup = setup_of(slot).unwrap();
    assert_eq!(setup.range, Some(range));
    // Input-role paths of sources only, in node order; output paths are not inputs.
    let inputs: Vec<_> = setup.inputs.iter().map(|p| p.to_str().unwrap()).collect();
    assert_eq!(inputs, ["in-a.mov", "dir/in-b.mov"]);

    // `build` passes an empty setup.
    g.build(&r).unwrap();
    assert_eq!(setup_of(slot).unwrap().range, None);

    assert!(range.contains(1.5) && range.contains(3.9));
    assert!(!range.contains(1.4) && !range.contains(4.0));
}

#[test]
fn check_finds_structural_errors_without_configuring() {
    let r = registry();
    let mut g = Graph::new();
    let slot = new_slot();
    let src = file_source(&mut g, &r, "Source", "", slot);
    let sink = node(&mut g, &r, "test.sink", "Sink", &[]);
    g.connect(src, 0, sink, 0).unwrap();
    // The structure is fine; only configuring fails (the path is empty), and `check` doesn't.
    g.check(&r).unwrap();
    assert_eq!(setup_of(slot), None);
    assert_eq!(
        g.build(&r).unwrap_err().to_string(),
        "node \"Source\": no input file"
    );

    // Structural errors match `build`'s.
    let pass = node(&mut g, &r, "test.passthrough", "Passthrough", &[]);
    assert_eq!(g.check(&r).unwrap_err(), g.build(&r).unwrap_err());
    g.connect(pass, 0, pass, 0).unwrap();
    let err = g.check(&r).unwrap_err();
    assert_eq!(err, g.build(&r).unwrap_err());
    assert!(matches!(err, GraphError::Cycle { .. }));
}

/// Every node's cost is counted in both modes: units in and out, and busy time, with the
/// module doing real work ahead of one that only passes units on.
#[test]
fn run_stats_count_every_node() {
    use mrvs_core::graph::{RunOptions, RunStats, bottleneck};
    let r = registry();
    for mode in MODES {
        let mut g = Graph::new();
        let gen_ = node(&mut g, &r, "test.generator", "Generator", &[]);
        let gain = node(&mut g, &r, "test.gain", "Gain", &[]);
        let dbl = node(&mut g, &r, "test.doubler", "Doubler", &[]);
        let pass = node(&mut g, &r, "test.passthrough", "Passthrough", &[]);
        let sink = node(&mut g, &r, "test.sink", "Sink", &[("slot", new_slot())]);
        g.connect(gen_, 0, gain, 0).unwrap();
        g.connect(gain, 0, dbl, 0).unwrap();
        g.connect(dbl, 0, pass, 0).unwrap();
        g.connect(pass, 0, sink, 0).unwrap();
        let stats = Arc::new(RunStats::new());
        assert!(stats.snapshot().is_empty());
        let options = RunOptions {
            stats: Some(Arc::clone(&stats)),
            ..options(mode, 2)
        };
        g.build(&r).unwrap().run(&options).unwrap();
        let costs = stats.snapshot();
        let counts: Vec<(&str, &str, u64, u64)> = costs
            .iter()
            .map(|c| {
                (
                    c.label.as_str(),
                    c.type_id.as_str(),
                    c.units_in,
                    c.units_out,
                )
            })
            .collect();
        assert_eq!(
            counts,
            [
                ("Generator", "test.generator", 0, 12),
                ("Gain", "test.gain", 12, 12),
                ("Doubler", "test.doubler", 12, 24),
                ("Passthrough", "test.passthrough", 24, 24),
                ("Sink", "test.sink", 24, 0),
            ],
            "{mode:?}"
        );
        let cost = |label: &str| costs.iter().find(|c| c.label == label).unwrap();
        assert!(cost("Gain").busy > cost("Passthrough").busy, "{mode:?}");
        assert!(cost("Gain").per_unit().is_some());
        let (top, share) = bottleneck(&costs).unwrap();
        assert_ne!(top.label, "Passthrough");
        assert!(share > 0.0 && share <= 1.0);
    }
}

/// A tapped build runs only what the tapped ports depend on: the sink downstream is never
/// configured or run, and each tap gets its port's units in order.
#[test]
fn taps_run_only_what_they_need() {
    use mrvs_core::graph::TapFn;
    use mrvs_core::signal::Signal;
    use std::sync::Mutex;
    let r = registry();
    for mode in MODES {
        let mut g = Graph::new();
        let gen_ = node(&mut g, &r, "test.generator", "Generator", &[("frames", 3)]);
        let dbl = node(&mut g, &r, "test.doubler", "Doubler", &[]);
        let faulty = node(
            &mut g,
            &r,
            "test.faulty",
            "Faulty",
            &[("at", 1), ("mode", 0)],
        );
        let sink = node(&mut g, &r, "test.sink", "Sink", &[("slot", new_slot())]);
        g.connect(gen_, 0, dbl, 0).unwrap();
        g.connect(dbl, 0, faulty, 0).unwrap();
        g.connect(faulty, 0, sink, 0).unwrap();
        let seen: Arc<Mutex<Vec<(usize, usize)>>> = Arc::default();
        let into = Arc::clone(&seen);
        let tap: TapFn = Arc::new(move |tap: usize, unit: Arc<Signal>| {
            let Signal::DigitalVideo(frame) = &*unit else {
                panic!("a digital unit")
            };
            into.lock()
                .unwrap()
                .push((tap, frame.format().width as usize));
        });
        let (pipeline, formats) = g
            .build_tapped(&r, &BuildOptions::default(), &[(dbl, 0), (gen_, 0)], tap)
            .unwrap();
        assert_eq!(formats.len(), 2);
        assert!(matches!(formats[0], SignalFormat::DigitalVideo(_)));
        let order = pipeline.order();
        assert!(!order.contains(&faulty) && !order.contains(&sink));
        assert_eq!(pipeline.source_seconds().map(|s| s > 0.0), Some(true));
        pipeline.run(&options(mode, 1)).unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.iter().filter(|(t, _)| *t == 0).count(), 6, "{mode:?}");
        assert_eq!(seen.iter().filter(|(t, _)| *t == 1).count(), 3, "{mode:?}");
    }
    let mut g = Graph::new();
    let gen_ = node(&mut g, &r, "test.generator", "Generator", &[]);
    let tap: TapFn = Arc::new(|_, _| {});
    assert!(matches!(
        g.build_tapped(&r, &BuildOptions::default(), &[(gen_, 1)], Arc::clone(&tap)),
        Err(GraphError::NoSuchPort { .. })
    ));
    assert!(matches!(
        g.build_tapped(&r, &BuildOptions::default(), &[(NodeId(99), 0)], tap),
        Err(GraphError::UnknownNode(_))
    ));
}

/// A full build with taps runs the sinks too, and a tap beside a sink sees the units it does.
#[test]
fn a_tap_beside_a_sink_sees_what_it_sees() {
    use mrvs_core::graph::TapFn;
    use mrvs_core::signal::Signal;
    use std::sync::Mutex;
    let r = registry();
    for mode in MODES {
        let slot = new_slot();
        let mut g = Graph::new();
        let gen_ = node(&mut g, &r, "test.generator", "Generator", &[("frames", 3)]);
        let dbl = node(&mut g, &r, "test.doubler", "Doubler", &[]);
        let sink = node(&mut g, &r, "test.sink", "Sink", &[("slot", slot)]);
        g.connect(gen_, 0, dbl, 0).unwrap();
        g.connect(dbl, 0, sink, 0).unwrap();
        let seen: Arc<Mutex<Vec<u32>>> = Arc::default();
        let into = Arc::clone(&seen);
        let tap: TapFn = Arc::new(move |_, unit: Arc<Signal>| {
            let Signal::DigitalVideo(frame) = &*unit else {
                panic!("a digital unit")
            };
            into.lock().unwrap().push(frame.format().width);
        });
        let (pipeline, formats) = g
            .build_with_taps(&r, &BuildOptions::default(), &[(dbl, 0)], tap)
            .unwrap();
        assert_eq!(formats.len(), 1);
        assert!(pipeline.order().contains(&sink));
        pipeline.run(&options(mode, 2)).unwrap();
        assert_eq!(
            seen.lock().unwrap().len() as u64,
            result(slot).1,
            "{mode:?}"
        );
    }
    let g = Graph::new();
    let tap: TapFn = Arc::new(|_, _| {});
    assert!(matches!(
        g.build_with_taps(&r, &BuildOptions::default(), &[(NodeId(99), 0)], tap),
        Err(GraphError::UnknownNode(_))
    ));
}

// ---------------------------------------------------------------------------------------------
// Audio (#94)

/// A source with video and audio, a join that takes them in lock-step, the audio held back on
/// its way to the join (so the join must buffer the video), and both outputs fanned out.
fn av_graph(r: &Registry, slots: [i64; 4], set: &[(&str, i64)]) -> Graph {
    let mut g = Graph::new();
    let source = node(&mut g, r, "test.av-source", "Source", set);
    let gain = node(&mut g, r, "test.gain", "Gain", &[]);
    let hoard = node(&mut g, r, "test.audio-hoarder", "Hoarder", &[]);
    let join = node(&mut g, r, "test.av-join", "Join", &[]);
    g.connect(source, 0, gain, 0).unwrap();
    g.connect(source, 1, hoard, 0).unwrap();
    g.connect(gain, 0, join, 0).unwrap();
    g.connect(hoard, 0, join, 1).unwrap();
    for (k, slot) in slots.into_iter().enumerate() {
        let (kind, port) = if k < 2 {
            ("test.sink", 0)
        } else {
            ("test.audio-sink", 1)
        };
        let sink = node(&mut g, r, kind, "Sink", &[("slot", slot)]);
        g.connect(join, port, sink, 0).unwrap();
    }
    g
}

/// #94's acceptance: video and its audio, joined in lock-step and fanned out, are bit-identical
/// in both executor modes at any thread count, on both branches.
#[test]
fn audio_is_identical_across_modes_and_thread_counts() {
    let r = registry();
    let mut hashes = Vec::new();
    for mode in MODES {
        for threads in [1, 4] {
            let slots = [new_slot(), new_slot(), new_slot(), new_slot()];
            let g = av_graph(&r, slots, &[]);
            g.build(&r).unwrap().run(&options(mode, threads)).unwrap();
            let [v1, v2, a1, a2] = slots.map(result);
            assert_eq!(v1, v2, "video fan-out ({mode:?}/{threads})");
            assert_eq!(a1, a2, "audio fan-out ({mode:?}/{threads})");
            assert_eq!((v1.1, a1.1), (12, 12), "{mode:?}/{threads}");
            hashes.push((v1.0, a1.0));
        }
    }
    assert!(
        hashes.windows(2).all(|w| w[0] == w[1]),
        "hashes differ: {hashes:x?}"
    );
    // The join changed the video by its audio: not the source's frames.
    let plain = new_slot();
    let mut g = Graph::new();
    let source = node(&mut g, &r, "test.generator", "Generator", &[]);
    let gain = node(&mut g, &r, "test.gain", "Gain", &[]);
    let sink = node(&mut g, &r, "test.sink", "Sink", &[("slot", plain)]);
    g.connect(source, 0, gain, 0).unwrap();
    g.connect(gain, 0, sink, 0).unwrap();
    g.build(&r)
        .unwrap()
        .run(&options(ExecMode::Sequential, 1))
        .unwrap();
    assert_ne!(result(plain).0, hashes[0].0);
}

/// Audio that doesn't go with the video is refused: blocks at another rate when the pipeline is
/// built, a skipped block when it runs.
#[test]
fn misaligned_audio_is_refused() {
    let r = registry();
    let slots = [new_slot(), new_slot(), new_slot(), new_slot()];
    let Err(err) = av_graph(&r, slots, &[("wrong_rate", 1)]).build(&r) else {
        panic!("built with audio at the wrong rate");
    };
    let err = err.to_string();
    assert!(err.contains("blocks come at 25/s"), "{err}");
    for mode in MODES {
        let slots = [new_slot(), new_slot(), new_slot(), new_slot()];
        let err = av_graph(&r, slots, &[("skip", 5)])
            .build(&r)
            .unwrap()
            .run(&options(mode, 1))
            .unwrap_err()
            .to_string();
        assert!(err.contains("skips or repeats"), "{mode:?}: {err}");
    }
}

/// A ranged run numbers its audio blocks from the whole run's start, as it does fields.
#[test]
fn ranged_audio_keeps_its_place() {
    let r = registry();
    let slots = [new_slot(), new_slot(), new_slot(), new_slot()];
    let options = BuildOptions {
        range: Some(TimeRange {
            start: 1.0,
            end: None,
        }),
        ..BuildOptions::default()
    };
    av_graph(&r, slots, &[("frames", 4)])
        .build_with(&r, &options)
        .unwrap()
        .run(&common::options(ExecMode::Pipelined, 2))
        .unwrap();
    // 1 s at 29.97 is unit 30 (⌈29.97⌉), whose block starts at round(30 · 1601.6) = 48048.
    assert_eq!(AUDIO_FIRST.lock().unwrap()[&slots[2]], (30, 48_048));
    assert_eq!(result(slots[2]).1, 4);
}

/// Audio and video don't connect, nor analog and digital audio, and the error says so.
#[test]
fn audio_kinds_are_checked() {
    let r = registry();
    let mut g = Graph::new();
    let source = node(&mut g, &r, "test.av-source", "Source", &[]);
    let video_sink = node(&mut g, &r, "test.sink", "Video", &[]);
    let audio_sink = node(&mut g, &r, "test.audio-sink", "Audio", &[]);
    g.connect(source, 1, video_sink, 0).unwrap();
    g.connect(source, 0, audio_sink, 0).unwrap();
    match g.build(&r) {
        Err(GraphError::KindMismatch { hint, .. }) => {
            assert!(hint.contains("audio and video"), "{hint}");
        }
        other => panic!("{:?}", other.err()),
    }
}

/// `Module::connect` says which outputs go anywhere: an edge or a preview's tap.
#[test]
fn modules_learn_which_ports_are_connected() {
    let r = registry();
    let slot = new_slot();
    let mut g = Graph::new();
    let probe = node(&mut g, &r, "test.connect-probe", "Probe", &[("slot", slot)]);
    let sink = node(&mut g, &r, "test.audio-sink", "Sink", &[]);
    g.connect(probe, 1, sink, 0).unwrap();
    g.build(&r).unwrap();
    let seen = CONNECTIONS.lock().unwrap()[&slot].clone();
    assert_eq!(seen.outputs, [false, true]);
    assert!(!seen.output(0) && seen.output(1) && !seen.output(2));

    // Previewing the video: the tap counts, the audio's edge is pruned with its sink.
    let slot = new_slot();
    let mut g = Graph::new();
    let probe = node(&mut g, &r, "test.connect-probe", "Probe", &[("slot", slot)]);
    let sink = node(&mut g, &r, "test.audio-sink", "Sink", &[]);
    g.connect(probe, 1, sink, 0).unwrap();
    g.build_tapped(
        &r,
        &BuildOptions::default(),
        &[(probe, 0)],
        Arc::new(|_, _| {}),
    )
    .unwrap();
    assert_eq!(CONNECTIONS.lock().unwrap()[&slot].outputs, [true, false]);
}

/// An optional input may be left unconnected: the module is told so, gets no format for it and
/// sees no unit on it, in both executor modes; connected, it works like any input. Progress
/// counts the video only.
#[test]
fn optional_inputs_may_be_left_unconnected() {
    let r = registry();
    for mode in MODES {
        for wired in [false, true] {
            let slot = new_slot();
            let mut g = Graph::new();
            let source = node(&mut g, &r, "test.av-source", "Source", &[]);
            let sink = node(&mut g, &r, "test.av-sink", "Sink", &[("slot", slot)]);
            g.connect(source, 0, sink, 0).unwrap();
            if wired {
                g.connect(source, 1, sink, 1).unwrap();
            }
            g.check(&r).unwrap();
            let progress = Arc::new(std::sync::Mutex::new((0, 0)));
            let most = Arc::clone(&progress);
            let mut options = options(mode, 2);
            options.progress = Some(Arc::new(move |p| {
                let mut most = most.lock().unwrap();
                *most = (most.0.max(p.source_units), most.1.max(p.sink_units));
            }));
            g.build(&r).unwrap().run(&options).unwrap();
            let (connections, formats, video, audio) = AV_SINKS.lock().unwrap()[&slot].clone();
            assert_eq!(connections.inputs, [true, wired], "{mode:?}");
            assert!(connections.input(0) && connections.input(1) == wired);
            assert_eq!(formats, 1 + usize::from(wired), "{mode:?}");
            assert_eq!((video, audio), (12, if wired { 12 } else { 0 }), "{mode:?}");
            assert_eq!(*progress.lock().unwrap(), (12, 12), "{mode:?} {wired}");
        }
    }
    // A required input still has to be connected.
    let mut g = Graph::new();
    let source = node(&mut g, &r, "test.av-source", "Source", &[]);
    let sink = node(&mut g, &r, "test.av-sink", "Sink", &[]);
    g.connect(source, 1, sink, 1).unwrap();
    let err = g.build(&r).unwrap_err().to_string();
    assert!(err.contains("input 0 (\"video\")"), "{err}");
}
