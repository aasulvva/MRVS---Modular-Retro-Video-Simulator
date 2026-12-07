//! The node editor: an [`egui_snarl`] view of the document's [`Graph`].
//!
//! The graph is the source of truth. Each frame [`GraphView::show`] first brings the snarl in
//! line with it (nodes added or removed, positions and connections changed by undo, open or the
//! panels), shows it, then copies node moves back. Every connection the user draws goes through
//! [`Document::connect`], which refuses wrong ones with the reason.
//!
//! **Selection** is the view's own: egui-snarl 0.12 selects a node only on Shift+click or with a
//! rubber band, never on a plain click. A press on a node selects it (Shift adds or removes it),
//! a press on the background clears the selection, and a rubber band's result is taken over.
//!
//! **What the live check found** shows on the graph: the format negotiated on each port next to
//! its name, the signal form (composite, S-Video, YPbPr…) on each analog connection, and each
//! node's notices. The node's key modes (VHS's tape speed) show in its body. The port formats
//! and connection labels can be turned off (View menu).

use std::collections::{BTreeMap, BTreeSet};

use egui::{Color32, Pos2, Stroke, Ui};
use egui_snarl::ui::{
    AnyPins, PinInfo, PinPlacement, PinShape, SelectionStyle, SnarlPin, SnarlStyle, SnarlViewer,
    SnarlWidget,
};
use egui_snarl::{InPin, InPinId, OutPin, OutPinId, Snarl};
use mrvs_core::graph::{Edge, Graph, NodeId};
use mrvs_core::module::{Category, Params, Ports, Registry};
use mrvs_core::signal::{SignalFormat, SignalKind};

use crate::document::Document;
use crate::live_check::Checked;
use crate::params_panel::value_text;

/// The automatic layout's column and row spacing.
const COLUMN: f32 = 360.0;
const ROW: f32 = 200.0;

/// How wide a node's key modes may run before they wrap.
const BODY_WIDTH: f32 = 200.0;

/// The id of the snarl widget (for its selection).
const SNARL_ID: &str = "mrvs-pipeline";

/// The colour of a signal kind's pins and wires.
pub fn kind_colour(kind: SignalKind) -> Color32 {
    match kind {
        SignalKind::DigitalVideo => Color32::from_rgb(0x4c, 0x9b, 0xe8),
        SignalKind::AnalogVideo => Color32::from_rgb(0xf0, 0x9a, 0x3e),
        SignalKind::RawVideo => Color32::from_rgb(0x5c, 0xc0, 0x7a),
        SignalKind::DigitalAudio => Color32::from_rgb(0x9b, 0x7b, 0xe0),
        SignalKind::AnalogAudio => Color32::from_rgb(0xe0, 0x60, 0x7e),
    }
}

/// The pin shape of a signal kind (so kinds differ by more than colour): square for digital,
/// round for analog, video and audio alike (the colour tells them apart), a triangle for a
/// bitstream.
fn kind_shape(kind: SignalKind) -> PinShape {
    match kind {
        SignalKind::DigitalVideo | SignalKind::DigitalAudio => PinShape::Square,
        SignalKind::AnalogVideo | SignalKind::AnalogAudio => PinShape::Circle,
        SignalKind::RawVideo => PinShape::Triangle,
    }
}

/// Something the user asked for from a node's or the graph's menu, done after the frame.
#[derive(Debug, Clone)]
pub enum Action {
    Rename(NodeId),
    Duplicate(NodeId),
    Delete(NodeId),
}

/// The ports of each node, made by instantiating its module (factories are cheap), refreshed
/// when its type or parameters change.
#[derive(Default)]
struct PortCache {
    nodes: BTreeMap<NodeId, (String, Params, Result<Ports, String>)>,
}

impl PortCache {
    fn update(&mut self, graph: &Graph, registry: &Registry) {
        self.nodes.retain(|id, _| graph.node(*id).is_some());
        for (id, node) in graph.nodes() {
            let fresh = self
                .nodes
                .get(&id)
                .is_some_and(|(t, p, _)| *t == node.type_id && *p == node.params);
            if !fresh {
                let ports = registry
                    .instantiate(&node.type_id, &node.params)
                    .map(|m| m.ports())
                    .map_err(|e| e.to_string());
                self.nodes
                    .insert(id, (node.type_id.clone(), node.params.clone(), ports));
            }
        }
    }

    fn get(&self, id: NodeId) -> Option<&Ports> {
        self.nodes.get(&id).and_then(|(_, _, p)| p.as_ref().ok())
    }

    fn error(&self, id: NodeId) -> Option<&str> {
        self.nodes
            .get(&id)
            .and_then(|(_, _, p)| p.as_ref().err())
            .map(String::as_str)
    }
}

/// The editor's view state.
pub struct GraphView {
    snarl: Snarl<NodeId>,
    to_snarl: BTreeMap<NodeId, egui_snarl::NodeId>,
    /// Where each node was last put (from the graph, or moved by the user and copied back).
    placed: BTreeMap<NodeId, Pos2>,
    ports: PortCache,
    /// The ports of every module type with its defaults, for the dropped-wire menu.
    type_ports: BTreeMap<&'static str, Ports>,
    style: SnarlStyle,
    /// Fit the view to the graph on the next frame.
    fit: bool,
    /// The editor's area when the view was last fitted, while the user hasn't panned or zoomed
    /// since: when the area changes (the parameter panel appears or is resized) the view is
    /// fitted again.
    fitted: Option<egui::Rect>,
    /// The selected nodes, in the order they were selected.
    selected: Vec<NodeId>,
    /// Snarl's own selection as last seen, to notice when a rubber band changes it.
    snarl_selected: Vec<NodeId>,
    /// Show the negotiated format next to each port.
    pub show_formats: bool,
    /// Label analog connections with their signal form.
    pub show_forms: bool,
    /// The node the preview shows, marked on it.
    pub previewed: Option<NodeId>,
    /// The node the preview compares it with (B).
    pub compared: Option<NodeId>,
}

impl GraphView {
    pub fn new(registry: &Registry) -> Self {
        let type_ports = registry
            .iter()
            .filter_map(|d| {
                let module = (d.factory)(&Params::defaults(&d.params)).ok()?;
                Some((d.type_id, module.ports()))
            })
            .collect();
        let style = SnarlStyle {
            pin_placement: Some(PinPlacement::Edge),
            // Inputs, the key modes, then outputs, stacked: the key modes and the port formats
            // make a node taller rather than wider.
            node_layout: Some(egui_snarl::ui::NodeLayout::sandwich()),
            collapsible: Some(true),
            // Snarl's selection isn't the one shown (see the module docs); `node_frame` draws ours.
            select_style: Some(SelectionStyle {
                fill: Color32::TRANSPARENT,
                stroke: Stroke::NONE,
                ..SelectionStyle::default()
            }),
            ..SnarlStyle::new()
        };
        GraphView {
            snarl: Snarl::new(),
            to_snarl: BTreeMap::new(),
            placed: BTreeMap::new(),
            ports: PortCache::default(),
            type_ports,
            style,
            fit: true,
            fitted: None,
            selected: Vec::new(),
            snarl_selected: Vec::new(),
            show_formats: true,
            show_forms: true,
            previewed: None,
            compared: None,
        }
    }

    /// Fits the view to the whole graph on the next frame (after opening a pipeline). A
    /// double-click on the background does the same.
    pub fn fit(&mut self) {
        self.fit = true;
    }

    /// The nodes selected in the editor.
    /// A node's ports, as last built.
    pub fn ports(&self, id: NodeId) -> Option<&Ports> {
        self.ports.get(id)
    }

    pub fn selected(&self) -> &[NodeId] {
        &self.selected
    }

    /// Selects just `id` (or nothing).
    pub fn select(&mut self, id: Option<NodeId>) {
        self.selected = id.into_iter().collect();
    }

    /// Snarl's own selection (Shift+click, rubber band).
    fn snarl_selection(&self, ctx: &egui::Context) -> Vec<NodeId> {
        egui_snarl::ui::get_selected_nodes(egui::Id::new(SNARL_ID), ctx)
            .into_iter()
            .filter_map(|id| self.snarl.get_node(id).copied())
            .collect()
    }

    /// Where a node added from the palette goes: right of the rightmost node.
    pub fn next_position(graph: &Graph) -> [f32; 2] {
        graph
            .nodes()
            .filter_map(|(_, n)| n.position)
            .max_by(|a, b| a[0].total_cmp(&b[0]))
            .map_or([40.0, 80.0], |[x, y]| [x + COLUMN, y])
    }

    /// Shows the editor. Problems (a refused connection) go to `message`; menu choices come
    /// back as actions.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        doc: &mut Document,
        registry: &Registry,
        checked: &Checked,
        message: &mut Option<String>,
    ) -> Vec<Action> {
        self.ports.update(doc.graph(), registry);
        self.sync_from(doc.graph());
        self.selected.retain(|id| doc.graph().node(*id).is_some());
        // Where the primary button went down this frame, if it was in the editor and not on a
        // menu, popup or dialog over it (those are on higher layers than the editor's).
        let shift = ui.input(|i| i.modifiers.shift);
        let pressed = ui
            .input(|i| {
                i.pointer
                    .primary_pressed()
                    .then(|| i.pointer.interact_pos())
            })
            .flatten()
            .filter(|pos| {
                ui.max_rect().contains(*pos)
                    && ui
                        .ctx()
                        .layer_id_at(*pos)
                        .is_none_or(|layer| layer.order == egui::Order::Background)
            });
        let area = ui.max_rect();
        let moved = ui.input(|i| {
            let inside = i.pointer.latest_pos().is_some_and(|p| area.contains(p));
            inside
                && (i.smooth_scroll_delta != egui::Vec2::ZERO
                    || i.zoom_delta() != 1.0
                    || i.pointer.is_decidedly_dragging())
        });
        if moved {
            self.fitted = None;
        } else if self.fitted.is_some_and(|r| r != area) {
            self.fit = true;
        }
        let fit = std::mem::take(&mut self.fit).then(|| {
            self.fitted = Some(area);
            (area, bounds(doc.graph()))
        });
        let mut viewer = Viewer {
            doc,
            registry,
            ports: &self.ports,
            type_ports: &self.type_ports,
            message,
            actions: Vec::new(),
            fit: fit.and_then(|(view, nodes)| Some((view, nodes?))),
            pressed,
            hit: None,
            selected: &self.selected,
            highlight: ui.visuals().selection.stroke.color,
            warn: ui.visuals().warn_fg_color,
            checked,
            show_formats: self.show_formats,
            previewed: self.previewed,
            compared: self.compared,
            node_rects: BTreeMap::new(),
            in_pins: BTreeMap::new(),
            out_pins: BTreeMap::new(),
        };
        SnarlWidget::new()
            .id(egui::Id::new(SNARL_ID))
            .style(self.style)
            .show(&mut self.snarl, &mut viewer, ui);
        let actions = std::mem::take(&mut viewer.actions);
        let hit = viewer.hit;
        if self.show_forms {
            form_labels(ui, &viewer, area);
        }
        self.sync_back(doc.graph_mut());

        let snarl_selected = self.snarl_selection(ui.ctx());
        if pressed.is_some()
            && let Some(id) = hit
        {
            if !shift {
                self.selected = vec![id];
            } else if let Some(i) = self.selected.iter().position(|s| *s == id) {
                self.selected.remove(i);
            } else {
                self.selected.push(id);
            }
        } else if pressed.is_some() && !shift {
            // The background.
            self.selected.clear();
        } else if snarl_selected != self.snarl_selected && !snarl_selected.is_empty() {
            // A rubber band.
            self.selected = snarl_selected.clone();
        }
        self.snarl_selected = snarl_selected;
        actions
    }

    /// Brings the snarl in line with the graph.
    fn sync_from(&mut self, graph: &Graph) {
        let gone: Vec<NodeId> = self
            .to_snarl
            .keys()
            .filter(|id| graph.node(**id).is_none())
            .copied()
            .collect();
        for id in gone {
            if let Some(s) = self.to_snarl.remove(&id) {
                self.snarl.remove_node(s);
            }
            self.placed.remove(&id);
        }
        let auto = auto_layout(graph);
        for (id, node) in graph.nodes() {
            let want = node
                .position
                .map(|[x, y]| Pos2::new(x, y))
                .unwrap_or_else(|| auto[&id]);
            match self.to_snarl.get(&id) {
                None => {
                    let s = self.snarl.insert_node(want, id);
                    self.to_snarl.insert(id, s);
                    self.placed.insert(id, want);
                }
                Some(&s) if self.placed.get(&id) != Some(&want) => {
                    if let Some(info) = self.snarl.get_node_info_mut(s) {
                        info.pos = want;
                    }
                    self.placed.insert(id, want);
                }
                Some(_) => {}
            }
        }
        // Connections: the graph's, where the ports exist.
        let want: BTreeSet<(OutPinId, InPinId)> = graph
            .edges()
            .iter()
            .filter_map(|e| {
                let (from, to) = (self.ports.get(e.from)?, self.ports.get(e.to)?);
                (e.from_port < from.outputs.len() && e.to_port < to.inputs.len()).then(|| {
                    (
                        OutPinId {
                            node: self.to_snarl[&e.from],
                            output: e.from_port,
                        },
                        InPinId {
                            node: self.to_snarl[&e.to],
                            input: e.to_port,
                        },
                    )
                })
            })
            .collect();
        let have: BTreeSet<(OutPinId, InPinId)> = self.snarl.wires().collect();
        if want != have {
            for (out, inp) in &have {
                self.snarl.disconnect(*out, *inp);
            }
            for (out, inp) in want {
                self.snarl.connect(out, inp);
            }
        }
    }

    /// Copies nodes the user moved back into the graph.
    fn sync_back(&mut self, graph: &mut Graph) {
        for (&id, &s) in &self.to_snarl {
            let Some(info) = self.snarl.get_node_info(s) else {
                continue;
            };
            if self.placed.get(&id) != Some(&info.pos) {
                if let Some(node) = graph.node_mut(id) {
                    node.position = Some([info.pos.x, info.pos.y]);
                }
                self.placed.insert(id, info.pos);
            }
        }
    }
}

/// The area the graph's nodes cover, roughly (nodes are about 260 × 110 points), or `None` for
/// an empty graph.
fn bounds(graph: &Graph) -> Option<egui::Rect> {
    let auto = auto_layout(graph);
    graph
        .nodes()
        .map(|(id, n)| {
            n.position
                .map_or_else(|| auto[&id], |[x, y]| Pos2::new(x, y))
        })
        .map(|p| egui::Rect::from_min_size(p, egui::vec2(300.0, 150.0)))
        .reduce(|a, b| a.union(b))
}

/// Positions for nodes without one: a column per step from the sources, in id order.
fn auto_layout(graph: &Graph) -> BTreeMap<NodeId, Pos2> {
    let mut depth: BTreeMap<NodeId, usize> = graph.nodes().map(|(id, _)| (id, 0)).collect();
    // Longest path from a source, bounded so a cycle can't loop forever.
    for _ in 0..depth.len() {
        let mut changed = false;
        for e in graph.edges() {
            let (Some(&a), Some(&b)) = (depth.get(&e.from), depth.get(&e.to)) else {
                continue;
            };
            if b < a + 1 {
                depth.insert(e.to, a + 1);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut rows: BTreeMap<usize, usize> = BTreeMap::new();
    depth
        .into_iter()
        .map(|(id, d)| {
            let row = rows.entry(d).or_default();
            let pos = Pos2::new(40.0 + COLUMN * d as f32, 80.0 + ROW * *row as f32);
            *row += 1;
            (id, pos)
        })
        .collect()
}

struct Viewer<'a> {
    doc: &'a mut Document,
    registry: &'a Registry,
    ports: &'a PortCache,
    type_ports: &'a BTreeMap<&'static str, Ports>,
    message: &'a mut Option<String>,
    actions: Vec<Action>,
    /// The editor's screen area and the graph's bounds, when the view should fit the graph.
    fit: Option<(egui::Rect, egui::Rect)>,
    /// Where the primary button went down this frame, in the editor.
    pressed: Option<Pos2>,
    /// The topmost node under the pointer when it went down.
    hit: Option<NodeId>,
    selected: &'a [NodeId],
    /// The selection colour.
    highlight: Color32,
    /// The warning colour.
    warn: Color32,
    /// What the live check found.
    checked: &'a Checked,
    show_formats: bool,
    previewed: Option<NodeId>,
    compared: Option<NodeId>,
    /// Where things were drawn this frame, in graph coordinates: each node's rect, and the
    /// height of each input and output pin.
    node_rects: BTreeMap<NodeId, egui::Rect>,
    in_pins: BTreeMap<(NodeId, usize), f32>,
    out_pins: BTreeMap<(NodeId, usize), f32>,
}

impl Viewer<'_> {
    /// The values of the node's key-mode parameters that apply: `SP`, `Consumer deck`.
    fn key_modes(&self, id: NodeId) -> Vec<String> {
        let Some(node) = self.doc.graph().node(id) else {
            return Vec::new();
        };
        let params = &node.params;
        params
            .specs()
            .iter()
            .filter(|s| s.hints.key && params.applies(s.id))
            .filter_map(|s| {
                let value = params.get(s.id)?;
                Some(match value {
                    mrvs_core::module::ParamValue::Enum(_) => value_text(s, value),
                    mrvs_core::module::ParamValue::Bool(true) => s.name.to_string(),
                    mrvs_core::module::ParamValue::Bool(false) => return None,
                    _ => format!("{} {}", s.name, value_text(s, value)),
                })
            })
            .collect()
    }

    fn input_kind(&self, id: NodeId, port: usize) -> Option<SignalKind> {
        self.ports.get(id)?.inputs.get(port).map(|p| p.kind)
    }

    fn output_kind(&self, id: NodeId, port: usize) -> Option<SignalKind> {
        self.ports.get(id)?.outputs.get(port).map(|p| p.kind)
    }

    /// Adds a node of `type_id` at `pos` (graph coordinates).
    fn add(&mut self, type_id: &str, pos: Pos2) -> Option<NodeId> {
        match self.doc.add_node(self.registry, type_id, [pos.x, pos.y]) {
            Ok(id) => Some(id),
            Err(e) => {
                *self.message = Some(e);
                None
            }
        }
    }

    /// The add-node menu: module types by category, optionally only those `keep` accepts.
    /// Returns the chosen type.
    fn type_menu(&self, ui: &mut Ui, keep: impl Fn(&'static str) -> bool) -> Option<&'static str> {
        let mut chosen = None;
        let mut category: Option<Category> = None;
        let types: Vec<_> = self.registry.iter().filter(|d| keep(d.type_id)).collect();
        if types.is_empty() {
            ui.label("No module takes this signal.");
        }
        for (i, d) in types.iter().enumerate() {
            if category == Some(d.category) {
                continue;
            }
            category = Some(d.category);
            let group: Vec<_> = types[i..]
                .iter()
                .take_while(|t| t.category == d.category)
                .collect();
            ui.menu_button(crate::palette::category_name(d.category), |ui| {
                for t in group {
                    if ui.button(t.name).on_hover_text(t.description).clicked() {
                        chosen = Some(t.type_id);
                    }
                }
            });
        }
        chosen
    }
}

impl SnarlViewer<NodeId> for Viewer<'_> {
    fn node_frame(
        &mut self,
        default: egui::Frame,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        snarl: &Snarl<NodeId>,
    ) -> egui::Frame {
        let id = snarl[node];
        if self.selected.contains(&id) {
            default.stroke(Stroke::new(2.0, self.highlight))
        } else if self.checked.notices.contains_key(&id) {
            default.stroke(Stroke::new(1.5, self.warn))
        } else {
            default
        }
    }

    fn final_node_rect(
        &mut self,
        node: egui_snarl::NodeId,
        rect: egui::Rect,
        ui: &mut Ui,
        snarl: &mut Snarl<NodeId>,
    ) {
        // `rect` is in graph coordinates; the node's layer transform maps it to the screen.
        // Called bottom to top, so the last hit is the node on top.
        self.node_rects.insert(snarl[node], rect);
        let Some(pos) = self.pressed else { return };
        let on_screen = ui
            .ctx()
            .layer_transform_to_global(ui.layer_id())
            .map_or(rect, |t| t * rect);
        if on_screen.contains(pos) {
            self.hit = Some(snarl[node]);
        }
    }

    fn current_transform(
        &mut self,
        to_global: &mut egui::emath::TSTransform,
        _snarl: &mut Snarl<NodeId>,
    ) {
        if let Some((view, nodes)) = self.fit.take() {
            let nodes = nodes.expand(60.0);
            let scale = (view.width() / nodes.width())
                .min(view.height() / nodes.height())
                .clamp(0.3, 1.0);
            *to_global = egui::emath::TSTransform::new(
                view.center().to_vec2() - nodes.center().to_vec2() * scale,
                scale,
            );
        }
    }

    fn title(&mut self, node: &NodeId) -> String {
        self.doc
            .graph()
            .node(*node)
            .map_or_else(String::new, |n| n.label.clone())
    }

    fn inputs(&mut self, node: &NodeId) -> usize {
        self.ports.get(*node).map_or(0, |p| p.inputs.len())
    }

    fn outputs(&mut self, node: &NodeId) -> usize {
        self.ports.get(*node).map_or(0, |p| p.outputs.len())
    }

    fn show_input(
        &mut self,
        pin: &InPin,
        ui: &mut Ui,
        snarl: &mut Snarl<NodeId>,
    ) -> impl SnarlPin + 'static {
        let id = snarl[pin.id.node];
        let Some(port) = self.ports.get(id).and_then(|p| p.inputs.get(pin.id.input)) else {
            return PinInfo::default();
        };
        let format = self.checked.input(id, pin.id.input);
        let what = if port.optional {
            "optional input"
        } else {
            "input"
        };
        let hover = port_hover(what, port.name, port.kind, format);
        let rect = ui
            .horizontal(|ui| {
                ui.add(egui::Label::new(port.name).extend())
                    .on_hover_text(&hover);
                if self.show_formats
                    && let Some(format) = format
                {
                    ui.add(
                        egui::Label::new(egui::RichText::new(format.short()).small().weak())
                            .extend(),
                    )
                    .on_hover_text(&hover);
                }
            })
            .response
            .rect;
        self.in_pins.insert((id, pin.id.input), rect.center().y);
        let pin = PinInfo::default()
            .with_shape(kind_shape(port.kind))
            .with_wire_color(kind_colour(port.kind));
        // An optional input is drawn hollow: it may stay unconnected.
        if port.optional {
            pin.with_fill(Color32::TRANSPARENT)
                .with_stroke(egui::Stroke::new(1.5, kind_colour(port.kind)))
        } else {
            pin.with_fill(kind_colour(port.kind))
        }
    }

    fn show_output(
        &mut self,
        pin: &OutPin,
        ui: &mut Ui,
        snarl: &mut Snarl<NodeId>,
    ) -> impl SnarlPin + 'static {
        let id = snarl[pin.id.node];
        let Some(port) = self
            .ports
            .get(id)
            .and_then(|p| p.outputs.get(pin.id.output))
        else {
            return PinInfo::default();
        };
        let format = self.checked.output(id, pin.id.output);
        let hover = port_hover("output", port.name, port.kind, format);
        let rect = ui
            .horizontal(|ui| {
                if self.show_formats
                    && let Some(format) = format
                {
                    ui.add(
                        egui::Label::new(egui::RichText::new(format.short()).small().weak())
                            .extend(),
                    )
                    .on_hover_text(&hover);
                }
                ui.add(egui::Label::new(port.name).extend())
                    .on_hover_text(&hover);
            })
            .response
            .rect;
        self.out_pins.insert((id, pin.id.output), rect.center().y);
        PinInfo::default()
            .with_shape(kind_shape(port.kind))
            .with_fill(kind_colour(port.kind))
            .with_wire_color(kind_colour(port.kind))
    }

    fn show_header(
        &mut self,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        ui: &mut Ui,
        snarl: &mut Snarl<NodeId>,
    ) {
        let id = snarl[node];
        let Some(n) = self.doc.graph().node(id) else {
            return;
        };
        let descriptor = self.registry.get(&n.type_id).ok();
        let name = descriptor.map_or("?", |d| d.name);
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(egui::RichText::new(&n.label).strong()).extend());
            if name != n.label {
                ui.add(egui::Label::new(egui::RichText::new(name).weak()).extend());
            }
            if self.previewed == Some(id) {
                ui.label("👁").on_hover_text("In the preview");
            }
            if self.compared == Some(id) {
                ui.label(egui::RichText::new("B").strong())
                    .on_hover_text("In the preview, as B (compared with the node shown)");
            }
            if let Some(err) = self.ports.error(id) {
                ui.colored_label(ui.visuals().error_fg_color, "⚠")
                    .on_hover_text(err);
            } else if let Some(notices) = self.checked.notices.get(&id) {
                ui.colored_label(self.warn, "⚠")
                    .on_hover_text(notices.join("\n"));
            }
        })
        .response
        .on_hover_text(descriptor.map_or("", |d| d.description));
    }

    fn has_body(&mut self, node: &NodeId) -> bool {
        !self.key_modes(*node).is_empty()
    }

    fn show_body(
        &mut self,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        ui: &mut Ui,
        snarl: &mut Snarl<NodeId>,
    ) {
        let modes = self.key_modes(snarl[node]);
        ui.set_max_width(BODY_WIDTH);
        ui.add(egui::Label::new(egui::RichText::new(modes.join(" · ")).small()).wrap())
            .on_hover_text("The node's key modes (its parameters are in the panel)");
    }

    fn connect(&mut self, from: &OutPin, to: &InPin, snarl: &mut Snarl<NodeId>) {
        let (a, b) = (snarl[from.id.node], snarl[to.id.node]);
        match self
            .doc
            .connect(self.registry, a, from.id.output, b, to.id.input)
        {
            Ok(()) => {
                snarl.drop_inputs(to.id);
                snarl.connect(from.id, to.id);
            }
            Err(reason) => *self.message = Some(reason),
        }
    }

    fn disconnect(&mut self, from: &OutPin, to: &InPin, snarl: &mut Snarl<NodeId>) {
        let edge = Edge {
            from: snarl[from.id.node],
            from_port: from.id.output,
            to: snarl[to.id.node],
            to_port: to.id.input,
        };
        self.doc.disconnect(&edge);
        snarl.disconnect(from.id, to.id);
    }

    fn drop_outputs(&mut self, pin: &OutPin, snarl: &mut Snarl<NodeId>) {
        for remote in &pin.remotes {
            self.disconnect(pin, &snarl.in_pin(*remote), snarl);
        }
    }

    fn drop_inputs(&mut self, pin: &InPin, snarl: &mut Snarl<NodeId>) {
        for remote in &pin.remotes {
            self.disconnect(&snarl.out_pin(*remote), pin, snarl);
        }
    }

    fn has_graph_menu(&mut self, _pos: Pos2, _snarl: &mut Snarl<NodeId>) -> bool {
        true
    }

    fn show_graph_menu(&mut self, pos: Pos2, ui: &mut Ui, _snarl: &mut Snarl<NodeId>) {
        ui.label("Add a module");
        if let Some(type_id) = self.type_menu(ui, |_| true) {
            self.add(type_id, pos);
            ui.close();
        }
    }

    fn has_dropped_wire_menu(&mut self, _src: AnyPins, _snarl: &mut Snarl<NodeId>) -> bool {
        true
    }

    fn show_dropped_wire_menu(
        &mut self,
        pos: Pos2,
        ui: &mut Ui,
        src: AnyPins,
        snarl: &mut Snarl<NodeId>,
    ) {
        // Offer the module types that can take (or feed) the dragged signal, and connect the
        // new node to it.
        let (kind, from_output) = match src {
            AnyPins::Out(pins) => {
                let Some(pin) = pins.first() else { return };
                (self.output_kind(snarl[pin.node], pin.output), true)
            }
            AnyPins::In(pins) => {
                let Some(pin) = pins.first() else { return };
                (self.input_kind(snarl[pin.node], pin.input), false)
            }
        };
        let Some(kind) = kind else { return };
        let type_ports = self.type_ports;
        let first_port = |type_id: &str| {
            type_ports.get(type_id).and_then(|p| {
                let list = if from_output { &p.inputs } else { &p.outputs };
                list.iter().position(|port| port.kind == kind)
            })
        };
        ui.label(format!(
            "Add a module {} {kind}",
            if from_output { "taking" } else { "making" }
        ));
        let Some(type_id) = self.type_menu(ui, |t| first_port(t).is_some()) else {
            return;
        };
        ui.close();
        let Some(new) = self.add(type_id, pos) else {
            return;
        };
        let port = first_port(type_id).expect("offered only types with a matching port");
        let result = match src {
            AnyPins::Out(pins) => pins.iter().try_for_each(|pin| {
                self.doc
                    .connect(self.registry, snarl[pin.node], pin.output, new, port)
            }),
            AnyPins::In(pins) => pins.iter().try_for_each(|pin| {
                self.doc
                    .connect(self.registry, new, port, snarl[pin.node], pin.input)
            }),
        };
        if let Err(reason) = result {
            *self.message = Some(reason);
        }
        // The snarl picks the node and its connections up from the graph next frame.
    }

    fn has_node_menu(&mut self, _node: &NodeId) -> bool {
        true
    }

    fn show_node_menu(
        &mut self,
        node: egui_snarl::NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        ui: &mut Ui,
        snarl: &mut Snarl<NodeId>,
    ) {
        let id = snarl[node];
        if ui.button("Rename…").clicked() {
            self.actions.push(Action::Rename(id));
            ui.close();
        }
        if ui.button("Duplicate").clicked() {
            self.actions.push(Action::Duplicate(id));
            ui.close();
        }
        if ui.button("Delete").clicked() {
            self.actions.push(Action::Delete(id));
            ui.close();
        }
    }
}

/// A port's tooltip: its name, kind and the negotiated format in full.
fn port_hover(what: &str, name: &str, kind: SignalKind, format: Option<&SignalFormat>) -> String {
    match format {
        Some(format) => format!("{what}: {name}\n{format}"),
        None => format!("{what}: {name} {kind}"),
    }
}

/// Labels each analog connection with its signal form, at the middle of its wire.
fn form_labels(ui: &Ui, viewer: &Viewer<'_>, area: egui::Rect) {
    let layer = egui::LayerId::new(egui::Order::Background, egui::Id::new(SNARL_ID));
    let ctx = ui.ctx();
    let to_global = ctx.layer_transform_to_global(layer).unwrap_or_default();
    let painter = ctx
        .layer_painter(layer)
        .with_clip_rect(to_global.inverse() * area);
    let font = egui::TextStyle::Small.resolve(ui.style());
    let colour = kind_colour(SignalKind::AnalogVideo);
    for f in &viewer.checked.formats {
        let SignalFormat::AnalogVideo(format) = &f.format else {
            continue;
        };
        let e = f.edge;
        let (Some(from), Some(to), Some(&y0), Some(&y1)) = (
            viewer.node_rects.get(&e.from),
            viewer.node_rects.get(&e.to),
            viewer.out_pins.get(&(e.from, e.from_port)),
            viewer.in_pins.get(&(e.to, e.to_port)),
        ) else {
            continue;
        };
        let mid = egui::pos2((from.right() + to.left()) / 2.0, (y0 + y1) / 2.0);
        let mut text = format.form.name().to_string();
        if let Some(first) = text.get_mut(0..1) {
            first.make_ascii_uppercase();
        }
        let galley = painter.layout_no_wrap(text, font.clone(), colour);
        let rect = egui::Rect::from_center_size(mid, galley.size()).expand2(egui::vec2(4.0, 1.0));
        painter.rect(
            rect,
            3.0,
            ui.visuals().extreme_bg_color,
            Stroke::new(1.0, colour),
            egui::StrokeKind::Outside,
        );
        painter.galley(rect.center() - galley.size() / 2.0, galley, colour);
    }
}
