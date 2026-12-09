//! `mrvs guide`: the impairment guide (docs/IMPAIRMENTS.md), written from the modules' own
//! parameter help: what each damage setting looks like, what causes it, what some of its
//! values look like, and the presets; with a still of each where one has been rendered
//! (`scripts/impairment_stills.py`).

use std::fmt::Write as _;
use std::path::Path;

use mrvs_core::module::{ModuleDescriptor, ParamKind, ParamSpec, ParamValue, Params};
use serde_json::Value;

use crate::inspect::show;
use mrvs_frontend::registry;

/// Prints the guide. `stills` is the directory of the stills and their `stills.json`, which
/// the guide links relative to its parent (`docs/impairments` → `impairments/…`).
pub fn guide(stills: Option<&Path>) -> Result<(), String> {
    print!("{}", markdown(stills)?);
    Ok(())
}

/// The still of each parameter: (file, value, other settings), from `stills.json`.
struct Still {
    file: String,
    value: f64,
    also: Vec<(String, Value)>,
    /// Settings of other nodes, in words (`the ADC tuned 600 kHz high`).
    note: Option<String>,
}

fn stills_of(dir: &Path) -> Result<serde_json::Map<String, Value>, String> {
    let path = dir.join("stills.json");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("can't read {}: {e}", path.display()))?;
    match serde_json::from_str(&text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(format!("{} isn't a JSON object", path.display())),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn still(stills: &serde_json::Map<String, Value>, key: &str) -> Option<Still> {
    let entry = stills.get(key)?;
    Some(Still {
        file: entry.get("file")?.as_str()?.to_string(),
        value: entry.get("value")?.as_f64()?,
        also: entry
            .get("also")
            .and_then(Value::as_object)
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default(),
        note: entry
            .get("note")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

/// The parameters the guide covers: those that say what they look like.
fn guided(d: &ModuleDescriptor) -> Vec<&ParamSpec> {
    d.params
        .iter()
        .filter(|s| s.hints.looks_like.is_some())
        .collect()
}

/// A numeric value of `spec` as the GUI and `mrvs modules` show it (`100 ns`).
fn number(spec: &ParamSpec, v: f64) -> String {
    let value = match spec.kind {
        ParamKind::Int { .. } => ParamValue::Int(v.round() as i64),
        _ => ParamValue::Float(v),
    };
    show(&spec.kind, &value)
}

/// A setting from `stills.json` as people read it: `Dropout compensator: Off`.
fn setting(d: &ModuleDescriptor, id: &str, value: &Value) -> String {
    let Some(spec) = d.params.iter().find(|s| s.id == id) else {
        return format!("{id} = {value}");
    };
    let shown = match (spec.kind, value) {
        (ParamKind::Enum { options }, Value::String(v)) => options
            .iter()
            .find(|o| o.id == v)
            .map_or(v.clone(), |o| o.label.to_string()),
        (_, Value::Number(n)) => n.as_f64().map_or(n.to_string(), |v| number(spec, v)),
        (_, v) => v.to_string(),
    };
    format!("{} {}", spec.name, shown)
}

/// The order of the modules in the guide.
const ORDER: &[&str] = &[
    "format.vhs",
    "format.svhs",
    "format.video8",
    "format.hi8",
    "format.betamax",
    "format.ed_beta",
    "format.umatic",
    "format.minidv",
    "format.digital8",
    "format.dvcam",
    "format.dvcpro",
    "format.dvcpro50",
    "format.dvcpro_hd",
    "format.dvd",
    "format.vcd",
    "format.svcd",
    "format.hdv",
    "signal.rf",
    "signal.composite",
    "signal.svideo",
    "signal.ypbpr",
    "signal.rgb",
    "convert.adc",
    "convert.a2a",
    "convert.standards_converter",
    "input.analog_video",
    "convert.dac",
];

/// `#vhs-formatvhs`-style anchors are fragile; headings carry their own plain anchors instead.
fn anchor(type_id: &str) -> String {
    type_id.replace('.', "-")
}

pub fn markdown(stills_dir: Option<&Path>) -> Result<String, String> {
    let registry = registry();
    let stills = match stills_dir {
        Some(dir) => stills_of(dir)?,
        None => serde_json::Map::new(),
    };
    let prefix = stills_dir
        .and_then(Path::file_name)
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // The formats first, then the signals and the receivers, then anything else.
    let rank = |d: &ModuleDescriptor| {
        ORDER
            .iter()
            .position(|t| *t == d.type_id)
            .unwrap_or(ORDER.len())
    };
    let mut modules: Vec<&ModuleDescriptor> =
        registry.iter().filter(|d| !guided(d).is_empty()).collect();
    modules.sort_by_key(|d| rank(d));

    let mut out = String::new();
    let w = &mut out;
    let _ = writeln!(w, "# Impairment guide\n");
    let _ = writeln!(
        w,
        "What each damage and impairment setting looks like, what causes it in real equipment, \
         and what some of its values look like, module by module, with each module's presets. \
         The same help is in the GUI's tooltips (and the ticks under the sliders) and in \
         `mrvs modules TYPE`. Where a module has Simple mode, its scales (0 pristine to 7 \
         ruined) are listed too, each level in the same words.\n"
    );
    let _ = writeln!(
        w,
        "The stills are one frame of a test picture (FFmpeg's `testsrc2` and Mandelbrot set side \
         by side, 576i PAL) through the module (and, for an analog signal, an ADC), the other \
         settings at their defaults unless the caption says otherwise, made by \
         `scripts/impairment_stills.py`. A still shows one moment: for effects that come and go \
         (dropouts, clogs, impulses) it is the frame where the effect shows most. Settings with \
         nothing to see in one frame (a slow sway, a frozen picture) have none.\n"
    );
    let _ = writeln!(
        w,
        "*This file is generated: run `mrvs guide --stills docs/impairments > docs/IMPAIRMENTS.md` \
         after changing a module's help.*\n"
    );
    let _ = writeln!(w, "## Modules\n");
    for d in &modules {
        let _ = writeln!(
            w,
            "- [{}](#{}) (`{}`)",
            d.name,
            anchor(d.type_id),
            d.type_id
        );
    }
    // A parameter with the same help as one described before (S-Video's errors are
    // composite's, Digital8's settings miniDV's, the second ghost's the first's) refers to it.
    let same = |s: &ParamSpec, t: &ParamSpec| {
        s.description == t.description
            && s.hints.looks_like == t.hints.looks_like
            && s.hints.cause == t.hints.cause
            && s.hints.guide == t.hints.guide
    };
    let mut described: Vec<(&ModuleDescriptor, &ParamSpec)> = Vec::new();
    for d in &modules {
        let _ = writeln!(w, "\n<a id=\"{}\"></a>\n", anchor(d.type_id));
        let _ = writeln!(w, "## {} (`{}`)\n", d.name, d.type_id);
        let _ = writeln!(w, "{}\n", d.description);
        // Those described before: the names, by the parameter they were described as.
        let mut before: Vec<((&ModuleDescriptor, &ParamSpec), Vec<&str>)> = Vec::new();
        for spec in guided(d) {
            match described.iter().find(|(_, t)| same(spec, t)).copied() {
                Some(first) => match before
                    .iter_mut()
                    .find(|((m, t), _)| m.type_id == first.0.type_id && t.id == first.1.id)
                {
                    Some((_, names)) => names.push(spec.name),
                    None => before.push((first, vec![spec.name])),
                },
                None => {
                    parameter(
                        w,
                        d,
                        spec,
                        still(&stills, &format!("{}.{}", d.type_id, spec.id)),
                        &prefix,
                    );
                    described.push((d, spec));
                }
            }
        }
        // The same parameters as another module's, named alike, on one line for that module.
        let mut alike: Vec<(&ModuleDescriptor, Vec<&str>)> = Vec::new();
        for ((m, t), names) in before {
            if m.type_id != d.type_id && names == [t.name] {
                match alike.iter_mut().find(|(e, _)| e.type_id == m.type_id) {
                    Some((_, all)) => all.push(t.name),
                    None => alike.push((m, vec![t.name])),
                }
                continue;
            }
            let whose = if m.type_id == d.type_id {
                String::new()
            } else {
                format!("[{}](#{})'s ", m.name, anchor(m.type_id))
            };
            let _ = writeln!(w, "{}: as {whose}{}.\n", names.join(", "), t.name);
        }
        for (m, names) in alike {
            let _ = writeln!(
                w,
                "{}: as on [{}](#{}).\n",
                names.join(", "),
                m.name,
                anchor(m.type_id)
            );
        }
        if !d.macros.is_empty() {
            simple_mode(w, d);
        }
        if !d.presets.is_empty() {
            let _ = writeln!(w, "### Presets\n");
            let _ = writeln!(w, "| Preset | What it recreates |");
            let _ = writeln!(w, "|---|---|");
            for p in &d.presets {
                let _ = writeln!(w, "| {} (`{}`) | {} |", p.name, p.id, p.description);
            }
            let _ = writeln!(w);
        }
    }
    Ok(out)
}

/// The module's Simple-mode scales (#142): each level's label, what you see and its values at
/// the defaults.
fn simple_mode(w: &mut String, d: &ModuleDescriptor) {
    let defaults = Params::defaults(&d.params);
    let _ = writeln!(
        w,
        "### Simple mode\n\nEach scale sets a group of the settings above, from 0 (pristine) \
         to 7; `--set NODE.SCALE=LEVEL` on the command line.\n"
    );
    for m in &d.macros {
        let _ = writeln!(w, "**{}** (`{}`): {}\n", m.name, m.id, m.description);
        let _ = writeln!(w, "| Level | What you see | Settings |");
        let _ = writeln!(w, "|---|---|---|");
        for (level, l) in m.levels.iter().enumerate() {
            let settings: Vec<String> = m
                .values_at(&defaults, level)
                .iter()
                .map(|(id, v)| match d.params.iter().find(|s| s.id == *id) {
                    Some(spec) => match (spec.hints.special, v) {
                        (Some(special), ParamValue::Float(x)) if special.value == *x => {
                            format!("{} {}", spec.name, special.label)
                        }
                        _ => format!("{} {}", spec.name, show(&spec.kind, v)),
                    },
                    None => format!("{id} {v}"),
                })
                .collect();
            let _ = writeln!(
                w,
                "| {level} {} | {} | {} |",
                l.label,
                l.text,
                settings.join(", ")
            );
        }
        let _ = writeln!(w);
    }
}

fn parameter(
    w: &mut String,
    d: &ModuleDescriptor,
    spec: &ParamSpec,
    still: Option<Still>,
    prefix: &str,
) {
    let h = &spec.hints;
    let _ = writeln!(w, "### {} (`{}`)\n", spec.name, spec.id);
    if !spec.description.is_empty() {
        let _ = writeln!(w, "{}\n", spec.description);
    }
    if let Some(text) = h.looks_like {
        let _ = writeln!(w, "**Looks like:** {text}\n");
    }
    if let Some(text) = h.cause {
        let _ = writeln!(w, "**Cause:** {text}\n");
    }
    let mut facts = Vec::new();
    facts.push(format!("default {}", show(&spec.kind, &spec.default)));
    if let Some((low, high)) = h.typical {
        // The unit once: `typical 3–5.5 MHz`.
        let (low, high) = (number(spec, low), number(spec, high));
        let unit = high.split_once(' ').map_or("", |(_, u)| u);
        let low = low.strip_suffix(unit).map_or(low.as_str(), str::trim_end);
        facts.push(format!("typical {low}–{high}"));
    }
    if let Some(special) = h.special {
        facts.push(format!(
            "{}: {}",
            number(spec, special.value),
            special.label
        ));
    }
    if let ParamKind::Enum { options } = spec.kind {
        let labels: Vec<&str> = options.iter().map(|o| o.label).collect();
        facts.push(format!("options: {}", labels.join("; ")));
    }
    let _ = writeln!(w, "*{}*\n", facts.join(" · "));
    if !h.guide.is_empty() {
        let _ = writeln!(w, "| Value | What you see |");
        let _ = writeln!(w, "|---|---|");
        for (v, text) in h.guide {
            let _ = writeln!(w, "| {} | {text} |", number(spec, *v));
        }
        let _ = writeln!(w);
    }
    if let Some(still) = still {
        let mut caption = format!("{} at {}", spec.name, number(spec, still.value));
        let mut also: Vec<String> = still.also.iter().map(|(k, v)| setting(d, k, v)).collect();
        also.extend(still.note);
        if !also.is_empty() {
            let _ = write!(caption, ", with {}", also.join(", "));
        }
        let path = if prefix.is_empty() {
            still.file.clone()
        } else {
            format!("{prefix}/{}", still.file)
        };
        let _ = writeln!(w, "![{caption}]({path})\n*{caption}.*\n");
    }
}
