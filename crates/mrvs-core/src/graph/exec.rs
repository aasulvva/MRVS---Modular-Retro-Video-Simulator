//! Running a [`Pipeline`].
//!
//! Two modes share the same module calls and give identical output (see the determinism rule in
//! [`crate::module`]):
//! - [`ExecMode::Sequential`]: one thread steps every node in topological order. Simple and
//!   predictable; used for previews.
//! - [`ExecMode::Pipelined`]: one thread per node, connected by bounded channels, so the stages
//!   of the pipeline overlap.
//!
//! In both modes module calls run inside a rayon pool of `threads` threads, which modules use for
//! line-parallel work. Memory stays bounded: a node only runs when its outputs have room.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Select, Sender, bounded};
use thiserror::Error;

use super::{NodeId, Pipeline, PipelineEdge, PipelineNode};
use crate::module::{Context, Flow, ModuleError, Outputs, Seeder};
use crate::signal::Signal;

pub use crate::module::CancelToken;

/// How to schedule the nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExecMode {
    /// All nodes stepped on one thread.
    Sequential,
    /// One thread per node.
    #[default]
    Pipelined,
}

/// Progress of a run, counted in video units (frames, fields, packets): audio blocks travel
/// alongside them and aren't counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    /// Video units produced by the sources so far.
    pub source_units: u64,
    /// Units the sources will produce in total, if every source knows.
    pub source_total: Option<u64>,
    /// Video units consumed by the sinks so far.
    pub sink_units: u64,
}

/// Progress callback; called from the threads that produce or consume units.
pub type ProgressFn = Arc<dyn Fn(Progress) + Send + Sync>;

/// Options for [`Pipeline::run`].
#[derive(Clone)]
pub struct RunOptions {
    pub mode: ExecMode,
    /// Threads in the pool modules use for line-parallel work (at least 1).
    pub threads: usize,
    /// Units buffered per connection.
    pub queue_capacity: usize,
    pub cancel: CancelToken,
    pub progress: Option<ProgressFn>,
    /// Where to keep each node's cost, for a front end to read while the run goes on.
    pub stats: Option<Arc<RunStats>>,
}

impl Default for RunOptions {
    fn default() -> Self {
        RunOptions {
            mode: ExecMode::default(),
            threads: std::thread::available_parallelism().map_or(1, |n| n.get()),
            queue_capacity: 2,
            cancel: CancelToken::new(),
            progress: None,
            stats: None,
        }
    }
}

/// What one node has cost so far in a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeCost {
    pub node: NodeId,
    pub label: String,
    /// The module type (`format.vhs`); empty for nodes a front end added, such as preview taps.
    pub type_id: String,
    /// Wall time spent inside the module's calls, its line-parallel work included.
    pub busy: Duration,
    pub calls: u64,
    /// Units it was given (none for a source).
    pub units_in: u64,
    /// Units it emitted.
    pub units_out: u64,
}

impl NodeCost {
    /// Busy time per unit handled: per unit emitted for a source, per unit received otherwise.
    pub fn per_unit(&self) -> Option<Duration> {
        let units = if self.units_in > 0 {
            self.units_in
        } else {
            self.units_out
        };
        (units > 0).then(|| self.busy / units.min(u32::MAX as u64) as u32)
    }
}

/// Each node's cost in a run ([`RunOptions::stats`]), in run order. One `RunStats` serves one
/// run: [`Pipeline::run`] resets it when it starts.
///
/// The nodes' calls overlap in pipelined mode, so the busy times add up to more than the run's
/// wall time; the busiest node is the one that limits how fast the run goes.
#[derive(Debug, Default)]
pub struct RunStats {
    nodes: Mutex<Vec<NodeCost>>,
}

impl RunStats {
    pub fn new() -> Self {
        Self::default()
    }

    /// A copy of every node's cost so far, in run order (empty before the run starts).
    pub fn snapshot(&self) -> Vec<NodeCost> {
        self.lock().clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<NodeCost>> {
        self.nodes.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn start(&self, nodes: &[PipelineNode]) {
        *self.lock() = nodes
            .iter()
            .map(|n| NodeCost {
                node: n.id,
                label: n.label.clone(),
                type_id: n.type_id.clone(),
                busy: Duration::ZERO,
                calls: 0,
                units_in: 0,
                units_out: 0,
            })
            .collect();
    }

    fn add(&self, index: usize, busy: Duration, units_in: u64, units_out: u64) {
        if let Some(cost) = self.lock().get_mut(index) {
            cost.busy += busy;
            cost.calls += 1;
            cost.units_in += units_in;
            cost.units_out += units_out;
        }
    }
}

/// The node that cost the most, and its share of all the nodes' busy time (0 to 1).
pub fn bottleneck(costs: &[NodeCost]) -> Option<(&NodeCost, f64)> {
    let total: Duration = costs.iter().map(|c| c.busy).sum();
    let top = costs.iter().max_by_key(|c| c.busy)?;
    (total > Duration::ZERO).then_some((top, top.busy.as_secs_f64() / total.as_secs_f64()))
}

/// Errors from running a pipeline.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum RunError {
    #[error("cancelled")]
    Cancelled,
    #[error("\"{label}\": {source}")]
    Module {
        label: String,
        #[source]
        source: ModuleError,
    },
    #[error("\"{label}\" panicked: {message}")]
    Panic { label: String, message: String },
    #[error("\"{label}\" emitted a unit on output {port}, which does not exist")]
    BadPort { label: String, port: usize },
    #[error(
        "\"{label}\" emitted a unit on output {port} that does not match its configured format"
    )]
    FormatMismatch { label: String, port: usize },
    #[error("the pipeline stalled: {0}")]
    Deadlock(String),
    #[error("could not start the thread pool: {0}")]
    ThreadPool(String),
}

/// Summary of a finished run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunReport {
    pub source_units: u64,
    pub sink_units: u64,
}

impl Pipeline {
    /// Runs the pipeline to completion (or until cancelled or an error occurs).
    pub fn run(self, options: &RunOptions) -> Result<RunReport, RunError> {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(options.threads.max(1))
            .thread_name(|i| format!("mrvs-worker-{i}"))
            .build()
            .map_err(|e| RunError::ThreadPool(e.to_string()))?;
        let total = self
            .nodes
            .iter()
            .filter(|n| n.ports.inputs.is_empty())
            .map(|n| n.module.expected_units())
            .sum::<Option<u64>>();
        if let Some(stats) = &options.stats {
            stats.start(&self.nodes);
        }
        let shared = Shared {
            stats: options.stats.clone(),
            seed: self.seed,
            user_cancel: options.cancel.clone(),
            cancel: CancelToken::new(),
            progress: options.progress.clone(),
            source_total: total,
            source_units: AtomicU64::new(0),
            sink_units: AtomicU64::new(0),
            pool,
        };
        let Pipeline {
            mut nodes, edges, ..
        } = self;
        match options.mode {
            ExecMode::Sequential => run_sequential(&mut nodes, &edges, options, &shared)?,
            ExecMode::Pipelined => run_pipelined(&mut nodes, &edges, options, &shared)?,
        }
        Ok(RunReport {
            source_units: shared.source_units.load(Ordering::SeqCst),
            sink_units: shared.sink_units.load(Ordering::SeqCst),
        })
    }
}

/// State shared by every node during a run.
struct Shared {
    stats: Option<Arc<RunStats>>,
    seed: u64,
    user_cancel: CancelToken,
    /// Internal stop flag: set by the user's token or by the first error.
    cancel: CancelToken,
    progress: Option<ProgressFn>,
    source_total: Option<u64>,
    source_units: AtomicU64,
    sink_units: AtomicU64,
    pool: rayon::ThreadPool,
}

impl Shared {
    fn stopped(&self) -> bool {
        if self.user_cancel.is_cancelled() {
            self.cancel.cancel();
        }
        self.cancel.is_cancelled()
    }

    fn report(&self, source: u64, sink: u64) {
        let source_units = self.source_units.fetch_add(source, Ordering::SeqCst) + source;
        let sink_units = self.sink_units.fetch_add(sink, Ordering::SeqCst) + sink;
        if let Some(progress) = &self.progress {
            progress(Progress {
                source_units,
                source_total: self.source_total,
                sink_units,
            });
        }
    }
}

/// Units a module emitted in one call: (output port, unit).
type Emitted = Vec<(usize, Arc<Signal>)>;

/// The ways a node is driven.
enum Call {
    Generate,
    Process(usize, Arc<Signal>),
    Finish,
    Drain,
}

/// Calls a module inside the pool, turning panics into errors. Returns the emitted units and,
/// for `Generate` and `Drain`, whether the node is done.
fn call(
    node: &mut PipelineNode,
    ctx: &Context,
    shared: &Shared,
    what: Call,
) -> Result<(Emitted, bool), RunError> {
    let mut out = Outputs::default();
    let module = &mut node.module;
    let units_in = u64::from(matches!(what, Call::Process(..)));
    let started = Instant::now();
    let result = shared.pool.install(|| {
        catch_unwind(AssertUnwindSafe(|| match what {
            Call::Generate => module
                .generate(&mut out, ctx)
                .map(|flow| flow == Flow::Done),
            Call::Process(port, signal) => {
                module.process(port, signal, &mut out, ctx).map(|()| false)
            }
            Call::Finish => module.finish(&mut out, ctx).map(|()| false),
            Call::Drain => module.drain(&mut out, ctx).map(|flow| flow == Flow::Done),
        }))
    });
    if let Some(stats) = &shared.stats {
        stats.add(
            ctx.node,
            started.elapsed(),
            units_in,
            out.units.len() as u64,
        );
    }
    let done = match result {
        Ok(Ok(done)) => done,
        Ok(Err(source)) => {
            return Err(RunError::Module {
                label: node.label.clone(),
                source,
            });
        }
        Err(panic) => {
            let message = panic
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".into());
            return Err(RunError::Panic {
                label: node.label.clone(),
                message,
            });
        }
    };
    for (port, signal) in &out.units {
        let Some(expected) = node.output_formats.get(*port) else {
            return Err(RunError::BadPort {
                label: node.label.clone(),
                port: *port,
            });
        };
        let matches = match signal.format() {
            Some(format) => &format == expected,
            None => signal.kind() == expected.kind(),
        };
        if !matches {
            return Err(RunError::FormatMismatch {
                label: node.label.clone(),
                port: *port,
            });
        }
    }
    Ok((out.units, done))
}

fn context(node: &PipelineNode, index: usize, shared: &Shared) -> Context {
    Context {
        id: node.id,
        node: index,
        label: node.label.clone(),
        cancel: shared.cancel.clone(),
        seeder: Seeder::new(shared.seed, node.id),
    }
}

// ----------------------------------------------------------------------------------------------
// Sequential

fn run_sequential(
    nodes: &mut [PipelineNode],
    edges: &[PipelineEdge],
    options: &RunOptions,
    shared: &Shared,
) -> Result<(), RunError> {
    let capacity = options.queue_capacity.max(1);
    let mut queues: Vec<VecDeque<Arc<Signal>>> = vec![VecDeque::new(); edges.len()];
    // An edge is closed once its producer has finished.
    let mut closed = vec![false; edges.len()];
    let mut done = vec![false; nodes.len()];
    // Finished, and being drained.
    let mut draining = vec![false; nodes.len()];
    let contexts: Vec<Context> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| context(n, i, shared))
        .collect();

    loop {
        if shared.stopped() {
            return Err(RunError::Cancelled);
        }
        let mut progressed = false;
        for i in 0..nodes.len() {
            if done[i] {
                continue;
            }
            let out_edges: Vec<usize> = nodes[i].output_edges.iter().flatten().copied().collect();
            let has_room = |queues: &[VecDeque<Arc<Signal>>]| {
                out_edges.iter().all(|&e| queues[e].len() < capacity)
            };
            let is_source = nodes[i].ports.inputs.is_empty();
            let mut finished = false;
            if draining[i] {
                if has_room(&queues) {
                    let (units, drained) = call(&mut nodes[i], &contexts[i], shared, Call::Drain)?;
                    deliver(&nodes[i], units, &mut queues);
                    progressed = true;
                    if drained {
                        for &e in nodes[i].output_edges.iter().flatten() {
                            closed[e] = true;
                        }
                        done[i] = true;
                    }
                }
                continue;
            }
            if is_source {
                if has_room(&queues) {
                    let (units, source_done) =
                        call(&mut nodes[i], &contexts[i], shared, Call::Generate)?;
                    shared.report(video_units(&units), 0);
                    deliver(&nodes[i], units, &mut queues);
                    progressed = true;
                    finished = source_done;
                }
            } else {
                for port in 0..nodes[i].input_edges.len() {
                    let Some(e) = nodes[i].input_edges[port] else {
                        continue;
                    };
                    if !has_room(&queues) {
                        break;
                    }
                    if let Some(signal) = queues[e].pop_front() {
                        let video = !signal.kind().is_audio();
                        let (units, _) = call(
                            &mut nodes[i],
                            &contexts[i],
                            shared,
                            Call::Process(port, signal),
                        )?;
                        deliver(&nodes[i], units, &mut queues);
                        if nodes[i].ports.outputs.is_empty() && video {
                            shared.report(0, 1);
                        }
                        progressed = true;
                    }
                }
                finished = nodes[i]
                    .input_edges
                    .iter()
                    .flatten()
                    .all(|&e| closed[e] && queues[e].is_empty());
            }
            if finished {
                let (units, _) = call(&mut nodes[i], &contexts[i], shared, Call::Finish)?;
                deliver(&nodes[i], units, &mut queues);
                draining[i] = true;
                progressed = true;
            }
        }
        if done.iter().all(|d| *d) {
            return Ok(());
        }
        if !progressed {
            let waiting: Vec<&str> = nodes
                .iter()
                .zip(&done)
                .filter(|(_, d)| !**d)
                .map(|(n, _)| n.label.as_str())
                .collect();
            return Err(RunError::Deadlock(format!(
                "waiting: {}",
                waiting.join(", ")
            )));
        }
    }
}

/// How many of `units` count for [`Progress`].
fn video_units(units: &Emitted) -> u64 {
    units.iter().filter(|(_, u)| !u.kind().is_audio()).count() as u64
}

fn deliver(node: &PipelineNode, units: Emitted, queues: &mut [VecDeque<Arc<Signal>>]) {
    for (port, signal) in units {
        for &e in &node.output_edges[port] {
            queues[e].push_back(Arc::clone(&signal));
        }
    }
}

// ----------------------------------------------------------------------------------------------
// Pipelined

/// How often blocked threads wake up to check for cancellation.
const POLL: Duration = Duration::from_millis(20);

fn run_pipelined(
    nodes: &mut [PipelineNode],
    edges: &[PipelineEdge],
    options: &RunOptions,
    shared: &Shared,
) -> Result<(), RunError> {
    let capacity = options.queue_capacity.max(1);
    let mut senders: Vec<Option<Sender<Arc<Signal>>>> = Vec::with_capacity(edges.len());
    let mut receivers: Vec<Option<Receiver<Arc<Signal>>>> = Vec::with_capacity(edges.len());
    for _ in edges {
        let (tx, rx) = bounded(capacity);
        senders.push(Some(tx));
        receivers.push(Some(rx));
    }
    let first_error: Mutex<Option<RunError>> = Mutex::new(None);

    std::thread::scope(|scope| {
        for (i, node) in nodes.iter_mut().enumerate() {
            let outputs: Vec<Vec<Sender<Arc<Signal>>>> = node
                .output_edges
                .iter()
                .map(|es| {
                    es.iter()
                        .map(|&e| senders[e].take().expect("one producer per edge"))
                        .collect()
                })
                .collect();
            let inputs: Vec<Option<Receiver<Arc<Signal>>>> = node
                .input_edges
                .iter()
                .map(|e| e.map(|e| receivers[e].take().expect("one consumer per edge")))
                .collect();
            let first_error = &first_error;
            std::thread::Builder::new()
                .name(format!("mrvs-node-{i}"))
                .spawn_scoped(scope, move || {
                    let ctx = context(node, i, shared);
                    if let Err(error) = drive_node(node, &ctx, shared, inputs, outputs) {
                        shared.cancel.cancel();
                        let mut slot = first_error.lock().unwrap_or_else(|p| p.into_inner());
                        // Keep the first real error; `Cancelled` only if nothing else happened.
                        if slot.is_none() || matches!(*slot, Some(RunError::Cancelled)) {
                            *slot = Some(error);
                        }
                    }
                })
                .expect("spawning a node thread");
        }
    });

    match first_error.into_inner().unwrap_or_else(|p| p.into_inner()) {
        Some(error) => Err(error),
        None if shared.stopped() => Err(RunError::Cancelled),
        None => Ok(()),
    }
}

fn drive_node(
    node: &mut PipelineNode,
    ctx: &Context,
    shared: &Shared,
    inputs: Vec<Option<Receiver<Arc<Signal>>>>,
    outputs: Vec<Vec<Sender<Arc<Signal>>>>,
) -> Result<(), RunError> {
    let is_sink = node.ports.outputs.is_empty();
    if inputs.is_empty() {
        loop {
            if shared.stopped() {
                return Err(RunError::Cancelled);
            }
            let (units, done) = call(node, ctx, shared, Call::Generate)?;
            shared.report(video_units(&units), 0);
            send(&outputs, units, shared)?;
            if done {
                break;
            }
        }
    } else {
        let mut open: Vec<bool> = inputs.iter().map(Option::is_some).collect();
        while open.iter().any(|o| *o) {
            if shared.stopped() {
                return Err(RunError::Cancelled);
            }
            let mut select = Select::new();
            let mut ports = Vec::new();
            for (port, rx) in inputs.iter().enumerate() {
                if let (true, Some(rx)) = (open[port], rx) {
                    select.recv(rx);
                    ports.push(port);
                }
            }
            let Ok(op) = select.select_timeout(POLL) else {
                continue;
            };
            let port = ports[op.index()];
            let rx = inputs[port].as_ref().expect("only open ports are selected");
            match op.recv(rx) {
                Ok(signal) => {
                    let video = !signal.kind().is_audio();
                    let (units, _) = call(node, ctx, shared, Call::Process(port, signal))?;
                    send(&outputs, units, shared)?;
                    if is_sink && video {
                        shared.report(0, 1);
                    }
                }
                Err(_) => open[port] = false,
            }
        }
    }
    let (units, _) = call(node, ctx, shared, Call::Finish)?;
    send(&outputs, units, shared)?;
    loop {
        if shared.stopped() {
            return Err(RunError::Cancelled);
        }
        let (units, drained) = call(node, ctx, shared, Call::Drain)?;
        send(&outputs, units, shared)?;
        if drained {
            return Ok(());
        }
    }
    // `outputs` drops on return, closing the downstream channels.
}

fn send(
    outputs: &[Vec<Sender<Arc<Signal>>>],
    units: Emitted,
    shared: &Shared,
) -> Result<(), RunError> {
    for (port, signal) in units {
        for tx in &outputs[port] {
            let mut unit = Arc::clone(&signal);
            loop {
                match tx.send_timeout(unit, POLL) {
                    Ok(()) => break,
                    Err(crossbeam_channel::SendTimeoutError::Timeout(back)) => {
                        if shared.stopped() {
                            return Err(RunError::Cancelled);
                        }
                        unit = back;
                    }
                    // The consumer has gone: it failed or was cancelled.
                    Err(crossbeam_channel::SendTimeoutError::Disconnected(_)) => {
                        return Err(RunError::Cancelled);
                    }
                }
            }
        }
    }
    Ok(())
}
