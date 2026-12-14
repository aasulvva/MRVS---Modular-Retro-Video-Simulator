//! The live check: the pipeline is built in the background after each edit (debounced), the way
//! a render would build it, so problems only the modules find (an input that can't be opened, a
//! codec FFmpeg lacks) and their notices (conversions the parameters didn't spell out) show while
//! editing. Building opens the inputs but creates no files.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use mrvs_core::graph::{BuildOptions, EdgeFormat, Graph, NodeId};
use mrvs_core::module::AudioLimit;
use mrvs_core::signal::SignalFormat;

/// How long the graph must stay unchanged before it is built.
pub const DEBOUNCE: Duration = Duration::from_millis(300);

/// What building a graph found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Checked {
    /// Why the pipeline can't be built (and so can't render).
    pub error: Option<String>,
    /// Each node's notices.
    pub notices: BTreeMap<NodeId, Vec<String>>,
    /// The format negotiated on each connection.
    pub formats: Vec<EdgeFormat>,
    /// The levels audio ports can't pass cleanly (a tape's MOL), for the preview's meters: the
    /// preview builds only what is upstream of what it shows, so it takes them from here.
    pub audio_limits: Vec<(NodeId, AudioLimit)>,
}

impl Checked {
    /// The format arriving at input `port` of `node`.
    pub fn input(&self, node: NodeId, port: usize) -> Option<&SignalFormat> {
        self.formats
            .iter()
            .find(|f| f.edge.to == node && f.edge.to_port == port)
            .map(|f| &f.format)
    }

    /// The format leaving output `port` of `node` (if it is connected).
    pub fn output(&self, node: NodeId, port: usize) -> Option<&SignalFormat> {
        self.formats
            .iter()
            .find(|f| f.edge.from == node && f.edge.from_port == port)
            .map(|f| &f.format)
    }

    /// How many notices there are.
    pub fn notice_count(&self) -> usize {
        self.notices.values().map(Vec::len).sum()
    }
}

/// Builds the graph in the background whenever it changes.
#[derive(Default)]
pub struct LiveCheck {
    /// A changed graph waiting out the debounce, and since when.
    wanted: Option<(Graph, Instant)>,
    running: Option<(Graph, Receiver<Checked>)>,
    done: Option<(Graph, Checked)>,
}

impl LiveCheck {
    /// Call once a frame with the graph as a render would see it (relative paths resolved).
    /// Returns the latest result and whether it is for this graph (it is the previous graph's
    /// while the new one waits or builds).
    pub fn update(&mut self, graph: &Graph, ctx: &egui::Context) -> Option<(&Checked, bool)> {
        if let Some((built, rx)) = &self.running {
            let result = match rx.try_recv() {
                Ok(checked) => Some(checked),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Checked {
                    error: Some("the check stopped unexpectedly (this is a bug in MRVS)".into()),
                    ..Checked::default()
                }),
            };
            if let Some(checked) = result {
                self.done = Some((built.clone(), checked));
                self.running = None;
            }
        }

        let current = self.done.as_ref().is_some_and(|(g, _)| g == graph);
        let building = self.running.as_ref().is_some_and(|(g, _)| g == graph);
        if !current && !building {
            if self.wanted.as_ref().is_none_or(|(g, _)| g != graph) {
                self.wanted = Some((graph.clone(), Instant::now()));
            }
            let since = self.wanted.as_ref().map_or_else(Instant::now, |(_, t)| *t);
            let wait = DEBOUNCE.saturating_sub(since.elapsed());
            if wait.is_zero() && self.running.is_none() {
                self.wanted = None;
                self.running = Some((graph.clone(), spawn(graph.clone(), ctx.clone())));
            } else {
                // Come back when the debounce ends, or to collect the build in progress.
                ctx.request_repaint_after(wait.max(Duration::from_millis(20)));
            }
        }
        self.done.as_ref().map(|(g, checked)| (checked, g == graph))
    }
}

fn spawn(graph: Graph, ctx: egui::Context) -> Receiver<Checked> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("mrvs-check".into())
        .spawn(move || {
            let _ = tx.send(check(&graph));
            ctx.request_repaint();
        });
    if let Err(e) = spawned {
        // Dropping the sender reports it as a stopped check.
        eprintln!("warning: couldn't start the pipeline check: {e}");
    }
    rx
}

/// Builds `graph` and collects what it found.
pub fn check(graph: &Graph) -> Checked {
    let registry = mrvs_frontend::registry();
    match graph.build_with(&registry, &BuildOptions::default()) {
        Ok(pipeline) => {
            let mut notices: BTreeMap<NodeId, Vec<String>> = BTreeMap::new();
            for notice in pipeline.notices() {
                notices.entry(notice.node).or_default().push(notice.text);
            }
            Checked {
                error: None,
                notices,
                formats: pipeline.edge_formats(),
                audio_limits: pipeline.audio_limits(),
            }
        }
        Err(e) => Checked {
            error: Some(e.to_string()),
            notices: BTreeMap::new(),
            formats: Vec::new(),
            audio_limits: Vec::new(),
        },
    }
}
