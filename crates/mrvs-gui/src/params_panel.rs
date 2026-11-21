//! The parameter panel, generated from each module type's parameter metadata: sliders with
//! units, option lists, presets, an "Advanced" disclosure and reset to default.

use crate::live_check::Checked;
use egui::Ui;
use mrvs_core::graph::NodeId;
use mrvs_core::module::{
    Macro, ParamKind, ParamSpec, ParamValue, Params, PathRole, Ports, Preset, Registry,
};
use mrvs_frontend::option_unavailable;

use crate::document::Document;

/// Text being edited in a field that only applies when it's valid (labels, seeds).
#[derive(Default)]
pub(crate) struct Draft {
    /// What the draft is for, so it is dropped when the selection changes.
    key: String,
    text: String,
    error: Option<String>,
}

impl Draft {
    /// The draft for `key`, started from `current` if it was for something else. A key that
    /// includes the value (a seed) starts over when the value changes elsewhere (undo, the other
    /// seed field), while invalid text being typed stays.
    pub(crate) fn for_key(&mut self, key: &str, current: &str) -> &mut Self {
        if self.key != key {
            *self = Draft {
                key: key.to_string(),
                text: current.to_string(),
                error: None,
            };
        }
        self
    }
}

/// The panel's state.
#[derive(Default)]
pub struct ParamsPanel {
    label: Draft,
    seed: Draft,
    seeds: Vec<Draft>,
    /// Nodes with macros open in Simple mode unless switched (View → Simple Mode).
    pub simple_by_default: bool,
    /// Nodes switched away from the default, Simple or Detailed: the panel's state only, never
    /// the file's.
    switched: std::collections::HashSet<NodeId>,
}

impl ParamsPanel {
    /// Shows the selected node's parameters, or the pipeline's settings when none is selected.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        doc: &mut Document,
        registry: &Registry,
        selected: Option<(NodeId, Option<&Ports>)>,
        checked: &Checked,
    ) {
        egui::ScrollArea::vertical().show(ui, |ui| match selected {
            Some((id, ports)) if doc.graph().node(id).is_some() => {
                self.node(ui, doc, registry, id);
                if let Some(ports) = ports {
                    signals(ui, id, ports, checked);
                }
            }
            _ => self.pipeline(ui, doc),
        });
    }

    fn pipeline(&mut self, ui: &mut Ui, doc: &mut Document) {
        ui.heading("Pipeline");
        ui.label(match doc.path() {
            Some(path) => path.display().to_string(),
            None => "Not saved yet".to_string(),
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label("Seed").on_hover_text(
                "Every random process in the pipeline (noise, dropouts, jitter) derives from it: \
                 the same file and seed render identically.",
            );
            let seed = doc.graph().seed();
            if let Some(new) = seed_field(
                ui,
                self.seed
                    .for_key(&format!("pipeline {seed}"), &seed.to_string()),
            ) {
                doc.set_seed(new);
            }
        });
        ui.add_space(8.0);
        ui.weak(
            "Select a node to edit its parameters. Add modules from the palette, or right-click \
             the graph.",
        );
    }

    fn node(&mut self, ui: &mut Ui, doc: &mut Document, registry: &Registry, id: NodeId) {
        let node = doc.graph().node(id).expect("checked by the caller").clone();
        let Ok(descriptor) = registry.get(&node.type_id) else {
            ui.label(format!("Unknown module type `{}`", node.type_id));
            return;
        };

        // Name.
        let key = format!("{}", id.0);
        let draft = self.label.for_key(&key, &node.label);
        let response = ui.add(
            egui::TextEdit::singleline(&mut draft.text)
                .font(egui::TextStyle::Heading)
                .desired_width(f32::INFINITY),
        );
        if response.lost_focus() && draft.text != node.label {
            match doc.rename(id, &draft.text) {
                Ok(()) => draft.error = None,
                Err(e) => {
                    draft.error = Some(e);
                    draft.text = node.label.clone();
                }
            }
        }
        if let Some(e) = &draft.error {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
        ui.label(egui::RichText::new(descriptor.name).strong())
            .on_hover_text(descriptor.type_id);
        ui.label(descriptor.description);
        ui.add_space(6.0);

        // Presets.
        ui.horizontal(|ui| {
            if !descriptor.presets.is_empty() {
                ui.label("Preset");
                let current = doc.matching_preset(registry, id);
                let shown = current
                    .and_then(|p| descriptor.presets.iter().find(|q| q.id == p))
                    .map_or("Custom", |p| p.name);
                let mut choice = None;
                egui::ComboBox::from_id_salt(("preset", id.0))
                    .selected_text(shown)
                    .width(220.0)
                    .truncate()
                    .show_ui(ui, |ui| {
                        for preset in &descriptor.presets {
                            if ui
                                .selectable_label(current == Some(preset.id), preset.name)
                                .on_hover_text(preset.description)
                                .clicked()
                            {
                                choice = Some(preset.id);
                            }
                        }
                    });
                if let Some(preset) = choice
                    && let Err(e) = doc.apply_preset(registry, id, preset)
                {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                }
            }
            let all_default = node
                .params
                .specs()
                .iter()
                .all(|s| node.params.get(s.id) == Some(&s.default));
            if ui
                .add_enabled(!all_default, egui::Button::new("Reset all"))
                .on_hover_text("Set every parameter back to its default")
                .clicked()
            {
                doc.reset_all(id);
            }
        });
        // Simple or Detailed, where the module has macros.
        let simple = !descriptor.macros.is_empty()
            && (self.simple_by_default != self.switched.contains(&id));
        if !descriptor.macros.is_empty() {
            ui.horizontal(|ui| {
                let mut choose = |ui: &mut Ui, to_simple: bool, text: &str, hover: &str| {
                    if ui
                        .selectable_label(simple == to_simple, text)
                        .on_hover_text(hover)
                        .clicked()
                        && simple != to_simple
                        && !self.switched.remove(&id)
                    {
                        self.switched.insert(id);
                    }
                };
                choose(
                    ui,
                    true,
                    "Simple",
                    "A few scales from 0 (pristine) to 7 (ruined), each setting a group of the \
                     detailed parameters",
                );
                choose(ui, false, "Detailed", "Every parameter");
            });
        }
        ui.separator();

        let specs = node.params.specs().to_vec();
        self.seeds.resize_with(specs.len(), Draft::default);
        // Parameters that don't apply with the others' values (the DAC's in pure analog mode,
        // ProRes's with x264) aren't shown; their values stay.
        let applies: Vec<bool> = specs.iter().map(|s| node.params.applies(s.id)).collect();
        let basic: Vec<usize> = (0..specs.len())
            .filter(|&i| applies[i] && !specs[i].advanced)
            .collect();
        let advanced: Vec<usize> = (0..specs.len())
            .filter(|&i| applies[i] && specs[i].advanced)
            .collect();
        let presets = &descriptor.presets;
        if simple {
            // The key modes (tape speed, deck), then the macros.
            let keys: Vec<usize> = basic
                .iter()
                .copied()
                .filter(|&i| specs[i].hints.key)
                .collect();
            if !keys.is_empty() {
                self.groups(ui, doc, id, &specs, &keys, presets);
                ui.add_space(6.0);
            }
            for m in &descriptor.macros {
                macro_row(ui, doc, registry, id, &node.params, m);
                ui.add_space(6.0);
            }
            return;
        }
        self.groups(ui, doc, id, &specs, &basic, presets);
        if !advanced.is_empty() {
            ui.add_space(6.0);
            egui::CollapsingHeader::new("Advanced")
                .id_salt(("advanced", id.0))
                .show(ui, |ui| {
                    self.groups(ui, doc, id, &specs, &advanced, presets)
                });
        }
    }

    /// The parameters `which` (indices into `specs`), under their group headings in the order
    /// the groups first appear.
    fn groups(
        &mut self,
        ui: &mut Ui,
        doc: &mut Document,
        id: NodeId,
        specs: &[ParamSpec],
        which: &[usize],
        presets: &[Preset],
    ) {
        let mut groups: Vec<&str> = Vec::new();
        for &i in which {
            if !groups.contains(&specs[i].group) {
                groups.push(specs[i].group);
            }
        }
        for group in groups {
            if !group.is_empty() {
                ui.add_space(4.0);
                ui.strong(group);
            }
            egui::Grid::new(("params", id.0, group, which.first()))
                .num_columns(3)
                // The same name column in every group, so the editors line up.
                .min_col_width(150.0)
                .spacing([8.0, 4.0])
                .striped(true)
                .show(ui, |ui| {
                    for &i in which.iter().filter(|&&i| specs[i].group == group) {
                        self.row(ui, doc, id, &specs[i], i, presets);
                        ui.end_row();
                    }
                });
        }
    }

    /// One parameter: name, editor (with its typical range under it), reset button.
    fn row(
        &mut self,
        ui: &mut Ui,
        doc: &mut Document,
        id: NodeId,
        spec: &ParamSpec,
        index: usize,
        presets: &[Preset],
    ) {
        let Some((type_id, params)) = doc
            .graph()
            .node(id)
            .map(|n| (n.type_id.clone(), n.params.clone()))
        else {
            return;
        };
        let Some(value) = params.get(spec.id).cloned() else {
            return;
        };
        let hover = hover_text(spec, presets);
        let name = ui.label(spec.name).on_hover_text(&hover).id;
        let mut new = None;
        // The typical range goes under the editor, so the column keeps its width.
        ui.vertical(|ui| {
            // A fixed width, so the reset buttons line up across the groups' grids.
            ui.set_width(EDITOR_WIDTH);
            ui.spacing_mut().item_spacing.y = 0.0;
            new = editor(
                ui,
                &type_id,
                &params,
                spec,
                &value,
                &mut self.seeds[index],
                (id.0, spec.id),
                name,
            );
            if new.is_none() {
                new = guide_ticks(ui, spec, &value, name);
            }
            if let Some(line) = range_line(spec, &value) {
                let text = egui::RichText::new(line).small();
                if spec.atypical(&value) {
                    ui.label(text.color(ui.visuals().warn_fg_color))
                        .on_hover_text("Outside the typical range (allowed, to exaggerate)");
                } else {
                    ui.label(text.weak());
                }
            }
        });
        if let Some(new) = new {
            // The editors only produce valid values.
            let _ = doc.set_param(id, spec.id, new);
        }
        let changed = value != spec.default;
        if ui
            .add_enabled(changed, egui::Button::new("⟲").small())
            .on_hover_text(format!(
                "Reset to the default ({})",
                value_text(spec, &spec.default)
            ))
            .clicked()
        {
            doc.reset_param(id, spec.id);
        }
    }
}

/// The width of the parameter editors' column.
const EDITOR_WIDTH: f32 = 260.0;

/// The editing widget for one value of a `type_id` node; returns a new value when the user
/// changed it. `name` is the parameter's name label, which names the widget for screen readers.
#[allow(clippy::too_many_arguments)]
fn editor(
    ui: &mut Ui,
    type_id: &str,
    params: &Params,
    spec: &ParamSpec,
    value: &ParamValue,
    draft: &mut Draft,
    salt: (u32, &str),
    name: egui::Id,
) -> Option<ParamValue> {
    match (spec.kind, value) {
        (ParamKind::Float { min, max, unit }, ParamValue::Float(v)) => {
            let mut x = *v;
            let (format, parse) = number_text(spec, unit.suffix());
            let slider = egui::Slider::new(&mut x, min..=max)
                .custom_formatter(format)
                .custom_parser(parse)
                .logarithmic(min > 0.0 && max / min >= 100.0)
                .clamping(egui::SliderClamping::Always);
            (ui.add(slider).labelled_by(name).changed() && x != *v).then_some(ParamValue::Float(x))
        }
        (ParamKind::Int { min, max, unit }, ParamValue::Int(v)) => {
            let mut x = *v;
            let (format, parse) = number_text(spec, unit.suffix());
            let changed = if max.saturating_sub(min) <= 10_000 {
                ui.add(
                    egui::Slider::new(&mut x, min..=max)
                        .custom_formatter(format)
                        .custom_parser(parse),
                )
                .labelled_by(name)
                .changed()
            } else {
                ui.add(
                    egui::DragValue::new(&mut x)
                        .range(min..=max)
                        .custom_formatter(format)
                        .custom_parser(parse),
                )
                .labelled_by(name)
                .changed()
            };
            (changed && x != *v).then_some(ParamValue::Int(x.clamp(min, max)))
        }
        (ParamKind::Enum { options }, ParamValue::Enum(v)) => {
            let shown = options
                .iter()
                .find(|o| o.id == v)
                .map_or(v.as_str(), |o| o.label);
            let mut choice = None;
            // Options this build can't use (a codec FFmpeg lacks) are greyed out with the
            // reason; a current value that is one of them is marked.
            let unavailable = |option: &str| option_unavailable(type_id, spec.id, option);
            // Options that don't apply with the other values (a ProRes profile with x264) aren't
            // listed; the current one always is, marked if it doesn't apply (a file from
            // elsewhere: editing resets such values).
            let inapplicable = |option: &str| {
                (!params.option_applies(spec.id, option)).then(|| {
                    let when = spec.hints.options.iter().find(|(o, _)| *o == option);
                    when.map_or_else(String::new, |(_, w)| {
                        format!("Only with {}", w.describe(params.specs()))
                    })
                })
            };
            let (selected, hover) = match unavailable(v).or_else(|| inapplicable(v)) {
                Some(why) => (
                    egui::RichText::new(format!("⚠ {shown}")).color(ui.visuals().warn_fg_color),
                    format!("{shown}\n\n{why}"),
                ),
                None => (egui::RichText::new(shown), shown.to_string()),
            };
            // Long labels are cut short (shown in full on hover and in the list), so the row
            // keeps its width.
            egui::ComboBox::from_id_salt(salt)
                .selected_text(selected)
                .width(EDITOR_WIDTH)
                .truncate()
                .show_ui(ui, |ui| {
                    for o in options {
                        if o.id != v && inapplicable(o.id).is_some() {
                            continue;
                        }
                        let why = unavailable(o.id);
                        let response = ui
                            .add_enabled(
                                why.is_none() || o.id == v,
                                egui::Button::selectable(o.id == v, o.label),
                            )
                            .on_disabled_hover_text(why.unwrap_or_default());
                        if response.clicked() && o.id != v {
                            choice = Some(ParamValue::Enum(o.id.to_string()));
                        }
                    }
                })
                .response
                .labelled_by(name)
                .on_hover_text(hover);
            choice
        }
        (ParamKind::Bool, ParamValue::Bool(v)) => {
            let mut x = *v;
            ui.checkbox(&mut x, "")
                .changed()
                .then_some(ParamValue::Bool(x))
        }
        (ParamKind::Seed, ParamValue::Seed(v)) => {
            let key = format!("{salt:?}");
            seed_field(ui, draft.for_key(&key, &v.to_string())).map(ParamValue::Seed)
        }
        (ParamKind::Path { role, extensions }, ParamValue::Path(v)) => {
            let mut text = v.clone();
            let mut new = None;
            ui.horizontal(|ui| {
                let edit = egui::TextEdit::singleline(&mut text)
                    .hint_text("not set")
                    .desired_width(200.0);
                if ui.add(edit).labelled_by(name).changed() {
                    new = Some(ParamValue::Path(text.clone()));
                }
                if ui.button("…").on_hover_text("Choose a file").clicked()
                    && let Some(path) = pick_file(role, extensions, v)
                {
                    new = Some(ParamValue::Path(path));
                }
            });
            new
        }
        _ => {
            ui.label(value.to_string());
            None
        }
    }
}

/// A seed: a text field (a `u64` doesn't fit a slider) and a button for a new random one.
/// Returns the new seed when it changed and is valid.
pub(crate) fn seed_field(ui: &mut Ui, draft: &mut Draft) -> Option<u64> {
    let mut new = None;
    ui.horizontal(|ui| {
        let response = ui.add(egui::TextEdit::singleline(&mut draft.text).desired_width(170.0));
        if response.changed() {
            match draft.text.trim().parse::<u64>() {
                Ok(seed) => {
                    draft.error = None;
                    new = Some(seed);
                }
                Err(_) => draft.error = Some("a whole number from 0".into()),
            }
        }
        if ui.button("🎲").on_hover_text("A new random seed").clicked() {
            let seed = random_seed();
            draft.text = seed.to_string();
            draft.error = None;
            new = Some(seed);
        }
        if let Some(e) = &draft.error {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
    });
    new
}

/// A seed from the clock (the GUI has no other randomness).
pub fn random_seed() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    // SplitMix64, so seeds picked close together differ in every bit.
    let mut z = nanos.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Asks for a file: one to open for an input path, one to save for an output path.
pub(crate) fn pick_file(role: PathRole, extensions: &[&str], current: &str) -> Option<String> {
    let mut dialog = rfd::FileDialog::new();
    if !extensions.is_empty() {
        let name = match role {
            PathRole::Input => "Supported files",
            PathRole::Output => "Supported formats",
        };
        dialog = dialog.add_filter(name, extensions);
    }
    let current = std::path::Path::new(current);
    if let Some(dir) = current.parent().filter(|d| d.is_dir()) {
        dialog = dialog.set_directory(dir);
    }
    if let Some(name) = current.file_name() {
        dialog = dialog.set_file_name(name.to_string_lossy());
    }
    let path = match role {
        PathRole::Input => dialog.pick_file(),
        PathRole::Output => dialog.save_file(),
    }?;
    Some(path.to_string_lossy().into_owned())
}

fn suffix(unit: &str) -> String {
    if unit.is_empty() {
        String::new()
    } else {
        format!(" {unit}")
    }
}

/// A value for display, with its unit.
/// A value as the panel shows it: the option's label, the number with its unit, the special
/// value's meaning.
pub fn value_text(spec: &ParamSpec, value: &ParamValue) -> String {
    if let Some(label) = spec.special_label(value) {
        return label.to_string();
    }
    match (spec.kind, value) {
        (_, ParamValue::Path(p)) if p.is_empty() => "not set".to_string(),
        (ParamKind::Enum { options }, ParamValue::Enum(v)) => options
            .iter()
            .find(|o| o.id == v)
            .map_or_else(|| v.clone(), |o| o.label.to_string()),
        (ParamKind::Float { unit, .. } | ParamKind::Int { unit, .. }, _) => {
            format!("{value}{}", suffix(unit.suffix()))
        }
        _ => value.to_string(),
    }
}

/// A number's text in its editor: the special value's label ("as it comes") instead of the
/// number, else the number and its unit; and the parser back (either form).
#[allow(clippy::type_complexity)]
fn number_text(
    spec: &ParamSpec,
    unit: &'static str,
) -> (
    impl 'static + Fn(f64, std::ops::RangeInclusive<usize>) -> String,
    impl 'static + Fn(&str) -> Option<f64>,
) {
    let special = spec.hints.special;
    let format = move |v: f64, decimals: std::ops::RangeInclusive<usize>| match special {
        Some(s) if v == s.value => s.label.to_string(),
        _ => format!(
            "{}{}",
            egui::emath::format_with_decimals_in_range(v, decimals),
            suffix(unit)
        ),
    };
    let parse = move |text: &str| {
        let text = text.trim();
        if let Some(s) = special
            && text.eq_ignore_ascii_case(s.label)
        {
            return Some(s.value);
        }
        text.strip_suffix(unit)
            .unwrap_or(text)
            .trim()
            .parse::<f64>()
            .ok()
    };
    (format, parse)
}

/// `typical 3–5.5 MHz · 0: as it comes`, under a numeric editor (`None` without either). The
/// special value's meaning is left out while the editor shows it.
fn range_line(spec: &ParamSpec, value: &ParamValue) -> Option<String> {
    let unit = match spec.kind {
        ParamKind::Float { unit, .. } | ParamKind::Int { unit, .. } => unit.suffix(),
        _ => return None,
    };
    let mut parts = Vec::new();
    if let Some((low, high)) = spec.hints.typical {
        parts.push(format!("typical {low}–{high}{}", suffix(unit)));
    }
    if let Some(special) = spec
        .hints
        .special
        .filter(|_| spec.special_label(value).is_none())
    {
        parts.push(format!("{}: {}", special.value, special.label));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The value guide's anchors as ticks under a numeric slider, where the slider puts their
/// values: hovering shows the nearest one's text, clicking sets it. The tick of the anchor
/// that describes the current value is drawn strong. `None` without a guide, or unless one was
/// clicked.
fn guide_ticks(
    ui: &mut Ui,
    spec: &ParamSpec,
    value: &ParamValue,
    name: egui::Id,
) -> Option<ParamValue> {
    let guide = spec.hints.guide;
    let (min, max, log) = match spec.kind {
        ParamKind::Float { min, max, .. } => (min, max, min > 0.0 && max / min >= 100.0),
        ParamKind::Int { min, max, .. } if max.saturating_sub(min) <= 10_000 => {
            (min as f64, max as f64, false)
        }
        _ => return None,
    };
    if guide.is_empty() || max <= min {
        return None;
    }
    // The slider's rail: its handle's centre runs over the rail less the handle's radius.
    let width = ui.spacing().slider_width;
    let radius = ui.spacing().interact_size.y / 2.5;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 7.0), egui::Sense::click());
    let response = response.labelled_by(name);
    let t = |v: f64| {
        if log {
            ((v / min).ln() / (max / min).ln()).clamp(0.0, 1.0)
        } else {
            ((v - min) / (max - min)).clamp(0.0, 1.0)
        }
    };
    let x = |v: f64| rect.left() + radius + (width - 2.0 * radius) * t(v) as f32;
    let current = spec.guide_anchor(value).map(|(v, _)| v);
    let visuals = ui.visuals();
    for (v, _) in guide {
        let strong = current == Some(*v);
        let colour = if strong {
            visuals.strong_text_color()
        } else {
            visuals.weak_text_color()
        };
        let top = if strong { rect.top() } else { rect.top() + 2.0 };
        ui.painter().line_segment(
            [egui::pos2(x(*v), top), egui::pos2(x(*v), rect.bottom())],
            egui::Stroke::new(if strong { 2.0 } else { 1.0 }, colour),
        );
    }
    let nearest = |pointer: egui::Pos2| {
        guide.iter().min_by(|a, b| {
            (x(a.0) - pointer.x)
                .abs()
                .total_cmp(&(x(b.0) - pointer.x).abs())
        })
    };
    let pointed = response.hover_pos().and_then(nearest).copied();
    let clicked = response.clicked();
    if let Some((v, text)) = pointed {
        let shown = value_text(spec, &numeric_value(spec, v));
        response.on_hover_text(format!("{shown}: {text}\n\nClick to set it"));
    }
    clicked
        .then_some(pointed)
        .flatten()
        .map(|(v, _)| numeric_value(spec, v))
        .filter(|v| v != value)
}

/// `v` as a value of numeric parameter `spec`.
fn numeric_value(spec: &ParamSpec, v: f64) -> ParamValue {
    match spec.kind {
        ParamKind::Int { .. } => ParamValue::Int(v.round() as i64),
        _ => ParamValue::Float(v),
    }
}

/// The tooltip of a parameter's name: its description, what it looks like, its cause, its
/// value guide, what the presets set it to, its id.
/// A macro (#142): its name, the level the node is at (or Custom), eight level buttons with
/// what each looks like on hover, and the current level's description.
fn macro_row(
    ui: &mut Ui,
    doc: &mut Document,
    registry: &Registry,
    id: NodeId,
    params: &Params,
    m: &Macro,
) {
    let current = m.level(params);
    ui.horizontal(|ui| {
        ui.strong(m.name).on_hover_text(m.description);
        match current {
            Some(level) => ui.label(format!("{level}: {}", m.levels[level].label)),
            None => ui
                .weak("Custom")
                .on_hover_text("The detailed settings were changed: pick a level to reset them"),
        };
    });
    let mut chosen = None;
    ui.horizontal(|ui| {
        for (level, l) in m.levels.iter().enumerate() {
            let button = egui::Button::selectable(current == Some(level), level.to_string())
                .min_size(egui::vec2(28.0, 0.0));
            if ui
                .add(button)
                .on_hover_text(format!("{level}: {}\n\n{}", l.label, l.text))
                .clicked()
            {
                chosen = Some(level);
            }
        }
    });
    if let Some(level) = current {
        ui.weak(m.levels[level].text);
    }
    if let Some(level) = chosen
        && let Err(e) = doc.apply_macro(registry, id, m.id, level)
    {
        ui.colored_label(ui.visuals().error_fg_color, e);
    }
}

fn hover_text(spec: &ParamSpec, presets: &[Preset]) -> String {
    let mut text = spec.description.to_string();
    let h = &spec.hints;
    for (label, part) in [("Looks like", h.looks_like), ("Cause", h.cause)] {
        if let Some(part) = part {
            text.push_str(&format!("\n\n{label}: {part}"));
        }
    }
    if !h.guide.is_empty() {
        text.push_str("\n\nWhat values do:");
        for (v, what) in h.guide {
            let shown = value_text(spec, &numeric_value(spec, *v));
            text.push_str(&format!("\n{shown}: {what}"));
        }
    }
    let set: Vec<String> = presets
        .iter()
        .filter_map(|p| {
            let (_, value) = p.values.iter().find(|(id, _)| *id == spec.id)?;
            Some(format!("{}: {}", p.name, value_text(spec, value)))
        })
        .collect();
    if !set.is_empty() {
        text.push_str("\n\nPresets:\n");
        text.push_str(&set.join("\n"));
    }
    if !text.is_empty() {
        text.push_str("\n\n");
    }
    text.push_str(spec.id);
    text
}

/// The formats the live check negotiated on the node's ports.
fn signals(ui: &mut Ui, id: NodeId, ports: &Ports, checked: &Checked) {
    if ports.inputs.is_empty() && ports.outputs.is_empty() {
        return;
    }
    ui.add_space(8.0);
    egui::CollapsingHeader::new("Signals")
        .id_salt(("signals", id.0))
        .default_open(true)
        .show(ui, |ui| {
            let rows = ports
                .inputs
                .iter()
                .enumerate()
                .map(|(i, p)| ("In", p, checked.input(id, i)))
                .chain(
                    ports
                        .outputs
                        .iter()
                        .enumerate()
                        .map(|(i, p)| ("Out", p, checked.output(id, i))),
                );
            egui::Grid::new(("signals", id.0))
                .num_columns(2)
                .spacing([8.0, 4.0])
                .show(ui, |ui| {
                    for (what, port, format) in rows {
                        ui.label(format!("{what}: {}", port.name));
                        match format {
                            Some(f) => ui.label(f.short()).on_hover_text(f.to_string()),
                            None => {
                                ui.weak(format!("{} (not connected or not checked)", port.kind))
                            }
                        };
                        ui.end_row();
                    }
                });
        });
}
