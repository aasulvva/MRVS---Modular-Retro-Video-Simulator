//! Integration tests for graphs and the executor, using small test-only modules.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use mrvs_core::Rational;
use mrvs_core::graph::{ExecMode, Graph, GraphError, NodeId, RunError, RunOptions};
use mrvs_core::module::{
    Category, Context, Flow, Module, ModuleDescriptor, ModuleError, Outputs, ParamKind, ParamSpec,
    ParamValue, Params, PortSpec, Ports, Registry, Unit,
};
use mrvs_core::signal::{
    AnalogField, AnalogFormat, ChromaSiting, ColorModel, Colorimetry, FieldOrder, Frame,
    FrameFormat, Range, Scan, Signal, SignalFormat, SignalKind, Subsampling,
};
use mrvs_core::standards::ColorSystem;
use rayon::prelude::*;

// ---------------------------------------------------------------------------------------------
// Test modules

fn int_param(id: &'static str, max: i64, default: i64) -> ParamSpec {
    ParamSpec {
        id,
        name: id,
        description: "",
        group: "",
        advanced: false,
        kind: ParamKind::Int {
            min: 0,
            max,
            unit: Unit::None,
        },
        default: ParamValue::Int(default),
    }
}

fn format() -> FrameFormat {
    FrameFormat {
        width: 720,
        height: 480,
        color_model: ColorModel::YCbCr,
        subsampling: Subsampling::S422,
        siting: ChromaSiting::Left,
        bit_depth: 10,
        range: Range::Limited,
        colorimetry: Colorimetry::Bt601_525,
        scan: Scan::Interlaced(FieldOrder::Tff),
        frame_rate: Rational::NTSC_FRAME,
        par: Rational::new(10, 11),
    }
}

/// Frames whose content depends only on the frame index.
struct Generator {
    frames: u64,
    next: u64,
}

impl Module for Generator {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![],
            outputs: vec![PortSpec::new("out", SignalKind::Digital)],
        }
    }
    fn configure(&mut self, _: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(vec![SignalFormat::Digital(format())])
    }
    fn generate(&mut self, out: &mut Outputs, _: &Context) -> Result<Flow, ModuleError> {
        if self.next == self.frames {
            return Ok(Flow::Done);
        }
        let mut frame = Frame::new(format())?;
        let k = self.next as f32;
        for p in 0..3 {
            let plane = frame.plane_mut(p);
            let w = plane.width() as usize;
            for (i, v) in plane.data_mut().iter_mut().enumerate() {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                *v = ((x * 0.013 + y * 0.029 + k * 0.7 + p as f32).sin() * 0.5) + 0.5;
            }
        }
        out.push(0, Signal::Digital(frame));
        self.next += 1;
        Ok(Flow::Continue)
    }
    fn expected_units(&self) -> Option<u64> {
        Some(self.frames)
    }
}

/// A source of analog fields, for kind-mismatch tests.
struct AnalogSource;

impl Module for AnalogSource {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![],
            outputs: vec![PortSpec::new("out", SignalKind::Analog)],
        }
    }
    fn configure(&mut self, _: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(vec![SignalFormat::Analog(AnalogFormat::composite(
            ColorSystem::NtscM,
            1,
        ))])
    }
    fn generate(&mut self, out: &mut Outputs, _: &Context) -> Result<Flow, ModuleError> {
        let field = AnalogField::new(AnalogFormat::composite(ColorSystem::NtscM, 1), 0)?;
        out.push(0, Signal::Analog(field));
        Ok(Flow::Done)
    }
}

/// Non-linear per-sample maths, row-parallel with rayon, modifying the frame in place.
struct Gain;

impl Module for Gain {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::Digital)],
            outputs: vec![PortSpec::new("out", SignalKind::Digital)],
        }
    }
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(inputs.to_vec())
    }
    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        let Signal::Digital(mut frame) = Arc::unwrap_or_clone(input) else {
            return Err(ModuleError::InvalidInput("expected a frame".into()));
        };
        for p in 0..3 {
            let plane = frame.plane_mut(p);
            let w = plane.width() as usize;
            plane.data_mut().par_chunks_mut(w).for_each(|row| {
                for v in row {
                    *v = (*v * 1.37 + 0.11).tanh().powf(1.3);
                }
            });
        }
        out.push(0, Signal::Digital(frame));
        Ok(())
    }
}

/// Emits each input, then an altered copy: two units per input.
struct Doubler;

impl Module for Doubler {
    fn ports(&self) -> Ports {
        Gain.ports()
    }
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(inputs.to_vec())
    }
    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        let mut copy = (*input).clone();
        if let Signal::Digital(frame) = &mut copy {
            frame
                .plane_mut(0)
                .data_mut()
                .iter_mut()
                .for_each(|v| *v = 1.0 - *v);
        }
        out.push_shared(0, input);
        out.push(0, copy);
        Ok(())
    }
}

struct Passthrough;

impl Module for Passthrough {
    fn ports(&self) -> Ports {
        Gain.ports()
    }
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(inputs.to_vec())
    }
    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        out.push_shared(0, input);
        Ok(())
    }
}

/// Fails (`mode` 0), panics (`mode` 1) or emits a wrong format (`mode` 2) at unit `at`.
struct Faulty {
    at: i64,
    mode: i64,
    seen: i64,
}

impl Module for Faulty {
    fn ports(&self) -> Ports {
        Gain.ports()
    }
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(inputs.to_vec())
    }
    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        self.seen += 1;
        if self.seen == self.at {
            match self.mode {
                0 => return Err(ModuleError::Other("tape snapped".into())),
                1 => panic!("head clog"),
                _ => {
                    let wrong = Frame::new(FrameFormat {
                        width: 704,
                        ..format()
                    })?;
                    out.push(0, Signal::Digital(wrong));
                    return Ok(());
                }
            }
        }
        out.push_shared(0, input);
        Ok(())
    }
}

/// Results of the hash sinks, keyed by the sink's `slot` parameter.
static RESULTS: Mutex<BTreeMap<i64, (u64, u64)>> = Mutex::new(BTreeMap::new());
static NEXT_SLOT: AtomicI64 = AtomicI64::new(1);

/// FNV-1a over every sample's bits, in arrival order.
struct HashSink {
    slot: i64,
    hash: u64,
    count: u64,
}

impl Module for HashSink {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::Digital)],
            outputs: vec![],
        }
    }
    fn configure(&mut self, _: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(vec![])
    }
    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        _: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        if let Signal::Digital(frame) = &*input {
            for plane in frame.planes() {
                for v in plane.data() {
                    for b in v.to_bits().to_le_bytes() {
                        self.hash = (self.hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
                    }
                }
            }
        }
        self.count += 1;
        Ok(())
    }
    fn finish(&mut self, _: &mut Outputs, _: &Context) -> Result<(), ModuleError> {
        RESULTS
            .lock()
            .unwrap()
            .insert(self.slot, (self.hash, self.count));
        Ok(())
    }
}

fn registry() -> Registry {
    let mut r = Registry::new();
    let mut add = |type_id, category, params, factory| {
        r.register(ModuleDescriptor {
            type_id,
            name: type_id,
            category,
            description: "",
            params,
            presets: vec![],
            factory,
        })
        .unwrap();
    };
    add(
        "test.generator",
        Category::Input,
        vec![int_param("frames", 100_000, 12)],
        |p| {
            Ok(Box::new(Generator {
                frames: p.i64("frames") as u64,
                next: 0,
            }))
        },
    );
    add("test.analog-source", Category::Input, vec![], |_| {
        Ok(Box::new(AnalogSource))
    });
    add("test.gain", Category::Utility, vec![], |_| {
        Ok(Box::new(Gain))
    });
    add("test.doubler", Category::Utility, vec![], |_| {
        Ok(Box::new(Doubler))
    });
    add("test.passthrough", Category::Utility, vec![], |_| {
        Ok(Box::new(Passthrough))
    });
    add(
        "test.faulty",
        Category::Utility,
        vec![int_param("at", 10_000_000, 5), int_param("mode", 2, 0)],
        |p| {
            Ok(Box::new(Faulty {
                at: p.i64("at"),
                mode: p.i64("mode"),
                seen: 0,
            }))
        },
    );
    add(
        "test.sink",
        Category::Output,
        vec![int_param("slot", i64::MAX, 0)],
        |p| {
            Ok(Box::new(HashSink {
                slot: p.i64("slot"),
                hash: 0xcbf2_9ce4_8422_2325,
                count: 0,
            }))
        },
    );
    r
}

fn node(g: &mut Graph, r: &Registry, type_id: &str, label: &str, set: &[(&str, i64)]) -> NodeId {
    let overrides: Vec<(&str, ParamValue)> =
        set.iter().map(|(k, v)| (*k, ParamValue::Int(*v))).collect();
    let params: Params = r.params_for(type_id, None, &overrides).unwrap();
    g.add_node(type_id, label, params)
}

fn new_slot() -> i64 {
    NEXT_SLOT.fetch_add(1, Ordering::SeqCst)
}

fn result(slot: i64) -> (u64, u64) {
    RESULTS.lock().unwrap()[&slot]
}

fn options(mode: ExecMode, threads: usize) -> RunOptions {
    RunOptions {
        mode,
        threads,
        ..RunOptions::default()
    }
}

const MODES: [ExecMode; 2] = [ExecMode::Sequential, ExecMode::Pipelined];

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
