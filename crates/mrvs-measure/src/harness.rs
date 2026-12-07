//! Running test patterns through a module and checking what comes out.
//!
//! [`capture`] builds `pattern source → module under test → test.capture`, runs it sequentially
//! and returns the units the module produced. [`assert_response`] uses it to check a module's
//! luma (or chroma) frequency response against expected figures, such as a format's published
//! −3 dB points, and panics with a measured-vs-expected table when they disagree.
//!
//! The capture sink keeps what it receives in a process-wide store, keyed by a slot number the
//! harness picks for each run, since module factories cannot capture state.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use mrvs_core::graph::exec::{ExecMode, Progress, RunOptions};
use mrvs_core::graph::{BuildOptions, Graph, NodeId};
use mrvs_core::module::{
    Category, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs, ParamHints,
    ParamKind, ParamSpec, ParamValue, Params, PortSpec, Ports, Registry, RegistryError, TimeRange,
    Unit,
};
use mrvs_core::signal::{
    AnalogAudioFormat, AnalogField, AudioBlock, DigitalAudioFormat, Frame, Signal, SignalFormat,
    SignalKind,
};
use mrvs_video::generate::{DigitalRaster, analog_geometry};
use mrvs_video::modules::{ANALOG_TYPE_ID, DIGITAL_TYPE_ID};
use mrvs_video::pattern::{Channel, Geometry};
use mrvs_video::raster::Raster;

use crate::measure::{multiburst_response, sweep_response};
use crate::waveform::Line;

/// Type id of the capture sink that collects a module's output in memory.
pub const CAPTURE_TYPE_ID: &str = "test.capture";

/// Registers the test-only module types (the `test.capture` sink). Never part of a user registry.
pub fn register_test_modules(registry: &mut Registry) -> Result<(), RegistryError> {
    registry.register(capture_descriptor())
}

/// A registry with the pattern sources and the test modules, for module crates to add their own
/// types to.
pub fn test_registry() -> Registry {
    let mut registry = Registry::new();
    mrvs_video::modules::register(&mut registry).expect("pattern sources are valid");
    register_test_modules(&mut registry).expect("test modules are valid");
    registry
}

// --- The capture sink ------------------------------------------------------------------------

static STORE: Mutex<BTreeMap<i64, Vec<Arc<Signal>>>> = Mutex::new(BTreeMap::new());
static NEXT_SLOT: AtomicI64 = AtomicI64::new(1);

const KINDS: &[EnumOption] = &[
    EnumOption {
        id: "digital",
        label: "[DIGITAL-VIDEO]",
    },
    EnumOption {
        id: "analog",
        label: "[ANALOG-VIDEO]",
    },
    EnumOption {
        id: "raw",
        label: "[RAW-VIDEO]",
    },
    EnumOption {
        id: "digital_audio",
        label: "[DIGITAL-AUDIO]",
    },
    EnumOption {
        id: "analog_audio",
        label: "[ANALOG-AUDIO]",
    },
];

/// The `kind` option of `test.capture` for a signal kind.
fn kind_id(kind: SignalKind) -> &'static str {
    match kind {
        SignalKind::DigitalVideo => "digital",
        SignalKind::AnalogVideo => "analog",
        SignalKind::RawVideo => "raw",
        SignalKind::DigitalAudio => "digital_audio",
        SignalKind::AnalogAudio => "analog_audio",
    }
}

fn capture_descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: CAPTURE_TYPE_ID,
        name: "Test Capture",
        category: Category::Utility,
        description: "Test-only sink: keeps every unit it receives for the test harness.",
        params: vec![
            ParamSpec {
                id: "kind",
                name: "Kind",
                description: "The signal kind it accepts.",
                group: "Capture",
                advanced: false,
                kind: ParamKind::Enum { options: KINDS },
                default: ParamValue::Enum("digital".into()),
                hints: ParamHints::default(),
            },
            ParamSpec {
                id: "slot",
                name: "Slot",
                description: "Where the units are kept.",
                group: "Capture",
                advanced: false,
                kind: ParamKind::Int {
                    min: 0,
                    max: i64::MAX,
                    unit: Unit::None,
                },
                default: ParamValue::Int(0),
                hints: ParamHints::default(),
            },
        ],
        presets: vec![],
        macros: Vec::new(),
        factory: |params: &Params| {
            Ok(Box::new(CaptureSink {
                kind: SignalKind::ALL
                    .into_iter()
                    .find(|k| kind_id(*k) == params.enum_id("kind"))
                    .expect("an option of KINDS"),
                slot: params.i64("slot"),
            }))
        },
    }
}

struct CaptureSink {
    kind: SignalKind,
    slot: i64,
}

impl Module for CaptureSink {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", self.kind)],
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
        lock().entry(self.slot).or_default().push(input);
        Ok(())
    }
}

fn lock() -> std::sync::MutexGuard<'static, BTreeMap<i64, Vec<Arc<Signal>>>> {
    // A panicking test elsewhere must not poison every later capture.
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}

// --- Sources and stages ----------------------------------------------------------------------

/// The pattern source a test drives a module with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source {
    /// `input.test_pattern` on a raster (an id from `DIGITAL_RASTERS`), Y'CbCr 4:4:4.
    Digital { raster: &'static str },
    /// `input.analog_test_pattern` (its `standard`, `form` and `system` option ids).
    Analog {
        standard: &'static str,
        form: &'static str,
        system: &'static str,
    },
}

impl Source {
    // Common analog sources: 525/625 composite and YPbPr.
    pub const NTSC: Source = Source::analog("525", "composite", "ntsc_m");
    pub const PAL: Source = Source::analog("625", "composite", "pal");
    pub const YPBPR_525: Source = Source::analog("525", "ypbpr", "ntsc_m");
    pub const YPBPR_625: Source = Source::analog("625", "ypbpr", "pal");

    pub const fn digital(raster: &'static str) -> Source {
        Source::Digital { raster }
    }

    pub const fn analog(
        standard: &'static str,
        form: &'static str,
        system: &'static str,
    ) -> Source {
        Source::Analog {
            standard,
            form,
            system,
        }
    }

    fn type_id(&self) -> &'static str {
        match self {
            Source::Digital { .. } => DIGITAL_TYPE_ID,
            Source::Analog { .. } => ANALOG_TYPE_ID,
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Source::Digital { .. } => "digital",
            Source::Analog { .. } => "analog",
        }
    }

    fn params(&self) -> Vec<(&'static str, ParamValue)> {
        let e = |s: &str| ParamValue::Enum(s.into());
        // One unit.
        let mut params = vec![("duration_s", ParamValue::Float(0.001))];
        match *self {
            Source::Digital { raster } => {
                params.extend([("raster", e(raster)), ("model", e("ycbcr"))]);
            }
            Source::Analog {
                standard,
                form,
                system,
            } => params.extend([
                ("standard", e(standard)),
                ("form", e(form)),
                ("system", e(system)),
            ]),
        }
        params
    }
}

/// The module under test: its type, an optional preset and parameter overrides.
#[derive(Debug, Clone, Copy)]
pub struct Stage<'a> {
    /// Module type id.
    pub module: &'a str,
    /// Preset applied before `params`.
    pub preset: Option<&'a str>,
    /// Parameter overrides, applied after the preset.
    pub params: &'a [(&'a str, ParamValue)],
}

/// What a module produced from a test pattern.
#[derive(Debug, Clone)]
pub struct Captured {
    pub units: Vec<Arc<Signal>>,
    /// The geometry the pattern was drawn on, for finding its parts.
    pub geometry: Geometry,
}

impl Captured {
    pub fn frames(&self) -> Vec<&Frame> {
        self.units
            .iter()
            .filter_map(|u| match &**u {
                Signal::DigitalVideo(f) => Some(f),
                _ => None,
            })
            .collect()
    }

    pub fn fields(&self) -> Vec<&AnalogField> {
        self.units
            .iter()
            .filter_map(|u| match &**u {
                Signal::AnalogVideo(f) => Some(f),
                _ => None,
            })
            .collect()
    }

    /// Eight full picture lines from the middle of each unit: plane or channel 0 for luma, 1 for
    /// chroma (Cb, Pb or S-Video C).
    pub fn lines(&self, channel: Channel) -> Vec<Line> {
        let index = match channel {
            Channel::Luma => 0,
            Channel::Chroma => 1,
        };
        let mut lines = Vec::new();
        for unit in &self.units {
            match &**unit {
                Signal::DigitalVideo(frame) => {
                    let h = frame.plane(index).height() as usize;
                    for k in 0..8 {
                        let row = h / 3 + k * h / 24;
                        lines.push(Line::from_frame(frame, index, row, self.geometry.width_us));
                    }
                }
                Signal::AnalogVideo(field) => {
                    let raster = Raster::new(*field.format()).expect("valid format");
                    let n = field.line_count();
                    for k in 0..8 {
                        let line = n / 3 + k * n / 24;
                        lines.push(Line::from_field_with(&raster, field, index, line));
                    }
                }
                Signal::RawVideo(_) => panic!("cannot measure a [RAW-VIDEO] stream"),
                Signal::DigitalAudio(_) | Signal::AnalogAudio(_) => {
                    panic!("audio has no picture lines: measure its blocks")
                }
            }
        }
        lines
    }
}

/// Runs `pattern` (parameter overrides of the source, such as `pattern=sweep`) from `source`
/// through `stage` (or straight to the sink) and returns what arrives. Panics on any error, with
/// the error: this is test code.
pub fn capture(
    registry: &Registry,
    source: Source,
    pattern: &[(&str, ParamValue)],
    stage: Option<&Stage>,
) -> Captured {
    let slot = NEXT_SLOT.fetch_add(1, Ordering::Relaxed);
    let mut graph = Graph::new();
    let mut source_params = source.params();
    source_params.extend(pattern.iter().map(|(k, v)| (*k, v.clone())));
    let params = registry
        .params_for(source.type_id(), None, &source_params)
        .unwrap_or_else(|e| panic!("pattern source: {e}"));
    let mut last = graph.add_node(source.type_id(), "Pattern", params);
    let mut kind = source.kind();
    if let Some(stage) = stage {
        let params = registry
            .params_for(stage.module, stage.preset, stage.params)
            .unwrap_or_else(|e| panic!("module under test: {e}"));
        let module = registry
            .instantiate(stage.module, &params)
            .unwrap_or_else(|e| panic!("module under test: {e}"));
        if let Some(port) = module.ports().outputs.first() {
            kind = kind_id(port.kind);
        }
        let node = graph.add_node(stage.module, "Module", params);
        graph.connect(last, 0, node, 0).expect("nodes exist");
        last = node;
    }
    let sink_params = registry
        .params_for(
            CAPTURE_TYPE_ID,
            None,
            &[
                ("kind", ParamValue::Enum(kind.into())),
                ("slot", ParamValue::Int(slot)),
            ],
        )
        .expect("register the test modules (mrvs_measure::test_registry)");
    let sink = graph.add_node(CAPTURE_TYPE_ID, "Capture", sink_params);
    graph.connect(last, 0, sink, 0).expect("nodes exist");
    let pipeline = graph
        .build(registry)
        .unwrap_or_else(|e| panic!("building the test pipeline: {e}"));
    let options = RunOptions {
        mode: ExecMode::Sequential,
        threads: 1,
        ..RunOptions::default()
    };
    let result = pipeline.run(&options);
    let units = lock().remove(&slot).unwrap_or_default();
    if let Err(e) = result {
        panic!("running the test pipeline: {e}");
    }
    assert!(!units.is_empty(), "the module produced nothing");
    let geometry = match (&*units[0], source) {
        (Signal::AnalogVideo(field), _) => {
            analog_geometry(&Raster::new(*field.format()).expect("valid format"))
        }
        (_, Source::Digital { raster }) => DigitalRaster::find(raster)
            .expect("a known raster")
            .geometry(),
        (Signal::DigitalVideo(frame), Source::Analog { .. }) => {
            mrvs_video::adc::geometry(frame.format())
        }
        (Signal::RawVideo(_), Source::Analog { .. }) => {
            panic!("cannot measure a [RAW-VIDEO] stream")
        }
        (Signal::DigitalAudio(_) | Signal::AnalogAudio(_), Source::Analog { .. }) => {
            panic!("capture measures pictures: capture audio with capture_graph or capture_port")
        }
    };
    Captured { units, geometry }
}

/// What [`capture_graph`] collected.
#[derive(Debug, Clone)]
pub struct GraphCapture {
    pub units: Vec<Arc<Signal>>,
    /// What the sources said they would produce (`expected_units`), if they all knew.
    pub expected: Option<u64>,
}

impl GraphCapture {
    /// The `[DIGITAL-AUDIO]` blocks captured, in order.
    pub fn digital_audio(&self) -> Vec<&AudioBlock<DigitalAudioFormat>> {
        self.units
            .iter()
            .filter_map(|u| match &**u {
                Signal::DigitalAudio(b) => Some(b),
                _ => None,
            })
            .collect()
    }

    /// The `[ANALOG-AUDIO]` blocks captured, in order.
    pub fn analog_audio(&self) -> Vec<&AudioBlock<AnalogAudioFormat>> {
        self.units
            .iter()
            .filter_map(|u| match &**u {
                Signal::AnalogAudio(b) => Some(b),
                _ => None,
            })
            .collect()
    }
}

/// Connects a `test.capture` sink for `kind` to output 0 of `node` in `graph`, runs it
/// sequentially (with `range`, as `mrvs render --range` would) and returns what arrived. For
/// testing source modules that read files. Panics on any error.
pub fn capture_graph(
    registry: &Registry,
    graph: Graph,
    node: NodeId,
    kind: SignalKind,
    range: Option<TimeRange>,
) -> GraphCapture {
    capture_port(registry, graph, node, 0, kind, range)
}

/// [`capture_graph`] from output `port` of `node` (a format module's `[RAW-VIDEO]` output,
/// say).
pub fn capture_port(
    registry: &Registry,
    mut graph: Graph,
    node: NodeId,
    port: usize,
    kind: SignalKind,
    range: Option<TimeRange>,
) -> GraphCapture {
    let slot = NEXT_SLOT.fetch_add(1, Ordering::Relaxed);
    let kind_id = kind_id(kind);
    let sink_params = registry
        .params_for(
            CAPTURE_TYPE_ID,
            None,
            &[
                ("kind", ParamValue::Enum(kind_id.into())),
                ("slot", ParamValue::Int(slot)),
            ],
        )
        .expect("register the test modules (mrvs_measure::register_test_modules)");
    let sink = graph.add_node(CAPTURE_TYPE_ID, "Capture", sink_params);
    graph.connect(node, port, sink, 0).expect("nodes exist");
    let pipeline = graph
        .build_with(
            registry,
            &BuildOptions {
                range,
                ..BuildOptions::default()
            },
        )
        .unwrap_or_else(|e| panic!("building the test pipeline: {e}"));
    let expected = Arc::new(Mutex::new(None));
    let seen = Arc::clone(&expected);
    let options = RunOptions {
        mode: ExecMode::Sequential,
        threads: 1,
        progress: Some(Arc::new(move |p: Progress| {
            *seen.lock().unwrap_or_else(|e| e.into_inner()) = p.source_total;
        })),
        ..RunOptions::default()
    };
    let result = pipeline.run(&options);
    let units = lock().remove(&slot).unwrap_or_default();
    if let Err(e) = result {
        panic!("running the test pipeline: {e}");
    }
    let expected = *expected.lock().unwrap_or_else(|e| e.into_inner());
    GraphCapture { units, expected }
}

// --- assert_response -------------------------------------------------------------------------

/// The test signal of a [`ResponseTest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stimulus {
    /// A linear sweep: any frequency up to 6 MHz (SD) or 30 MHz (HD), for responses that change
    /// by up to about 10 dB/MHz.
    #[default]
    Sweep,
    /// The multiburst: only its packet frequencies, but accurate on steep slopes. Luma is
    /// relative to the flag, chroma to the packets' nominal amplitude.
    Multiburst,
}

/// A frequency-response test: a sweep or multiburst from `source` through a module, measured at
/// each expected frequency.
#[derive(Debug, Clone, Copy)]
pub struct ResponseTest<'a> {
    /// The module under test.
    pub stage: Stage<'a>,
    /// The pattern source feeding it.
    pub source: Source,
    pub stimulus: Stimulus,
    /// Luma (Y, CVBS) or chroma (Cb, Pb; component and digital only).
    pub channel: Channel,
    /// `(MHz, dB)`. For the multiburst, each frequency must be one of its packets'.
    pub expected: &'a [(f64, f64)],
    /// Largest accepted |measured − expected|, dB.
    pub tolerance_db: f64,
}

/// One row of a response check.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResponsePoint {
    pub mhz: f64,
    pub expected_db: f64,
    pub measured_db: f64,
}

/// Measures the response a [`ResponseTest`] asks about.
pub fn measure_response(registry: &Registry, test: &ResponseTest) -> Vec<ResponsePoint> {
    let pattern = match (test.stimulus, test.channel) {
        (Stimulus::Sweep, Channel::Luma) => "sweep",
        (Stimulus::Sweep, Channel::Chroma) => "chroma_sweep",
        (Stimulus::Multiburst, Channel::Luma) => "multiburst",
        (Stimulus::Multiburst, Channel::Chroma) => "chroma_multiburst",
    };
    let captured = capture(
        registry,
        test.source,
        &[("pattern", ParamValue::Enum(pattern.into()))],
        Some(&test.stage),
    );
    let g = captured.geometry;
    let lines = captured.lines(test.channel);
    let freqs: Vec<f64> = test.expected.iter().map(|p| p.0).collect();
    let measured = match test.stimulus {
        Stimulus::Sweep => {
            sweep_response(&g, test.channel, g.family.sweep_max_mhz(), &lines, &freqs)
        }
        Stimulus::Multiburst => {
            let packets = multiburst_response(&g, test.channel, &lines);
            freqs
                .iter()
                .map(|&f| {
                    *packets
                        .iter()
                        .find(|p| (p.0 - f).abs() < 1e-3)
                        .unwrap_or_else(|| {
                            let have: Vec<f64> = packets.iter().map(|p| p.0).collect();
                            panic!("the multiburst has no {f} MHz packet (it has {have:?} MHz)")
                        })
                })
                .collect()
        }
    };
    test.expected
        .iter()
        .zip(measured)
        .map(|(&(mhz, expected_db), (_, measured_db))| ResponsePoint {
            mhz,
            expected_db,
            measured_db,
        })
        .collect()
}

/// Checks a module's frequency response; panics with a table if any point is outside the
/// tolerance.
pub fn assert_response(registry: &Registry, test: &ResponseTest) {
    let points = measure_response(registry, test);
    let failed = points
        .iter()
        .filter(|p| (p.measured_db - p.expected_db).abs() > test.tolerance_db)
        .count();
    if failed > 0 {
        panic!(
            "{}: {failed} of {} response points off by more than ±{} dB\n{}",
            test.stage.module,
            points.len(),
            test.tolerance_db,
            response_table(&points, test.tolerance_db)
        );
    }
}

/// The measured-vs-expected table `assert_response` prints.
pub fn response_table(points: &[ResponsePoint], tolerance_db: f64) -> String {
    let mut s = String::from("      MHz   expected dB   measured dB     error\n");
    for p in points {
        let err = p.measured_db - p.expected_db;
        let mark = if err.abs() > tolerance_db {
            "  ✗"
        } else {
            ""
        };
        let _ = writeln!(
            s,
            "{:>9.3} {:>13.2} {:>13.2} {:>+9.2}{mark}",
            p.mhz, p.expected_db, p.measured_db, err
        );
    }
    s
}
