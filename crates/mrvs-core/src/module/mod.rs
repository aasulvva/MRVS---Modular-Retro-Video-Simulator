//! The module framework: the [`Module`] trait, typed ports, parameters ([`params`]) and the module
//! [`registry`].
//!
//! # How a module runs
//! A module is a stateful stream processor. The executor calls:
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
//! same output.

pub mod hints;
pub mod history;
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
}

impl PortSpec {
    pub const fn new(name: &'static str, kind: SignalKind) -> Self {
        PortSpec { name, kind }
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
}

/// Render-wide settings every module sees before it is configured.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Setup {
    /// Sources render only this part of their input (`mrvs render --range`).
    pub range: Option<TimeRange>,
    /// The input-role path parameters of the pipeline's source nodes, in node id order (empty
    /// paths left out). An output can pass the first input's audio through without a parameter
    /// of its own pointing at the file.
    pub inputs: Vec<PathBuf>,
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

    /// Called once before running with the negotiated input formats (one per input port, in
    /// order). Returns the output formats (one per output port, in order).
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
}
