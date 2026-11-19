//! The file paths in a pipeline: making stored relative paths relative to the pipeline file, and
//! finding the path parameters that name the files a render reads and writes ([`slots`]).

use std::path::{Path, PathBuf};

use mrvs_core::graph::{Graph, NodeId};
use mrvs_core::module::{ParamKind, ParamValue, PathRole, Registry};

/// Makes the relative paths stored in a pipeline file relative to the file's directory, so a
/// pipeline and its media can move together. Both front ends do this before rendering; an empty
/// `base` (a pipeline not saved yet) leaves them relative to the working directory.
pub fn resolve_relative(graph: &mut Graph, base: &Path) {
    let ids: Vec<NodeId> = graph.nodes().map(|(id, _)| id).collect();
    for id in ids {
        let node = graph.node_mut(id).expect("listed above");
        let updates: Vec<(&'static str, String)> = node
            .params
            .specs()
            .iter()
            .filter(|spec| matches!(spec.kind, ParamKind::Path { .. }))
            .filter_map(|spec| {
                let path = node.params.path(spec.id)?;
                (path.is_relative() && !base.as_os_str().is_empty())
                    .then(|| (spec.id, base.join(path).to_string_lossy().into_owned()))
            })
            .collect();
        for (param, value) in updates {
            node.params
                .set(param, ParamValue::Path(value))
                .expect("a path parameter takes any path");
        }
    }
}

/// Finds a node by label or by id (`3` or `#3`).
pub fn find_node(graph: &Graph, name: &str) -> Result<NodeId, String> {
    let by_label: Vec<NodeId> = graph
        .nodes()
        .filter(|(_, n)| n.label == name)
        .map(|(id, _)| id)
        .collect();
    match by_label.as_slice() {
        [id] => return Ok(*id),
        [] => {}
        _ => {
            return Err(format!(
                "more than one node is labelled \"{name}\"; use its id ({})",
                by_label
                    .iter()
                    .map(|id| id.0.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    if let Ok(n) = name.trim_start_matches('#').parse::<u32>() {
        if graph.node(NodeId(n)).is_some() {
            return Ok(NodeId(n));
        }
    }
    let nodes: Vec<String> = graph
        .nodes()
        .map(|(id, n)| format!("{} \"{}\"", id.0, n.label))
        .collect();
    Err(format!(
        "no node \"{name}\" (nodes: {})",
        if nodes.is_empty() {
            "none".to_string()
        } else {
            nodes.join(", ")
        }
    ))
}

/// A path parameter a front end fills with the files to read and write (`mrvs render -i/-o`, the
/// GUI's render dialog): an input-role path on a source, an output-role path on a sink.
#[derive(Debug, Clone)]
pub struct Slot {
    pub node: NodeId,
    pub label: String,
    pub param: &'static str,
    /// The current value (empty: not set).
    pub path: String,
    /// The extensions the parameter takes (empty: any).
    pub extensions: &'static [&'static str],
}

impl Slot {
    /// Whether the parameter takes `path`'s extension.
    pub fn takes(&self, path: &Path) -> bool {
        self.extensions.is_empty()
            || path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| self.extensions.contains(&e.to_ascii_lowercase().as_str()))
    }

    /// `"Output" (.mkv, .mp4)`, for messages.
    pub fn describe(&self) -> String {
        if self.extensions.is_empty() {
            format!("\"{}\"", self.label)
        } else {
            let exts: Vec<String> = self.extensions.iter().map(|e| format!(".{e}")).collect();
            format!("\"{}\" ({})", self.label, exts.join(", "))
        }
    }
}

/// The path parameters with `role` on the pipeline's sources (inputs) or sinks (outputs).
pub fn slots(graph: &Graph, registry: &Registry, role: PathRole) -> Vec<Slot> {
    let mut slots = Vec::new();
    for (id, node) in graph.nodes() {
        let Ok(module) = registry.instantiate(&node.type_id, &node.params) else {
            continue;
        };
        let ports = module.ports();
        let end = match role {
            PathRole::Input => ports.inputs.is_empty(),
            PathRole::Output => ports.outputs.is_empty(),
        };
        if !end {
            continue;
        }
        for (param, path) in node.params.paths(role) {
            let extensions = node
                .params
                .specs()
                .iter()
                .find_map(|spec| match spec.kind {
                    ParamKind::Path { extensions, .. } if spec.id == param => Some(extensions),
                    _ => None,
                })
                .unwrap_or(&[]);
            slots.push(Slot {
                node: id,
                label: node.label.clone(),
                param,
                path: path.to_string(),
                extensions,
            });
        }
    }
    slots
}

/// The non-empty paths of `role`'s slots.
pub fn paths(graph: &Graph, registry: &Registry, role: PathRole) -> Vec<PathBuf> {
    slots(graph, registry, role)
        .into_iter()
        .filter(|s| !s.path.is_empty())
        .map(|s| PathBuf::from(s.path))
        .collect()
}
