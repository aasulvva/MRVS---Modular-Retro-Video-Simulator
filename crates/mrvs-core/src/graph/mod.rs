//! Pipeline graphs: a declarative [`Graph`] of module instances and connections, and the
//! [`Pipeline`] built from it (type-checked, ordered and format-negotiated) that the executor
//! ([`exec`]) runs.

pub mod exec;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use thiserror::Error;

use crate::module::{
    AudioLimit, Connections, Context, Module, ModuleError, Outputs, Params, PathRole, PortSpec,
    Ports, Registry, RegistryError, Setup, TimeRange,
};
use crate::signal::{Signal, SignalFormat, SignalKind};

pub use crate::module::Quality;
pub use exec::{
    CancelToken, ExecMode, NodeCost, Progress, RunError, RunOptions, RunReport, RunStats,
    bottleneck,
};

/// Stable id of a node in a [`Graph`]. Ids are never reused within a graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub u32);

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// A module instance in a graph.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub type_id: String,
    /// User-visible name, used in error messages.
    pub label: String,
    pub params: Params,
    /// Position in the GUI editor, if it has been placed there.
    pub position: Option<[f32; 2]>,
}

/// A connection from an output port to an input port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Edge {
    pub from: NodeId,
    pub from_port: usize,
    pub to: NodeId,
    pub to_port: usize,
}

/// Errors from editing or building a graph. Messages name the nodes involved by label.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum GraphError {
    #[error("no node {0} in the graph")]
    UnknownNode(NodeId),
    #[error("node \"{label}\": {source}")]
    Registry {
        label: String,
        #[source]
        source: Box<RegistryError>,
    },
    #[error("node \"{label}\" has no {direction} {port} (it has {count})")]
    NoSuchPort {
        label: String,
        direction: &'static str,
        port: usize,
        count: usize,
    },
    #[error(
        "cannot connect \"{from_label}\" output {from_port} {from_kind} to \"{to_label}\" input \
         {to_port} {to_kind}: the signal kinds differ{hint}"
    )]
    KindMismatch {
        from_label: String,
        from_port: usize,
        from_kind: SignalKind,
        to_label: String,
        to_port: usize,
        to_kind: SignalKind,
        hint: &'static str,
    },
    #[error("input {port} (\"{port_name}\") of \"{label}\" is not connected")]
    InputNotConnected {
        label: String,
        port: usize,
        port_name: &'static str,
    },
    #[error("input {port} of \"{label}\" has more than one connection")]
    InputConnectedTwice { label: String, port: usize },
    #[error("the graph has a cycle through: {}", .labels.join(", "))]
    Cycle { labels: Vec<String> },
    #[error("the graph has no source (a module with no inputs, such as a file input)")]
    NoSource,
    #[error("the graph has no sink (a module with no outputs, such as a file output)")]
    NoSink,
    #[error("node \"{label}\": {source}")]
    Configure {
        label: String,
        #[source]
        source: Box<ModuleError>,
    },
    #[error("node \"{label}\" is broken: {reason}")]
    BadModule { label: String, reason: String },
}

/// A declarative pipeline: nodes with parameters, connections and the random seed. This is what
/// pipeline files store (see [`crate::file`]) and the GUI edits.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Graph {
    nodes: BTreeMap<NodeId, Node>,
    edges: Vec<Edge>,
    next_id: u32,
    seed: u64,
    /// GUI state other than node positions (viewport and the like), kept verbatim.
    pub gui_extra: serde_json::Map<String, serde_json::Value>,
}

impl Graph {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a node and returns its id.
    pub fn add_node(&mut self, type_id: &str, label: &str, params: Params) -> NodeId {
        let id = NodeId(self.next_id);
        self.next_id += 1;
        let node = Node {
            type_id: type_id.to_string(),
            label: label.to_string(),
            params,
            position: None,
        };
        self.nodes.insert(id, node);
        id
    }

    /// Adds a node with a given id (for loading files). Fails if the id is taken.
    pub(crate) fn insert_node(&mut self, id: NodeId, node: Node) -> Result<(), Node> {
        if self.nodes.contains_key(&id) {
            return Err(node);
        }
        self.nodes.insert(id, node);
        self.next_id = self.next_id.max(id.0 + 1);
        Ok(())
    }

    /// The pipeline seed: every random process in the pipeline derives from it.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    pub fn set_seed(&mut self, seed: u64) {
        self.seed = seed;
    }

    /// Removes a node and every connection to or from it.
    pub fn remove_node(&mut self, id: NodeId) -> Result<Node, GraphError> {
        let node = self.nodes.remove(&id).ok_or(GraphError::UnknownNode(id))?;
        self.edges.retain(|e| e.from != id && e.to != id);
        Ok(node)
    }

    /// Connects `from`'s output `from_port` to `to`'s input `to_port`. Port existence, kinds and
    /// duplicate inputs are checked by [`Graph::check_edge`] or [`Graph::build`].
    pub fn connect(
        &mut self,
        from: NodeId,
        from_port: usize,
        to: NodeId,
        to_port: usize,
    ) -> Result<(), GraphError> {
        for id in [from, to] {
            if !self.nodes.contains_key(&id) {
                return Err(GraphError::UnknownNode(id));
            }
        }
        let edge = Edge {
            from,
            from_port,
            to,
            to_port,
        };
        if !self.edges.contains(&edge) {
            self.edges.push(edge);
        }
        Ok(())
    }

    /// Removes a connection, if present.
    pub fn disconnect(&mut self, edge: &Edge) {
        self.edges.retain(|e| e != edge);
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(&id)
    }

    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(&id)
    }

    pub fn nodes(&self) -> impl Iterator<Item = (NodeId, &Node)> {
        self.nodes.iter().map(|(id, n)| (*id, n))
    }

    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    /// Checks one connection against the modules' ports (for immediate feedback in an editor).
    pub fn check_edge(&self, registry: &Registry, edge: &Edge) -> Result<(), GraphError> {
        let from = self
            .nodes
            .get(&edge.from)
            .ok_or(GraphError::UnknownNode(edge.from))?;
        let to = self
            .nodes
            .get(&edge.to)
            .ok_or(GraphError::UnknownNode(edge.to))?;
        let from_ports = instantiate(registry, from)?.ports();
        let to_ports = instantiate(registry, to)?.ports();
        check_ports(edge, from, &from_ports, to, &to_ports)
    }

    /// Checks the graph's structure without configuring any module: every node instantiates,
    /// connections join existing ports of the same kind, each input has exactly one connection,
    /// there is a source and a sink, and there are no cycles. Formats are not negotiated, so
    /// nothing opens media files.
    pub fn check(&self, registry: &Registry) -> Result<(), GraphError> {
        self.analyse(registry, true).map(drop)
    }

    /// [`Graph::build_with`] with default options.
    pub fn build(&self, registry: &Registry) -> Result<Pipeline, GraphError> {
        self.build_with(registry, &BuildOptions::default())
    }

    /// Instantiates the modules, checks the connections, orders the nodes, gives every module
    /// the render [`Setup`] and negotiates every edge's format.
    pub fn build_with(
        &self,
        registry: &Registry,
        options: &BuildOptions,
    ) -> Result<Pipeline, GraphError> {
        self.build_inner(registry, options, true, &[])
    }

    /// Builds what `taps` (node, output port) depend on, and nothing else, with each tapped
    /// port's units handed to `tap` (with the tap's index in `taps`) as they are made. Nodes
    /// downstream of the taps, the sinks among them, are left out, so nothing is written: this
    /// is how a front end previews any node. Returns the pipeline and each tap's format.
    ///
    /// The taps are extra sink nodes in the pipeline, labelled "Preview", with an empty type id
    /// in [`RunStats`].
    pub fn build_tapped(
        &self,
        registry: &Registry,
        options: &BuildOptions,
        taps: &[(NodeId, usize)],
        tap: TapFn,
    ) -> Result<(Pipeline, Vec<SignalFormat>), GraphError> {
        let mut keep = BTreeSet::new();
        let mut stack = Vec::new();
        for &(node, _) in taps {
            if !self.nodes.contains_key(&node) {
                return Err(GraphError::UnknownNode(node));
            }
            stack.push(node);
        }
        while let Some(id) = stack.pop() {
            if keep.insert(id) {
                stack.extend(self.edges.iter().filter(|e| e.to == id).map(|e| e.from));
            }
        }
        let pruned = Graph {
            nodes: self
                .nodes
                .iter()
                .filter(|(id, _)| keep.contains(id))
                .map(|(id, n)| (*id, n.clone()))
                .collect(),
            edges: self
                .edges
                .iter()
                .filter(|e| keep.contains(&e.to))
                .copied()
                .collect(),
            next_id: self.next_id,
            seed: self.seed,
            gui_extra: serde_json::Map::new(),
        };
        let mut pipeline = pruned.build_inner(registry, options, false, taps)?;
        let formats = pipeline.attach_taps(taps, tap)?;
        Ok((pipeline, formats))
    }

    /// The whole build ([`Graph::build_with`], sinks and all) with `taps` (node, output port)
    /// fanned out beside the real edges: each tapped port's units also go to `tap`, with the tap's
    /// index in `taps`. This is how a render measures what its sinks receive. Returns the
    /// pipeline and each tap's format.
    pub fn build_with_taps(
        &self,
        registry: &Registry,
        options: &BuildOptions,
        taps: &[(NodeId, usize)],
        tap: TapFn,
    ) -> Result<(Pipeline, Vec<SignalFormat>), GraphError> {
        for &(node, _) in taps {
            if !self.nodes.contains_key(&node) {
                return Err(GraphError::UnknownNode(node));
            }
        }
        let mut pipeline = self.build_inner(registry, options, true, taps)?;
        let formats = pipeline.attach_taps(taps, tap)?;
        Ok((pipeline, formats))
    }

    fn build_inner(
        &self,
        registry: &Registry,
        options: &BuildOptions,
        need_sink: bool,
        taps: &[(NodeId, usize)],
    ) -> Result<Pipeline, GraphError> {
        let Structure {
            ids,
            index_of,
            modules,
            ports,
            input_edge,
            order,
        } = self.analyse(registry, need_sink)?;
        let n = ids.len();
        let label = |i: usize| self.nodes[&ids[i]].label.clone();

        let setup = Setup {
            range: options.range,
            quality: options.quality,
            inputs: ids
                .iter()
                .zip(&ports)
                .filter(|(_, p)| p.inputs.is_empty())
                .flat_map(|(id, _)| self.nodes[id].params.paths(PathRole::Input))
                .filter(|(_, path)| !path.is_empty())
                .map(|(_, path)| PathBuf::from(path))
                .collect(),
        };

        // Negotiate formats in order.
        let mut out_formats: Vec<Vec<SignalFormat>> = vec![Vec::new(); n];
        let mut slots: Vec<Option<Box<dyn Module>>> = modules.into_iter().map(Some).collect();
        let mut nodes = Vec::with_capacity(n);
        let position: BTreeMap<usize, usize> =
            order.iter().enumerate().map(|(p, &i)| (i, p)).collect();
        for &i in &order {
            let mut module = slots[i].take().expect("each node is visited once");
            module.setup(&setup);
            module.connect(&Connections {
                inputs: input_edge[i].iter().map(Option::is_some).collect(),
                outputs: (0..ports[i].outputs.len())
                    .map(|port| {
                        self.edges
                            .iter()
                            .any(|e| e.from == ids[i] && e.from_port == port)
                            || taps.contains(&(ids[i], port))
                    })
                    .collect(),
            });
            let inputs: Vec<SignalFormat> = input_edge[i]
                .iter()
                .flatten()
                .map(|&e| {
                    let edge = &self.edges[e];
                    out_formats[index_of[&edge.from]][edge.from_port].clone()
                })
                .collect();
            let outputs = module
                .configure(&inputs)
                .map_err(|source| GraphError::Configure {
                    label: label(i),
                    source: Box::new(source),
                })?;
            check_outputs(&label(i), &ports[i], &outputs)?;
            out_formats[i] = outputs.clone();
            nodes.push(PipelineNode {
                id: ids[i],
                label: label(i),
                type_id: self.nodes[&ids[i]].type_id.clone(),
                module,
                input_edges: input_edge[i].clone(),
                output_edges: vec![Vec::new(); ports[i].outputs.len()],
                output_formats: outputs,
                ports: ports[i].clone(),
            });
        }
        let edges: Vec<PipelineEdge> = self
            .edges
            .iter()
            .map(|edge| {
                let (from, to) = (index_of[&edge.from], index_of[&edge.to]);
                PipelineEdge {
                    from: position[&from],
                    from_port: edge.from_port,
                    to: position[&to],
                    to_port: edge.to_port,
                    format: out_formats[from][edge.from_port].clone(),
                }
            })
            .collect();
        for (e, edge) in edges.iter().enumerate() {
            nodes[edge.from].output_edges[edge.from_port].push(e);
        }
        Ok(Pipeline {
            nodes,
            edges,
            seed: self.seed,
        })
    }

    /// The structural part of building: instantiation, edge checks and the run order.
    fn analyse(&self, registry: &Registry, need_sink: bool) -> Result<Structure, GraphError> {
        // Instantiate, in id order.
        let ids: Vec<NodeId> = self.nodes.keys().copied().collect();
        let index_of: BTreeMap<NodeId, usize> =
            ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        let mut modules = Vec::with_capacity(ids.len());
        let mut ports = Vec::with_capacity(ids.len());
        for id in &ids {
            let module = instantiate(registry, &self.nodes[id])?;
            ports.push(module.ports());
            modules.push(module);
        }
        let label = |i: usize| self.nodes[&ids[i]].label.clone();

        // Check every edge and that each input has exactly one connection.
        let mut input_edge: Vec<Vec<Option<usize>>> =
            ports.iter().map(|p| vec![None; p.inputs.len()]).collect();
        for (e, edge) in self.edges.iter().enumerate() {
            let (from, to) = (index_of[&edge.from], index_of[&edge.to]);
            check_ports(
                edge,
                &self.nodes[&edge.from],
                &ports[from],
                &self.nodes[&edge.to],
                &ports[to],
            )?;
            let slot = &mut input_edge[to][edge.to_port];
            if slot.is_some() {
                return Err(GraphError::InputConnectedTwice {
                    label: label(to),
                    port: edge.to_port,
                });
            }
            *slot = Some(e);
        }
        for (i, slots) in input_edge.iter().enumerate() {
            let missing = slots
                .iter()
                .zip(&ports[i].inputs)
                .position(|(slot, spec)| slot.is_none() && !spec.optional);
            if let Some(port) = missing {
                return Err(GraphError::InputNotConnected {
                    label: label(i),
                    port,
                    port_name: ports[i].inputs[port].name,
                });
            }
        }
        if !ports.iter().any(|p| p.inputs.is_empty()) {
            return Err(GraphError::NoSource);
        }
        if need_sink && !ports.iter().any(|p| p.outputs.is_empty()) {
            return Err(GraphError::NoSink);
        }

        // Topological order (Kahn), stable by node id.
        let n = ids.len();
        let mut indegree: Vec<usize> = input_edge
            .iter()
            .map(|slots| slots.iter().flatten().count())
            .collect();
        let mut ready: VecDeque<usize> = (0..n).filter(|&i| indegree[i] == 0).collect();
        let mut order = Vec::with_capacity(n);
        while let Some(i) = ready.pop_front() {
            order.push(i);
            for edge in self.edges.iter().filter(|e| index_of[&e.from] == i) {
                let to = index_of[&edge.to];
                indegree[to] -= 1;
                if indegree[to] == 0 {
                    ready.push_back(to);
                }
            }
        }
        if order.len() < n {
            let labels = (0..n).filter(|i| indegree[*i] > 0).map(label).collect();
            return Err(GraphError::Cycle { labels });
        }
        Ok(Structure {
            ids,
            index_of,
            modules,
            ports,
            input_edge,
            order,
        })
    }
}

/// Options for [`Graph::build_with`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BuildOptions {
    /// Render only this part of the input (passed to every module in its [`Setup`]).
    pub range: Option<TimeRange>,
    /// Passed to every module in its [`Setup`]; renders are always [`Quality::Full`].
    pub quality: Quality,
}

/// Receives the units of a tapped port ([`Graph::build_tapped`]): the tap's index and the unit.
/// Called from the thread that runs the tap, while the run goes on.
pub type TapFn = Arc<dyn Fn(usize, Arc<Signal>) + Send + Sync>;

/// The sink [`Graph::build_tapped`] attaches to each tapped port.
struct Tap {
    index: usize,
    kind: SignalKind,
    tap: TapFn,
}

impl Module for Tap {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", self.kind)],
            outputs: Vec::new(),
        }
    }

    fn configure(&mut self, _inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        Ok(Vec::new())
    }

    fn process(
        &mut self,
        _port: usize,
        input: Arc<Signal>,
        _out: &mut Outputs,
        _ctx: &Context,
    ) -> Result<(), ModuleError> {
        (self.tap)(self.index, input);
        Ok(())
    }
}

/// A graph's checked structure: nodes in id order (indices below are into these vectors).
struct Structure {
    ids: Vec<NodeId>,
    index_of: BTreeMap<NodeId, usize>,
    modules: Vec<Box<dyn Module>>,
    ports: Vec<Ports>,
    /// The edge feeding each input port of each node (`None`: an unconnected optional input).
    input_edge: Vec<Vec<Option<usize>>>,
    /// Topological run order.
    order: Vec<usize>,
}

fn instantiate(registry: &Registry, node: &Node) -> Result<Box<dyn Module>, GraphError> {
    registry
        .instantiate(&node.type_id, &node.params)
        .map_err(|source| GraphError::Registry {
            label: node.label.clone(),
            source: Box::new(source),
        })
}

fn check_ports(
    edge: &Edge,
    from: &Node,
    from_ports: &Ports,
    to: &Node,
    to_ports: &Ports,
) -> Result<(), GraphError> {
    let no_port = |node: &Node, direction, port, count| GraphError::NoSuchPort {
        label: node.label.clone(),
        direction,
        port,
        count,
    };
    let out = from_ports
        .outputs
        .get(edge.from_port)
        .ok_or_else(|| no_port(from, "output", edge.from_port, from_ports.outputs.len()))?;
    let inp = to_ports
        .inputs
        .get(edge.to_port)
        .ok_or_else(|| no_port(to, "input", edge.to_port, to_ports.inputs.len()))?;
    if out.kind != inp.kind {
        return Err(GraphError::KindMismatch {
            from_label: from.label.clone(),
            from_port: edge.from_port,
            from_kind: out.kind,
            to_label: to.label.clone(),
            to_port: edge.to_port,
            to_kind: inp.kind,
            hint: conversion_hint(out.kind, inp.kind),
        });
    }
    Ok(())
}

fn conversion_hint(from: SignalKind, to: SignalKind) -> &'static str {
    match (from, to) {
        (SignalKind::AnalogVideo, SignalKind::DigitalVideo) => " (convert with an ADC)",
        (SignalKind::DigitalVideo, SignalKind::AnalogVideo) => " (convert with a DAC)",
        (SignalKind::RawVideo, _) => {
            " (a [RAW-VIDEO] bitstream only feeds a Raw Digital Output; use the format \
             module's decoded output instead)"
        }
        (SignalKind::AnalogAudio, SignalKind::DigitalAudio) => {
            " (convert with an Audio ADC, or wire it into an ADC's audio input with its video)"
        }
        (SignalKind::DigitalAudio, SignalKind::AnalogAudio) => " (convert with an Audio DAC)",
        (from, to) if from.is_audio() != to.is_audio() => {
            " (audio and video don't convert into each other: connect it to an input of its own \
             kind)"
        }
        _ => "",
    }
}

fn check_outputs(label: &str, ports: &Ports, outputs: &[SignalFormat]) -> Result<(), GraphError> {
    let bad = |reason: String| GraphError::BadModule {
        label: label.to_string(),
        reason,
    };
    if outputs.len() != ports.outputs.len() {
        return Err(bad(format!(
            "configure returned {} output formats for {} output ports",
            outputs.len(),
            ports.outputs.len()
        )));
    }
    for (i, (format, port)) in outputs.iter().zip(&ports.outputs).enumerate() {
        if format.kind() != port.kind {
            return Err(bad(format!(
                "output {i} is declared {} but configure returned a {} format",
                port.kind,
                format.kind()
            )));
        }
    }
    Ok(())
}

/// A built, ready-to-run pipeline: modules in topological order with negotiated formats.
pub struct Pipeline {
    pub(crate) nodes: Vec<PipelineNode>,
    pub(crate) edges: Vec<PipelineEdge>,
    pub(crate) seed: u64,
}

pub(crate) struct PipelineNode {
    pub(crate) id: NodeId,
    pub(crate) label: String,
    pub(crate) type_id: String,
    pub(crate) module: Box<dyn Module>,
    pub(crate) ports: Ports,
    /// Edge index feeding each input port (`None`: an unconnected optional input, closed and
    /// empty from the start).
    pub(crate) input_edges: Vec<Option<usize>>,
    /// Edge indices leaving each output port (fan-out; empty if the output is unused).
    pub(crate) output_edges: Vec<Vec<usize>>,
    pub(crate) output_formats: Vec<SignalFormat>,
}

pub(crate) struct PipelineEdge {
    /// Positions in `Pipeline::nodes`.
    pub(crate) from: usize,
    pub(crate) from_port: usize,
    pub(crate) to: usize,
    pub(crate) to_port: usize,
    pub(crate) format: SignalFormat,
}

/// A configured node's notice ([`Module::notices`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub node: NodeId,
    pub label: String,
    pub text: String,
}

impl std::fmt::Display for Notice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.label, self.text)
    }
}

/// The negotiated format on one connection (for `mrvs inspect`).
#[derive(Debug, Clone, PartialEq)]
pub struct EdgeFormat {
    pub edge: Edge,
    pub format: SignalFormat,
}

impl Pipeline {
    /// Adds a "Preview" sink per tap, beside whatever already reads the tapped port.
    fn attach_taps(
        &mut self,
        taps: &[(NodeId, usize)],
        tap: TapFn,
    ) -> Result<Vec<SignalFormat>, GraphError> {
        let mut formats = Vec::with_capacity(taps.len());
        for (index, &(node, port)) in taps.iter().enumerate() {
            let from = self
                .nodes
                .iter()
                .position(|n| n.id == node)
                .expect("the tapped nodes are kept");
            let source = &self.nodes[from];
            let Some(format) = source.output_formats.get(port).cloned() else {
                return Err(GraphError::NoSuchPort {
                    label: source.label.clone(),
                    direction: "output",
                    port,
                    count: source.output_formats.len(),
                });
            };
            let kind = format.kind();
            let e = self.edges.len();
            self.edges.push(PipelineEdge {
                from,
                from_port: port,
                to: self.nodes.len(),
                to_port: 0,
                format: format.clone(),
            });
            self.nodes[from].output_edges[port].push(e);
            self.nodes.push(PipelineNode {
                id: NodeId(u32::MAX - index as u32),
                label: "Preview".into(),
                type_id: String::new(),
                module: Box::new(Tap {
                    index,
                    kind,
                    tap: Arc::clone(&tap),
                }),
                ports: Ports {
                    inputs: vec![PortSpec::new("in", kind)],
                    outputs: Vec::new(),
                },
                input_edges: vec![Some(e)],
                output_edges: Vec::new(),
                output_formats: Vec::new(),
            });
            formats.push(format);
        }
        Ok(formats)
    }

    /// Node ids in execution (topological) order.
    pub fn order(&self) -> Vec<NodeId> {
        self.nodes.iter().map(|n| n.id).collect()
    }

    /// The files the pipeline's sinks will create when it runs ([`Module::output_files`]), in
    /// execution order. Nothing has been written yet.
    pub fn output_files(&self) -> Vec<std::path::PathBuf> {
        self.nodes
            .iter()
            .flat_map(|n| n.module.output_files())
            .collect()
    }

    /// Every node's [`Module::notices`], with its id and label, in execution order.
    pub fn notices(&self) -> Vec<Notice> {
        self.nodes
            .iter()
            .flat_map(|n| {
                n.module.notices().into_iter().map(|text| Notice {
                    node: n.id,
                    label: n.label.clone(),
                    text,
                })
            })
            .collect()
    }

    /// Every configured node's audio limits ([`Module::audio_limits`]).
    pub fn audio_limits(&self) -> Vec<(NodeId, AudioLimit)> {
        self.nodes
            .iter()
            .flat_map(|n| n.module.audio_limits().into_iter().map(|l| (n.id, l)))
            .collect()
    }

    /// How long the sources' output lasts, in seconds from the start of the render range, if
    /// every source knows how many units it will make ([`Module::expected_units`]): the longest.
    pub fn source_seconds(&self) -> Option<f64> {
        self.nodes
            .iter()
            .filter(|n| n.ports.inputs.is_empty())
            .map(|n| {
                let units = n.module.expected_units()?;
                let rate = n.output_formats.first()?.unit_rate().to_f64();
                (rate > 0.0).then_some(units as f64 / rate)
            })
            .try_fold(0.0_f64, |longest, s| Some(longest.max(s?)))
    }

    /// The negotiated format of every connection.
    pub fn edge_formats(&self) -> Vec<EdgeFormat> {
        self.edges
            .iter()
            .map(|e| EdgeFormat {
                edge: Edge {
                    from: self.nodes[e.from].id,
                    from_port: e.from_port,
                    to: self.nodes[e.to].id,
                    to_port: e.to_port,
                },
                format: e.format.clone(),
            })
            .collect()
    }
}

impl fmt::Debug for Pipeline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pipeline")
            .field(
                "order",
                &self.nodes.iter().map(|n| &n.label).collect::<Vec<_>>(),
            )
            .field("edges", &self.edges.len())
            .finish()
    }
}
