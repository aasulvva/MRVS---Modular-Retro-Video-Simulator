//! `mrvs modules`.

use mrvs_core::module::{
    Category, ModuleDescriptor, ParamKind, ParamSpec, ParamValue, Params, PathRole, Ports,
};
use serde_json::{Value, json};

use crate::inspect::show;
use mrvs_frontend::registry;

pub fn modules(only: Option<&str>, as_json: bool) -> Result<(), String> {
    let registry = registry();
    if let Some(id) = only
        && registry.get(id).is_err()
    {
        return Err(format!("no module type `{id}` (`mrvs modules` lists them)"));
    }
    let all: Vec<(&ModuleDescriptor, Ports)> = registry
        .iter()
        .filter(|d| only.is_none_or(|id| d.type_id == id))
        .map(|d| {
            let ports = (d.factory)(&Params::defaults(&d.params))
                .map(|m| m.ports())
                .unwrap_or_default();
            (d, ports)
        })
        .collect();
    if as_json {
        let list: Vec<Value> = all.iter().map(|(d, p)| describe(d, p)).collect();
        let text =
            serde_json::to_string_pretty(&json!({ "modules": list })).map_err(|e| e.to_string())?;
        println!("{text}");
        return Ok(());
    }
    let mut category = None;
    for (d, ports) in &all {
        if category != Some(d.category) {
            if category.is_some() {
                println!();
            }
            println!("{}", category_name(d.category));
            category = Some(d.category);
        }
        println!("  {}  {}", d.type_id, d.name);
        println!("      {}", d.description);
        let list = |ports: &[mrvs_core::module::PortSpec]| {
            ports
                .iter()
                .map(|p| {
                    let optional = if p.optional { " (optional)" } else { "" };
                    format!("{} {}{optional}", p.name, p.kind)
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        if !ports.inputs.is_empty() {
            println!("      inputs: {}", list(&ports.inputs));
        }
        if !ports.outputs.is_empty() {
            println!("      outputs: {}", list(&ports.outputs));
        }
        for spec in &d.params {
            println!(
                "      {} ({}) = {}  {}",
                spec.id,
                kind_summary(&spec.kind),
                show(&spec.kind, &spec.default),
                spec.name
            );
            if !spec.description.is_empty() {
                println!("          {}", spec.description);
            }
            for line in hint_lines(spec) {
                println!("          {line}");
            }
        }
        if !d.presets.is_empty() {
            println!("      presets:");
            for p in &d.presets {
                println!("          {}  {}: {}", p.id, p.name, p.description);
            }
        }
        if !d.macros.is_empty() {
            println!("      macros (Simple mode; --set NODE.MACRO=LEVEL):");
            let defaults = Params::defaults(&d.params);
            for m in &d.macros {
                println!("          {}  {}: {}", m.id, m.name, m.description);
                for (level, l) in m.levels.iter().enumerate() {
                    println!(
                        "              {level} {}: {} [{}]",
                        l.label,
                        l.text,
                        settings(d, &m.values_at(&defaults, level))
                    );
                }
            }
        }
    }
    Ok(())
}

/// A level's values as they read (`dropouts 2, dropout_length 15 µs`), at the defaults.
fn settings(d: &ModuleDescriptor, values: &[(&str, ParamValue)]) -> String {
    values
        .iter()
        .map(|(id, v)| match d.params.iter().find(|s| s.id == *id) {
            Some(spec) => format!("{id} {}", show(&spec.kind, v)),
            None => format!("{id} {v}"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// What a parameter's hints say, a line each: `only when codec = prores`, `typical 14–28`,
/// `0: none`, `option h264_high only when codec = x264`, `looks like: …`, `cause: …`, and the
/// value guide, an anchor a line (`0.05: a snowy burst about every 10 s`).
fn hint_lines(spec: &ParamSpec) -> Vec<String> {
    let h = &spec.hints;
    let mut lines = Vec::new();
    if let Some(when) = &h.when {
        lines.push(format!("only when {when}"));
    }
    // Options under the same condition on one line.
    let mut groups: Vec<(String, Vec<&str>)> = Vec::new();
    for (option, when) in &h.options {
        let when = when.to_string();
        match groups.iter_mut().find(|(w, _)| *w == when) {
            Some((_, options)) => options.push(option),
            None => groups.push((when, vec![option])),
        }
    }
    for (when, options) in groups {
        let word = if options.len() == 1 {
            "option"
        } else {
            "options"
        };
        lines.push(format!("{word} {} only when {when}", options.join(", ")));
    }
    let mut numbers = Vec::new();
    if let Some((low, high)) = h.typical {
        numbers.push(format!("typical {low}–{high}"));
    }
    if let Some(special) = h.special {
        numbers.push(format!("{}: {}", special.value, special.label));
    }
    if !numbers.is_empty() {
        lines.push(numbers.join("; "));
    }
    if let Some(text) = h.looks_like {
        lines.push(format!("looks like: {text}"));
    }
    if let Some(text) = h.cause {
        lines.push(format!("cause: {text}"));
    }
    if !h.guide.is_empty() {
        lines.push("guide:".to_string());
        for (v, text) in h.guide {
            lines.push(format!("  {v}: {text}"));
        }
    }
    lines
}

fn category_name(c: Category) -> &'static str {
    match c {
        Category::Input => "Input",
        Category::Signal => "Signal",
        Category::Converter => "Converter",
        Category::Camera => "Camera",
        Category::Format => "Format",
        Category::Output => "Output",
        Category::Utility => "Utility",
    }
}

fn role_name(role: PathRole) -> &'static str {
    match role {
        PathRole::Input => "input",
        PathRole::Output => "output",
    }
}

fn kind_summary(kind: &ParamKind) -> String {
    match kind {
        ParamKind::Float { min, max, unit } => format!("float {min}…{max} {}", unit.suffix()),
        ParamKind::Int { min, max, unit } => format!("int {min}…{max} {}", unit.suffix()),
        ParamKind::Enum { options } => {
            let ids: Vec<&str> = options.iter().map(|o| o.id).collect();
            format!("one of {}", ids.join(", "))
        }
        ParamKind::Bool => "bool".to_string(),
        ParamKind::Seed => "seed".to_string(),
        ParamKind::Path {
            role,
            extensions: [],
        } => format!("{} file", role_name(*role)),
        ParamKind::Path { role, extensions } => {
            let exts: Vec<String> = extensions.iter().map(|e| format!(".{e}")).collect();
            format!("{} file ({})", role_name(*role), exts.join(", "))
        }
    }
    .trim_end()
    .to_string()
}

fn value(v: &ParamValue) -> Value {
    match v {
        ParamValue::Float(x) => json!(x),
        ParamValue::Int(x) => json!(x),
        ParamValue::Enum(x) | ParamValue::Path(x) => json!(x),
        ParamValue::Bool(x) => json!(x),
        ParamValue::Seed(x) => json!(x),
    }
}

fn param(spec: &ParamSpec) -> Value {
    let mut p = json!({
        "id": spec.id,
        "name": spec.name,
        "description": spec.description,
        "group": spec.group,
        "advanced": spec.advanced,
        "default": value(&spec.default),
    });
    let extra = match spec.kind {
        ParamKind::Float { min, max, unit } => {
            json!({ "kind": "float", "min": min, "max": max, "unit": unit.suffix() })
        }
        ParamKind::Int { min, max, unit } => {
            json!({ "kind": "int", "min": min, "max": max, "unit": unit.suffix() })
        }
        ParamKind::Enum { options } => json!({
            "kind": "enum",
            "options": options
                .iter()
                .map(|o| {
                    let mut option = json!({ "id": o.id, "label": o.label });
                    if let Some((_, when)) = spec.hints.options.iter().find(|(id, _)| *id == o.id) {
                        option["when"] = json!(when.to_string());
                    }
                    option
                })
                .collect::<Vec<_>>(),
        }),
        ParamKind::Bool => json!({ "kind": "bool" }),
        ParamKind::Seed => json!({ "kind": "seed" }),
        ParamKind::Path { role, extensions } => {
            json!({ "kind": "path", "role": role_name(role), "extensions": extensions })
        }
    };
    let map = p.as_object_mut().expect("an object");
    map.extend(extra.as_object().expect("an object").clone());
    let h = &spec.hints;
    if let Some(when) = &h.when {
        map.insert("when".into(), json!(when.to_string()));
    }
    if let Some((low, high)) = h.typical {
        map.insert("typical".into(), json!([low, high]));
    }
    if let Some(special) = h.special {
        map.insert(
            "special".into(),
            json!({ "value": special.value, "label": special.label }),
        );
    }
    if h.key {
        map.insert("key".into(), json!(true));
    }
    if let Some(text) = h.looks_like {
        map.insert("looks_like".into(), json!(text));
    }
    if let Some(text) = h.cause {
        map.insert("cause".into(), json!(text));
    }
    if !h.guide.is_empty() {
        map.insert("guide".into(), json!(h.guide));
    }
    p
}

fn describe(d: &ModuleDescriptor, ports: &Ports) -> Value {
    let port_list = |ports: &[mrvs_core::module::PortSpec]| {
        ports
            .iter()
            .map(|p| {
                let mut port = json!({ "name": p.name, "kind": p.kind.to_string() });
                if p.optional {
                    port["optional"] = json!(true);
                }
                port
            })
            .collect::<Vec<_>>()
    };
    json!({
        "type_id": d.type_id,
        "name": d.name,
        "category": category_name(d.category),
        "description": d.description,
        "inputs": port_list(&ports.inputs),
        "outputs": port_list(&ports.outputs),
        "params": d.params.iter().map(param).collect::<Vec<_>>(),
        "presets": d.presets.iter().map(|p| json!({
            "id": p.id,
            "name": p.name,
            "description": p.description,
            "values": p.values
                .iter()
                .map(|(k, v)| ((*k).to_string(), value(v)))
                .collect::<serde_json::Map<_, _>>(),
        })).collect::<Vec<_>>(),
        "macros": d.macros.iter().map(|m| {
            let defaults = Params::defaults(&d.params);
            json!({
                "id": m.id,
                "name": m.name,
                "description": m.description,
                "params": m.params,
                // Each level's values at the defaults (a level can depend on the node's
                // other settings: the source's bandwidth on its raster).
                "levels": m.levels.iter().enumerate().map(|(level, l)| json!({
                    "label": l.label,
                    "text": l.text,
                    "values": m.values_at(&defaults, level)
                        .iter()
                        .map(|(k, v)| ((*k).to_string(), value(v)))
                        .collect::<serde_json::Map<_, _>>(),
                })).collect::<Vec<_>>(),
            })
        }).collect::<Vec<_>>(),
    })
}
