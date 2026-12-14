//! The module framework: the [`Module`] trait, typed ports, parameters ([`params`]) and the module
//! [`registry`].
//!
//! # How a module runs
//! A module is a stateful stream processor. The executor calls:
//! 0. [`Module::setup`] and [`Module::connect`] once, with the render's settings and which of its
//!    ports are connected (an output may be left unconnected, its units dropped; an input only
//!    if its port is [optional](PortSpec::optional), and it then never delivers a unit).
//! 1. [`Module::configure`] once, with the negotiated formats of its inputs; it returns the
//!    formats of its outputs.
//! 2. [`Module::generate`] repeatedly (sources only) until it returns [`Flow::Done`], or
//!    [`Module::process`] for each unit arriving on an input port.
//! 3. [`Module::finish`] once, after every input has ended, to flush anything held back.
//!
//! Each call can emit any number of units through [`Outputs`]: a DAC emits two fields per frame,
//! and a module that needs the next field (a 3D comb, DV concealment) emits each unit one call
//! late, keeping its own history with [`History`].
//!
//! # Determinism
//! A module's output may depend on the order of units *within* each input port, but never on the
//! order in which units arrive *across* ports. Under that rule every executor mode produces the
//! same output. A module that needs two inputs in lock-step (video and its audio) pairs them in
//! order with [`pair`].

pub mod hints;
pub mod history;
pub mod macros;
pub mod pair;
pub mod params;
pub mod registry;
pub mod seed;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use thiserror::Error;

use crate::graph::NodeId;
use crate::signal::{Signal, SignalFormat, SignalKind};

pub use hints::{ParamHints, Special, When, hint};
pub use history::History;
pub use macros::{LEVELS, Level, Macro, levels, row};
pub use pair::{AvPair, AvUnits, Lockstep, check_av_formats};
pub use params::{
    EnumOption, ParamError, ParamKind, ParamSpec, ParamValue, Params, PathRole, Preset, Unit,
};
pub use registry::{ModuleDescriptor, Registry, RegistryError};
pub use seed::{Rng, Seeder};

/// Where a module type appears in the palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Category {
    Input,
    Signal,
    /// Between signal types: A2A, ADC and DAC.
    Converter,
    Camera,
    Format,
    Output,
    Utility,
}

/// One input or output port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortSpec {
    pub name: &'static str,
    pub kind: SignalKind,
    /// An input that may be left unconnected (outputs always may be). The module learns which
    /// inputs are connected from [`Module::connect`], and gets formats only for those.
    pub optional: bool,
}

impl PortSpec {
    pub const fn new(name: &'static str, kind: SignalKind) -> Self {
        PortSpec {
            name,
            kind,
            optional: false,
        }
    }

    /// An input port that may be left unconnected.
    pub const fn optional(name: &'static str, kind: SignalKind) -> Self {
        PortSpec {
            name,
            kind,
            optional: true,
        }
    }
}

/// The ports of a module instance. A module with no inputs is a source; with no outputs, a sink.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ports {
    pub inputs: Vec<PortSpec>,
    pub outputs: Vec<PortSpec>,
}

/// Whether a source has more to produce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Done,
}

/// Errors a module can return.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum ModuleError {
    /// The input formats are not ones this module accepts.
    #[error("unsupported input: {0}")]
    InvalidInput(String),
    /// A format could not be produced or validated.
    #[error(transparent)]
    Format(#[from] crate::CoreError),
    /// Anything else (I/O, codec failures, …).
    #[error("{0}")]
    Other(String),
}

/// Shared flag that stops a run. Cloning gives another handle to the same flag.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// What a module knows about where it runs.
#[derive(Debug, Clone)]
pub struct Context {
    /// The node's stable id in its graph.
    pub id: NodeId,
    /// Position of the node in the pipeline's run order (not stable across edits; use `id`).
    pub node: usize,
    /// The node's label, for messages.
    pub label: String,
    /// Long-running modules can check this between lines.
    pub cancel: CancelToken,
    /// Makes this node's random generators. All randomness must come from here.
    pub seeder: Seeder,
}

/// Collects the units a module emits during one call.
#[derive(Debug, Default)]
pub struct Outputs {
    pub(crate) units: Vec<(usize, Arc<Signal>)>,
}

impl Outputs {
    /// Emits `signal` on output port `port`.
    pub fn push(&mut self, port: usize, signal: Signal) {
        self.units.push((port, Arc::new(signal)));
    }

    /// Emits an already shared unit (for example passing an input through unchanged).
    pub fn push_shared(&mut self, port: usize, signal: Arc<Signal>) {
        self.units.push((port, signal));
    }

    /// Takes what has been emitted so far, with its ports, in order (for driving a module
    /// outside a graph, as a test does).
    pub fn take(&mut self) -> Vec<(usize, Arc<Signal>)> {
        std::mem::take(&mut self.units)
    }
}

/// A span of the source material to render, in seconds from the start of the input.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TimeRange {
    pub start: f64,
    /// Exclusive end; `None` runs to the end of the input.
    pub end: Option<f64>,
}

impl TimeRange {
    /// Whether a frame starting at `t` seconds is inside the range.
    pub fn contains(&self, t: f64) -> bool {
        t >= self.start && self.end.is_none_or(|end| t < end)
    }

    /// The first unit (frame or field) at `rate` units per second, counted from the start of the
    /// input, that starts at or after `start`. Unit `k` starts at `k / rate`; a start given in
    /// rounded seconds (0.033 for frame 1 at 29.97) still finds its frame.
    pub fn first_unit(&self, rate: crate::Rational) -> u64 {
        Self::unit_at(self.start, rate)
    }

    /// [`TimeRange::first_unit`] for the end: the first unit past the range, if it has an end.
    pub fn end_unit(&self, rate: crate::Rational) -> Option<u64> {
        self.end.map(|end| Self::unit_at(end, rate))
    }

    fn unit_at(t: f64, rate: crate::Rational) -> u64 {
        (t * rate.to_f64() - 1e-6).ceil().max(0.0) as u64
    }
}

/// How carefully to simulate: a render is always [`Quality::Full`]; a preview can trade
/// fidelity for speed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Quality {
    #[default]
    Full,
    /// Analog signals whose sample rate is left on `auto`, and the RF of the tape formats, run at
    /// half the rate (2 × 13.5 MHz instead of 4 ×): about twice as fast, and close to a full
    /// render, but not identical to one.
    Fast,
}

impl Quality {
    /// The sample-rate multiplier to use where `full` is the one a full-quality render picks
    /// on its own (an `auto` rate): `full` itself, or half of it (at least 1) when fast.
    pub fn multiplier(self, full: u32) -> u32 {
        match self {
            Quality::Full => full,
            Quality::Fast => (full / 2).max(1),
        }
    }
}

/// Render-wide settings every module sees before it is configured.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Setup {
    /// Sources render only this part of their input (`mrvs render --range`).
    pub range: Option<TimeRange>,
    /// Modules with a choice of internal rate honour it; everything else ignores it.
    pub quality: Quality,
    /// The input-role path parameters of the pipeline's source nodes, in node id order (empty
    /// paths left out). An output can pass the first input's audio through without a parameter
    /// of its own pointing at the file.
    pub inputs: Vec<PathBuf>,
}

/// Which of a node's ports have connections, in port order ([`Module::connect`]). An output may
/// have none (its units go nowhere); a preview's tap counts as a connection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Connections {
    pub inputs: Vec<bool>,
    pub outputs: Vec<bool>,
}

impl Connections {
    /// Whether input `port` has a connection (only an optional input may lack one).
    pub fn input(&self, port: usize) -> bool {
        self.inputs.get(port).copied().unwrap_or(false)
    }

    /// Whether output `port` goes anywhere.
    pub fn output(&self, port: usize) -> bool {
        self.outputs.get(port).copied().unwrap_or(false)
    }
}

/// A processing node. See the [module-level docs](self) for the calling sequence.
pub trait Module: Send {
    /// The module's input and output ports.
    fn ports(&self) -> Ports;

    /// Called once, before [`Module::configure`], with render-wide settings. The default ignores
    /// them.
    fn setup(&mut self, setup: &Setup) {
        let _ = setup;
    }

    /// Called once, after [`Module::setup`] and before [`Module::configure`], with which ports
    /// are connected, so a module can skip work for an output nobody takes (a source's audio)
    /// and knows which optional inputs it will get.
    /// The default ignores it.
    fn connect(&mut self, connections: &Connections) {
        let _ = connections;
    }

    /// Called once before running with the negotiated input formats (one per connected input
    /// port, in port order: an unconnected optional input has none). Returns the output formats
    /// (one per output port, in order).
    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError>;

    /// Handles one unit arriving on input `port`. Modules that modify the signal in place can
    /// take ownership with `Arc::unwrap_or_clone`, which only copies if the unit is shared.
    fn process(
        &mut self,
        port: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        let _ = (port, input, out, ctx);
        Err(ModuleError::Other("this module has no inputs".into()))
    }

    /// Sources only: produces the next unit(s).
    fn generate(&mut self, out: &mut Outputs, ctx: &Context) -> Result<Flow, ModuleError> {
        let _ = (out, ctx);
        Err(ModuleError::Other("this module is not a source".into()))
    }

    /// Called once after every input has ended (for sources: after [`Flow::Done`]), to emit
    /// anything still held back.
    fn finish(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        let _ = (out, ctx);
        Ok(())
    }

    /// Called after [`Module::finish`], again and again until it returns [`Flow::Done`], when
    /// there is room downstream: for modules with a lot still to emit at the end (a two-pass
    /// encoder's whole second pass), so it streams instead of sitting in one [`Outputs`].
    fn drain(&mut self, out: &mut Outputs, ctx: &Context) -> Result<Flow, ModuleError> {
        let _ = (out, ctx);
        Ok(Flow::Done)
    }

    /// Sources: how many units they will produce, if known (for progress).
    fn expected_units(&self) -> Option<u64> {
        None
    }

    /// Sinks: the files they will create when run, known once configured (none by default), so
    /// a front end can check them before anything is written and remove them after a failed
    /// run. Configuring must not create them.
    fn output_files(&self) -> Vec<PathBuf> {
        Vec::new()
    }

    /// What the user should know about how the module will process its input, known once
    /// configured: conversions it makes that the parameters didn't spell out (chroma resampled
    /// because the chosen profile can't store it, say). None by default. The GUI shows them as
    /// warnings on the node; `mrvs render` prints them.
    fn notices(&self) -> Vec<String> {
        Vec::new()
    }

    /// Levels its audio ports can't pass cleanly, known once configured (none by default): a
    /// tape track's maximum output level at the deck's input and output, say. Level meters
    /// mark them beside full scale.
    fn audio_limits(&self) -> Vec<AudioLimit> {
        Vec::new()
    }
}

/// One of a module's ports, by side and index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PortRef {
    Input(usize),
    Output(usize),
}

/// A level an audio port can't pass cleanly ([`Module::audio_limits`]).
#[derive(Debug, Clone, PartialEq)]
pub struct AudioLimit {
    pub port: PortRef,
    /// The peak of a sine at the limit, in the port's own sample units: volts for
    /// `[ANALOG-AUDIO]`, full scale 1.0 for `[DIGITAL-AUDIO]`.
    pub peak: f64,
    /// What the limit is, for a meter's tooltip and a report: `VHS linear MOL at this record level`.
    pub name: String,
}
