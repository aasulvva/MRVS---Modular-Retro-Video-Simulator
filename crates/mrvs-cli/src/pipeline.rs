//! Loading a pipeline file and applying the command line to it: relative paths, `--preset`,
//! `--set`,
//! `-i`/`-o` and `--seed`. With several outputs, each `-o` goes to the one output that takes
//! its extension, or to the node `LABEL=FILE` names.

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
    for (node, preset) in &args.preset {
        apply_preset(&mut graph, registry, node, preset)?;
    }
    for assignment in &args.set {
        apply(&mut graph, assignment)?;
    }
    if let Some(input) = &args.input {
        bind(&mut graph, registry, PathRole::Input, input)?;
    }
    if !args.output.is_empty() {
        bind_outputs(&mut graph, registry, &args.output)?;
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
/// Applies a node type's preset to a node (its values over the node's).
fn apply_preset(
    graph: &mut Graph,
    registry: &Registry,
    name: &str,
    preset: &str,
) -> Result<(), String> {
    let id = find_node(graph, name).map_err(|e| format!("--preset {name}: {e}"))?;
    let node = graph.node_mut(id).expect("found above");
    let descriptor = registry.get(&node.type_id).map_err(|e| e.to_string())?;
    let found = descriptor
        .presets
        .iter()
        .find(|p| p.id == preset)
        .ok_or_else(|| {
            let ids: Vec<&str> = descriptor.presets.iter().map(|p| p.id).collect();
            format!(
                "--preset: \"{}\" ({}) has no preset `{preset}` ({})",
                node.label,
                node.type_id,
                if ids.is_empty() {
                    "it has none".to_string()
                } else {
                    format!("presets: {}", ids.join(", "))
                }
            )
        })?;
    node.params
        .apply_preset(found)
        .map_err(|e| format!("--preset \"{}\": {e}", node.label))
}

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
    /// The extensions the parameter takes (empty: any).
    pub extensions: &'static [&'static str],
}

impl Slot {
    /// Whether the parameter takes `path`'s extension.
    fn takes(&self, path: &Path) -> bool {
        self.extensions.is_empty()
            || path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| self.extensions.contains(&e.to_ascii_lowercase().as_str()))
    }

    /// `"Output" (.mkv, .mp4)`, for messages.
    fn describe(&self) -> String {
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

/// Binds the `-o` files to the pipeline's file outputs. One file and one output: bound whatever
/// its extension. `LABEL=FILE`, when LABEL names a node: that node's output. Otherwise each file
/// goes to the one output still free that takes its extension, settling them in turn (`-o
/// pic.mkv -o disc.vob`: only a Raw Digital Output takes .vob, which leaves .mkv to the Video
/// File Output).
fn bind_outputs(graph: &mut Graph, registry: &Registry, outputs: &[PathBuf]) -> Result<(), String> {
    let mut free = slots(graph, registry, PathRole::Output);
    if free.is_empty() {
        return Err("-o: the pipeline has no file output".into());
    }
    if outputs.len() > free.len() {
        return Err(format!(
            "-o was given {} times, but the pipeline has {} file output{} ({})",
            outputs.len(),
            free.len(),
            if free.len() == 1 { "" } else { "s" },
            names(&free)
        ));
    }
    if let ([output], [_]) = (outputs, free.as_slice()) {
        if label_of(graph, output)?.is_none() {
            return bind(graph, registry, PathRole::Output, output);
        }
    }
    let mut plain = Vec::new();
    for output in outputs {
        match label_of(graph, output)? {
            Some((node, path)) => {
                let label = &graph.node(node).expect("found").label;
                let mine: Vec<usize> = (0..free.len()).filter(|&i| free[i].node == node).collect();
                let i = match mine.as_slice() {
                    [i] => *i,
                    [] if slots(graph, registry, PathRole::Output)
                        .iter()
                        .any(|s| s.node == node) =>
                    {
                        return Err(format!("-o: \"{label}\" is given more than one file"));
                    }
                    [] => return Err(format!("-o: \"{label}\" has no file output")),
                    _ => {
                        return Err(format!(
                            "-o: \"{label}\" has several file outputs; set each with --set"
                        ));
                    }
                };
                let slot = free.remove(i);
                set(graph, &slot, &path)?;
            }
            None => plain.push(output.clone()),
        }
    }
    loop {
        let settled = plain.iter().enumerate().find_map(|(k, path)| {
            let takers: Vec<usize> = (0..free.len()).filter(|&i| free[i].takes(path)).collect();
            match takers.as_slice() {
                [i] => Some((k, *i)),
                _ => None,
            }
        });
        let Some((k, i)) = settled else { break };
        let path = plain.remove(k);
        let slot = free.remove(i);
        set(graph, &slot, &path)?;
    }
    let Some(path) = plain.first() else {
        return Ok(());
    };
    let takers: Vec<&Slot> = free.iter().filter(|s| s.takes(path)).collect();
    let ext = path.extension().map_or("no extension".to_string(), |e| {
        format!(".{}", e.to_string_lossy())
    });
    Err(match takers.as_slice() {
        [] => format!(
            "-o {}: no file output{} takes {ext} ({})",
            path.display(),
            if free.len() < slots(graph, registry, PathRole::Output).len() {
                " left"
            } else {
                ""
            },
            free.iter()
                .map(Slot::describe)
                .collect::<Vec<_>>()
                .join("; ")
        ),
        _ => format!(
            "-o {}: it could go to {}; name one, as {}",
            path.display(),
            takers
                .iter()
                .map(|s| format!("\"{}\"", s.label))
                .collect::<Vec<_>>()
                .join(" or "),
            takers
                .iter()
                .map(|s| format!("-o {}={}", s.label, path.display()))
                .collect::<Vec<_>>()
                .join(" or ")
        ),
    })
}

/// `LABEL=FILE` → the node LABEL names and FILE; `None` when the text before the first `=`
/// names no node (the whole is then a file name).
fn label_of(graph: &Graph, output: &Path) -> Result<Option<(NodeId, PathBuf)>, String> {
    let text = output
        .to_str()
        .ok_or_else(|| format!("-o: {} is not valid UTF-8", output.display()))?;
    Ok(text.split_once('=').and_then(|(label, file)| {
        find_node(graph, label)
            .ok()
            .map(|node| (node, PathBuf::from(file)))
    }))
}

fn names(slots: &[Slot]) -> String {
    slots
        .iter()
        .map(|s| format!("\"{}\"", s.label))
        .collect::<Vec<_>>()
        .join(", ")
}

fn set(graph: &mut Graph, slot: &Slot, path: &Path) -> Result<(), String> {
    let text = path
        .to_str()
        .ok_or_else(|| format!("-o: {} is not valid UTF-8", path.display()))?;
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
