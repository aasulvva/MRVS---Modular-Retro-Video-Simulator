//! Integration tests for graphs and the executor, using the test-only modules in `common`.

mod common;

use std::sync::Arc;

use common::*;
use mrvs_core::graph::{ExecMode, Graph, GraphError, RunError};
use mrvs_core::module::{Params, Registry};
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
        "cannot connect \"VHS deck\" output 0 [ANALOG] to \"DVD recorder\" input 0 [DIGITAL]: \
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
    assert_eq!(formats[0].format, SignalFormat::Digital(format()));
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
