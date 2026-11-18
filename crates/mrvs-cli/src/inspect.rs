//! `mrvs inspect` and `mrvs validate`.

use mrvs_core::graph::Graph;
use mrvs_core::module::{ParamKind, ParamValue};

use crate::PipelineArgs;
use crate::pipeline::prepare;
use crate::registry::registry;

pub fn inspect(args: &PipelineArgs) -> Result<(), String> {
    let registry = registry();
    let graph = prepare(args, &registry)?;
    println!("{} (seed {})", args.pipeline.display(), graph.seed());
    println!();
    println!("Nodes:");
    for (id, node) in graph.nodes() {
        let name = registry.get(&node.type_id).map_or("?", |d| d.name);
        println!("  #{} \"{}\": {name} ({})", id.0, node.label, node.type_id);
        for spec in node.params.specs() {
            let value = node.params.get(spec.id).expect("every spec has a value");
            let changed = if *value == spec.default { "" } else { "  *" };
            println!("      {} = {}{changed}", spec.id, show(&spec.kind, value));
        }
    }
    println!();
    println!("Connections:");
    let port_name = |g: &Graph, id, output: bool, port: usize| -> String {
        let node = g.node(id).expect("edges join nodes");
        registry
            .instantiate(&node.type_id, &node.params)
            .ok()
            .and_then(|m| {
                let ports = m.ports();
                let list = if output { ports.outputs } else { ports.inputs };
                list.get(port).map(|p| p.name.to_string())
            })
            .unwrap_or_else(|| port.to_string())
    };
    let label = |id| &graph.node(id).expect("edges join nodes").label;
    let edges: Vec<String> = graph
        .edges()
        .iter()
        .map(|e| {
            format!(
                "\"{}\".{} → \"{}\".{}",
                label(e.from),
                port_name(&graph, e.from, true, e.from_port),
                label(e.to),
                port_name(&graph, e.to, false, e.to_port)
            )
        })
        .collect();
    if edges.is_empty() {
        println!("  (none)");
    }
    match graph.build(&registry) {
        Ok(pipeline) => {
            for (text, format) in edges.iter().zip(pipeline.edge_formats()) {
                println!("  {text}");
                println!("      {}", format.format);
            }
            let notices = pipeline.notices();
            if !notices.is_empty() {
                println!();
                println!("Notices:");
                for notice in notices {
                    println!("  {notice}");
                }
            }
        }
        Err(err) => {
            for text in &edges {
                println!("  {text}");
            }
            println!();
            println!("Formats not negotiated: {err}");
            if args.input.is_none() {
                println!("(pass -i to read the input's format)");
            }
        }
    }
    Ok(())
}

/// Checks a pipeline: loads it strictly (unless --lenient), applies the arguments and checks
/// the graph's structure. With -i, also opens the input and negotiates every format.
pub fn validate(args: &PipelineArgs) -> Result<(), String> {
    let registry = registry();
    let graph = prepare(args, &registry)?;
    graph.check(&registry).map_err(|e| e.to_string())?;
    if args.input.is_some() {
        let pipeline = graph.build(&registry).map_err(|e| e.to_string())?;
        for notice in pipeline.notices() {
            eprintln!("warning: {notice}");
        }
        println!("{}: valid", args.pipeline.display());
    } else {
        println!(
            "{}: valid (structure only; pass -i to also open the input and check formats)",
            args.pipeline.display()
        );
    }
    Ok(())
}

/// A parameter value for display.
pub fn show(kind: &ParamKind, value: &ParamValue) -> String {
    match (kind, value) {
        (_, ParamValue::Path(p)) if p.is_empty() => "(not set)".to_string(),
        (ParamKind::Float { unit, .. } | ParamKind::Int { unit, .. }, _)
            if !unit.suffix().is_empty() =>
        {
            format!("{value} {}", unit.suffix())
        }
        _ => value.to_string(),
    }
}
