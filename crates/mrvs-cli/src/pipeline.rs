//! Loading a pipeline file and applying the command line to it: relative paths, `--set`,
//! `-i`/`-o` and `--seed`.

use std::path::{Path, PathBuf};

use mrvs_core::file::{self, LoadOptions};
use mrvs_core::graph::{Graph, NodeId};
use mrvs_core::module::{ParamKind, ParamValue, PathRole, Registry};

use crate::PipelineArgs;
use crate::args::Assignment;

/// Loads `args.pipeline` and applies the rest of `args`. Prints load warnings (lenient loads).
pub fn prepare(args: &PipelineArgs, registry: &Registry) -> Result<Graph, String> {
    let mut graph = load(&args.pipeline, registry, args.lenient)?;
    let base = args.pipeline.parent().unwrap_or(Path::new(""));
    resolve_relative(&mut graph, base);
    for assignment in &args.set {
        apply(&mut graph, assignment)?;
    }
    if let Some(input) = &args.input {
        bind(&mut graph, registry, PathRole::Input, input)?;
    }
    if let Some(output) = &args.output {
        bind(&mut graph, registry, PathRole::Output, output)?;
    }
    if let Some(seed) = args.seed {
        graph.set_seed(seed);
    }
    Ok(graph)
}

/// Reads and parses a pipeline file.
pub fn load(path: &Path, registry: &Registry, lenient: bool) -> Result<Graph, String> {
    let json =
        std::fs::read_to_string(path).map_err(|e| format!("can't read {}: {e}", path.display()))?;
    let loaded = file::load(&json, registry, &LoadOptions { lenient })
        .map_err(|e| format!("{}: {e}", path.display()))?;
    for warning in &loaded.warnings {
        eprintln!("warning: {}: {warning}", path.display());
    }
    Ok(loaded.graph)
}

/// Makes the relative paths stored in a pipeline file relative to the file's directory, so a
/// pipeline and its media can move together.
fn resolve_relative(graph: &mut Graph, base: &Path) {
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

/// Applies one `--set`.
fn apply(graph: &mut Graph, a: &Assignment) -> Result<(), String> {
    let id = find_node(graph, &a.node).map_err(|e| format!("--set {}.{}: {e}", a.node, a.param))?;
    let node = graph.node_mut(id).expect("found above");
    let label = node.label.clone();
    let spec = node
        .params
        .specs()
        .iter()
        .find(|s| s.id == a.param)
        .ok_or_else(|| {
            let ids: Vec<&str> = node.params.specs().iter().map(|s| s.id).collect();
            format!(
                "--set: \"{label}\" ({}) has no parameter `{}` (parameters: {})",
                node.type_id,
                a.param,
                ids.join(", ")
            )
        })?
        .clone();
    let value = spec
        .parse(&a.value)
        .map_err(|e| format!("--set \"{label}\": {e}"))?;
    node.params
        .set(spec.id, value)
        .map_err(|e| format!("--set \"{label}\": {e}"))
}

/// A path parameter `-i` or `-o` can fill: on a source for inputs, on a sink for outputs.
#[derive(Debug, Clone)]
pub struct Slot {
    pub node: NodeId,
    pub label: String,
    pub param: &'static str,
    /// The current value (empty: not set).
    pub path: String,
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
            slots.push(Slot {
                node: id,
                label: node.label.clone(),
                param,
                path: path.to_string(),
            });
        }
    }
    slots
}

fn bind(graph: &mut Graph, registry: &Registry, role: PathRole, path: &Path) -> Result<(), String> {
    let (flag, what) = match role {
        PathRole::Input => ("-i", "file input"),
        PathRole::Output => ("-o", "file output"),
    };
    let slots = slots(graph, registry, role);
    let slot = match slots.as_slice() {
        [slot] => slot,
        [] => return Err(format!("{flag}: the pipeline has no {what}")),
        _ => {
            let names: Vec<String> = slots
                .iter()
                .map(|s| format!("--set \"{}.{}=…\"", s.label, s.param))
                .collect();
            return Err(format!(
                "{flag}: the pipeline has {} {what}s; set each with {}",
                slots.len(),
                names.join(", ")
            ));
        }
    };
    let text = path
        .to_str()
        .ok_or_else(|| format!("{flag}: {} is not valid UTF-8", path.display()))?;
    graph
        .node_mut(slot.node)
        .expect("listed by slots")
        .params
        .set(slot.param, ParamValue::Path(text.to_string()))
        .map_err(|e| e.to_string())
}

/// The non-empty paths of `role`'s slots.
pub fn paths(graph: &Graph, registry: &Registry, role: PathRole) -> Vec<PathBuf> {
    slots(graph, registry, role)
        .into_iter()
        .filter(|s| !s.path.is_empty())
        .map(|s| PathBuf::from(s.path))
        .collect()
}
