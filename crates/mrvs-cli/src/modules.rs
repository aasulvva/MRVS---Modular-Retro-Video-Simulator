//! `mrvs modules`.

use mrvs_core::module::{
    Category, ModuleDescriptor, ParamKind, ParamSpec, ParamValue, Params, PathRole, Ports,
};
use serde_json::{Value, json};

use crate::inspect::show;
use crate::registry::registry;

pub fn modules(as_json: bool) -> Result<(), String> {
    let registry = registry();
    let all: Vec<(&ModuleDescriptor, Ports)> = registry
        .iter()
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
                .map(|p| format!("{} {}", p.name, p.kind))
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
                "      {} ({}) = {}",
                spec.id,
                kind_summary(&spec.kind),
                show(&spec.kind, &spec.default)
            );
        }
        if !d.presets.is_empty() {
            let ids: Vec<&str> = d.presets.iter().map(|p| p.id).collect();
            println!("      presets: {}", ids.join(", "));
        }
    }
    Ok(())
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
                .map(|o| json!({ "id": o.id, "label": o.label }))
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
    p
}

fn describe(d: &ModuleDescriptor, ports: &Ports) -> Value {
    let port_list = |ports: &[mrvs_core::module::PortSpec]| {
        ports
            .iter()
            .map(|p| json!({ "name": p.name, "kind": p.kind.to_string() }))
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
            "values": p.values
                .iter()
                .map(|(k, v)| ((*k).to_string(), value(v)))
                .collect::<serde_json::Map<_, _>>(),
        })).collect::<Vec<_>>(),
    })
}
