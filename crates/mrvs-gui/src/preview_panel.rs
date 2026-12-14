//! The preview panel under the graph (#25): the selected node's output (or a pinned one), a
//! timeline to scrub, frame and field stepping, and the preview's quality. The work is
//! `mrvs_frontend::preview`'s; this draws it.
//!
//! - **What it shows:** the selected node's first output (a sink shows what feeds it), or the
//!   pinned node's. It keeps the last one when nothing is selected. A node with several outputs
//!   gets a choice of port.
//! - **While it updates** after an edit, the last picture stays, dimmed, until the new one
//!   arrives.
//! - **Scopes** (a column on the right): the waveform monitor and the vectorscope
//!   ([`crate::scopes`]); clicking the picture narrows them to that line.
//! - **Full raster** (View, for `[ANALOG-VIDEO]` targets): every sample of every line, sync and burst
//!   included, with the dropouts tinted and the line, time and voltage under the pointer.
//! - **A/B:** keeps the node being previewed as B; select another (A) and the picture shows the
//!   two, split by a line you drag, or side by side. Both are the same frame.
//! - **Keys** (with the pointer over the panel): ← → a frame, Shift+← → a field, Home and End;
//!   Esc shows every line again.

use std::sync::Arc;

use egui::{
    Align2, Color32, FontId, Key, Rect, RichText, Sense, Stroke, TextureHandle, TextureOptions, Ui,
    pos2, vec2,
};
use mrvs_core::Rational;
use mrvs_core::graph::{Graph, NodeId, Quality};
use mrvs_core::module::{AudioLimit, Ports, Registry};
use mrvs_core::signal::SignalFormat;
use mrvs_frontend::preview::{AudioTap, Entry, Picture, Preview, Target};
use mrvs_frontend::scope::{frame_line_of_row, row_of_frame_line};

use crate::audio_meters;
use crate::cost::{cost_table, duration};
use crate::scopes::{Input, Scopes, describe_probe};

/// What the panel's main area shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum View {
    #[default]
    Picture,
    /// Every sample of an `[ANALOG-VIDEO]` target's lines.
    Raster,
}

/// The node kept as B, and its own preview of the same frame.
struct Compare {
    node: NodeId,
    preview: Preview,
    shown: Option<Shown>,
    side_by_side: bool,
    /// Where the split is, 0 (all B) to 1 (all A), across the picture.
    split: f32,
}

/// What the picture shows: a frame, or one field of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Position {
    frame: u64,
    /// The field (0 or 1, in the order captured) in field mode.
    field: Option<usize>,
}

/// The texture and what it was made from.
struct Shown {
    texture: TextureHandle,
    entry: Arc<Entry>,
    position: Position,
    aspect: f64,
}

pub struct PreviewPanel {
    preview: Preview,
    pinned: Option<NodeId>,
    /// The node shown last, and the port chosen on it.
    node: Option<NodeId>,
    port: usize,
    position: Position,
    /// Step and show fields rather than frames (interlaced material only).
    by_field: bool,
    quality: Quality,
    shown: Option<Shown>,
    view: View,
    pub scopes: Scopes,
    compare: Option<Compare>,
    registry: Arc<Registry>,
    ctx: egui::Context,
}

impl PreviewPanel {
    pub fn new(ctx: &egui::Context, registry: Registry) -> Self {
        let registry = Arc::new(registry);
        PreviewPanel {
            preview: new_preview(ctx, &registry),
            pinned: None,
            node: None,
            port: 0,
            position: Position {
                frame: 0,
                field: None,
            },
            by_field: false,
            quality: Quality::Full,
            shown: None,
            view: View::Picture,
            scopes: Scopes::default(),
            compare: None,
            registry,
            ctx: ctx.clone(),
        }
    }

    /// Shows the full raster or the picture.
    pub fn set_view(&mut self, view: View) {
        self.view = view;
    }

    /// The node kept as B, if comparing.
    pub fn compared(&self) -> Option<NodeId> {
        self.compare.as_ref().map(|c| c.node)
    }

    /// Keeps `node` as B (or stops comparing).
    pub fn compare_with(&mut self, node: Option<NodeId>) {
        self.compare = node.map(|node| Compare {
            node,
            preview: new_preview(&self.ctx, &self.registry),
            shown: None,
            side_by_side: false,
            split: 0.5,
        });
    }

    /// Whether B's picture is the frame wanted (for tests).
    #[doc(hidden)]
    pub fn compare_is_current(&self) -> bool {
        self.compare
            .as_ref()
            .is_some_and(|c| current(&c.preview, c.shown.as_ref(), self.position))
    }

    /// The preview's state (for tests).
    #[doc(hidden)]
    pub fn preview(&self) -> &Preview {
        &self.preview
    }

    /// The frame (and field) wanted (for tests).
    #[doc(hidden)]
    pub fn frame(&self) -> (u64, Option<usize>) {
        (self.position.frame, self.position.field)
    }

    /// Whether the picture is the frame wanted, as the graph is now (for tests).
    #[doc(hidden)]
    pub fn is_current(&self) -> bool {
        current(&self.preview, self.shown.as_ref(), self.position)
    }

    /// Stops previewing (the panel is closed): the running runs are cancelled.
    pub fn close(&mut self, graph: &Graph) {
        self.preview.update(graph, None, &[], self.quality, 0);
        if let Some(c) = &mut self.compare {
            c.preview.update(graph, None, &[], self.quality, 0);
        }
    }

    /// The node being previewed.
    pub fn previewed(&self) -> Option<NodeId> {
        self.target_node()
    }

    fn target_node(&self) -> Option<NodeId> {
        self.pinned.or(self.node)
    }

    /// Shows the panel. `graph` has its paths resolved; `ports` gives a node's ports; `limits`
    /// are the live check's audio limits, for the meters.
    pub fn show<'a>(
        &mut self,
        ui: &mut Ui,
        graph: &Graph,
        registry: &Registry,
        selected: Option<NodeId>,
        ports: impl Fn(NodeId) -> Option<&'a Ports>,
        limits: &[(NodeId, AudioLimit)],
    ) {
        if let Some(id) = selected
            && Some(id) != self.node
        {
            self.node = Some(id);
            self.port = 0;
        }
        if self.node.is_some_and(|id| graph.node(id).is_none()) {
            self.node = None;
        }
        if self.pinned.is_some_and(|id| graph.node(id).is_none()) {
            self.pinned = None;
        }
        let node = self.target_node();
        let outputs = node
            .and_then(&ports)
            .map(|p| p.outputs.clone())
            .unwrap_or_default();
        let target = node.and_then(|id| {
            if outputs.is_empty() {
                Target::for_node(graph, registry, id)
            } else {
                Some(Target {
                    node: id,
                    port: self.port.min(outputs.len() - 1),
                })
            }
        });

        let audio: Vec<AudioTap> = node
            .and_then(|id| Some(Target::audio_of(graph, id, ports(id)?)))
            .unwrap_or_default();
        let wake = self
            .preview
            .update(graph, target, &audio, self.quality, self.position.frame);
        if let Some(after) = wake {
            ui.ctx().request_repaint_after(after);
        }
        if self
            .compare
            .as_ref()
            .is_some_and(|c| graph.node(c.node).is_none())
        {
            self.compare = None;
        }
        if let Some(c) = &mut self.compare {
            let target = Target::for_node(graph, registry, c.node);
            if let Some(after) =
                c.preview
                    .update(graph, target, &[], self.quality, self.position.frame)
            {
                ui.ctx().request_repaint_after(after);
            }
        }
        let info = self.preview.info().cloned();
        let frames = info.as_ref().and_then(|i| i.frames);
        let interlaced = info.as_ref().is_some_and(|i| i.fields_per_frame == 2);
        let analog = info.as_ref().and_then(|i| match i.format {
            SignalFormat::AnalogVideo(f) => Some(f),
            _ => None,
        });
        let audio_target = info.as_ref().is_some_and(|i| {
            matches!(
                i.format,
                SignalFormat::DigitalAudio(_) | SignalFormat::AnalogAudio(_)
            )
        });
        if info.is_some() && analog.is_none() {
            self.view = View::Picture;
        }
        if audio_target {
            // No picture: the waveform of the block instead.
            self.shown = None;
        }
        if let Some(frames) = frames {
            self.position.frame = self.position.frame.min(frames.saturating_sub(1));
        }
        self.position.field =
            (self.by_field && interlaced).then(|| self.position.field.unwrap_or(0));

        // Toolbar: the status on the right first, so the controls wrap before they run under it.
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button("Cost", |ui| {
                    cost_table(ui, "preview-costs", self.preview.costs(), registry);
                })
                .response
                .on_hover_text("What each module cost in the preview's last run");
                if let Some(error) = self.preview.error() {
                    ui.colored_label(ui.visuals().error_fg_color, "Can't preview")
                        .on_hover_text(error);
                } else if !self.preview.has(self.position.frame) && target.is_some() {
                    ui.spinner();
                    ui.weak("Updating…");
                } else if let Some(t) = self.preview.updated_in() {
                    ui.weak(format!("Updated in {}", duration(t)));
                }
                if let Some(info) = &info {
                    ui.weak(info.format.short());
                }
                ui.with_layout(
                    egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                    |ui| {
                        let name = |id: NodeId| graph.node(id).map_or("?".to_string(), |n| n.label.clone());
                        match (node, target) {
                            (Some(id), Some(t)) if t.node != id => {
                                ui.label(RichText::new(format!("{} (its input)", name(id))).strong());
                            }
                            (Some(id), _) => {
                                ui.label(RichText::new(name(id)).strong());
                            }
                            (None, _) => {
                                ui.weak("Select a node to preview its output");
                            }
                        }
                        if outputs.len() > 1 {
                            egui::ComboBox::from_id_salt("preview-port")
                                .selected_text(outputs[self.port.min(outputs.len() - 1)].name)
                                .show_ui(ui, |ui| {
                                    for (i, port) in outputs.iter().enumerate() {
                                        ui.selectable_value(&mut self.port, i, port.name);
                                    }
                                });
                        }
                        if node.is_some() {
                            let mut pinned = self.pinned.is_some();
                            if ui
                                .toggle_value(&mut pinned, "📌")
                                .on_hover_text("Keep previewing this node when another is selected")
                                .changed()
                            {
                                self.pinned = if pinned { node } else { None };
                            }
                        }
                        ui.separator();
                        egui::ComboBox::from_id_salt("preview-quality")
                            .selected_text(match self.quality {
                                Quality::Full => "Full quality",
                                Quality::Fast => "Fast",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.quality, Quality::Full, "Full quality")
                                    .on_hover_text("Exactly what a render gives");
                                ui.selectable_value(&mut self.quality, Quality::Fast, "Fast")
                                    .on_hover_text(
                                        "Analog signals at half the sample rate where it is automatic \
                                         (and the tape's RF): about twice as fast, close to a render",
                                    );
                            });
                        ui.add_enabled_ui(interlaced, |ui| {
                            ui.toggle_value(&mut self.by_field, "Fields")
                                .on_hover_text("Show and step one field at a time");
                        });
                        ui.separator();
                        if analog.is_some() {
                            egui::ComboBox::from_id_salt("preview-view")
                                .selected_text(match self.view {
                                    View::Picture => "Picture",
                                    View::Raster => "Full raster",
                                })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut self.view, View::Picture, "Picture")
                                        .on_hover_text("The picture, through a default ADC");
                                    ui.selectable_value(&mut self.view, View::Raster, "Full raster")
                                        .on_hover_text(
                                            "Every sample of every line, as volts: blanking, sync, burst \
                                             and dropouts included",
                                        );
                                });
                        }
                        // Ignored for an audio target, which has no picture.
                        ui.toggle_value(&mut self.scopes.waveform, "Waveform")
                            .on_hover_text("The waveform monitor, beside the picture");
                        ui.toggle_value(&mut self.scopes.vectors, "Vectorscope")
                            .on_hover_text("The vectorscope, beside the picture");
                        if !audio.is_empty() {
                            ui.toggle_value(&mut self.scopes.audio, "Audio").on_hover_text(
                                "Meters for the audio that goes with the frame: sample peak, \
                                 clip lights and momentary loudness",
                            );
                        }
                        match &self.compare {
                            Some(c) => {
                                let b = name(c.node);
                                let mut stop = false;
                                ui.label(RichText::new(format!("B: {b}")).strong());
                                let mut side = c.side_by_side;
                                ui.toggle_value(&mut side, "Side by side")
                                    .on_hover_text("A and B next to each other (off: split by a line)");
                                if ui
                                    .small_button("×")
                                    .on_hover_text("Stop comparing")
                                    .clicked()
                                {
                                    stop = true;
                                }
                                if let Some(c) = &mut self.compare {
                                    c.side_by_side = side;
                                }
                                if stop {
                                    self.compare = None;
                                }
                            }
                            None => {
                                if ui
                                    .add_enabled(node.is_some(), egui::Button::new("A/B"))
                                    .on_hover_text("Keep this node as B, then select another to compare them")
                                    .clicked()
                                {
                                    self.compare_with(node);
                                }
                            }
                        }
                    },
                );
            });
        });

        // The timeline, at the bottom.
        let rate = info.as_ref().map(|i| i.frame_rate);
        egui::Panel::bottom("preview-timeline")
            .show_separator_line(false)
            .show(ui, |ui| self.timeline(ui, frames, interlaced, rate));

        // The scopes, in a column on the right, reading the frame the picture shows.
        self.update_texture(ui.ctx());
        if let Some(c) = &mut self.compare {
            refresh(
                ui.ctx(),
                &c.preview,
                &mut c.shown,
                self.position,
                "mrvs-preview-b",
            );
        }
        let input = self.input(analog, audio_target, graph, limits);
        if self.scopes.any(&input) {
            let width = ui.available_width();
            egui::Panel::right("preview-scopes")
                .resizable(true)
                .default_size((width * 0.35).max(240.0))
                .size_range(180.0..=(width * 0.6).max(200.0))
                .show(ui, |ui| self.scopes.column(ui, &input));
        }

        // The picture, the full raster, or an audio target's waveform.
        if audio_target {
            let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
            ui.painter().rect_filled(rect, 0.0, Color32::BLACK);
            if let Some(error) = self.preview.error() {
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    error,
                    FontId::proportional(13.0),
                    ui.visuals().error_fg_color,
                );
            } else if let (Some(view), Some(reading)) =
                (input.audio.first(), input.readings.first())
                && !view.blocks.is_empty()
            {
                audio_meters::waveform(ui, rect, view, reading, false);
            }
        } else if self.view == View::Raster {
            let mut probe = None;
            ui.horizontal(|ui| {
                self.scopes.raster_settings_ui(ui, &input);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Filled in below, once the pointer's line is known.
                    probe = Some(ui.weak(""));
                });
            });
            let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
            let dim = !self.is_current();
            if let Some(p) = self.scopes.raster_ui(ui, rect, &input, dim) {
                ui.painter().text(
                    rect.left_bottom() + vec2(6.0, -6.0),
                    Align2::LEFT_BOTTOM,
                    describe_probe(&p),
                    FontId::monospace(12.0),
                    Color32::from_rgb(255, 210, 60),
                );
            }
            let _ = probe;
        } else {
            let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click());
            ui.painter().rect_filled(rect, 0.0, Color32::BLACK);
            if let Some(error) = self.preview.error() {
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    error,
                    FontId::proportional(13.0),
                    ui.visuals().error_fg_color,
                );
            } else if let Some(shown) = &self.shown {
                let fit_a = fit(rect, shown.aspect);
                let tint = |current: bool| {
                    if current {
                        Color32::WHITE
                    } else {
                        Color32::from_gray(110)
                    }
                };
                let a_tint = tint(self.is_current());
                let picture_rect = match &mut self.compare {
                    None => {
                        ui.painter()
                            .image(shown.texture.id(), fit_a, whole(), a_tint);
                        fit_a
                    }
                    Some(c) => {
                        let b_tint = tint(current(&c.preview, c.shown.as_ref(), self.position));
                        compare_ui(ui, rect, shown, a_tint, c, b_tint)
                    }
                };
                self.pick_line(
                    ui,
                    &response,
                    picture_rect,
                    shown.entry.picture.height,
                    analog,
                );
            }
        }

        // Keys, with the pointer over the panel.
        if ui.ui_contains_pointer() && !ui.ctx().egui_wants_keyboard_input() {
            let (left, right, home, end, shift) = ui.input(|i| {
                (
                    i.key_pressed(Key::ArrowLeft),
                    i.key_pressed(Key::ArrowRight),
                    i.key_pressed(Key::Home),
                    i.key_pressed(Key::End),
                    i.modifiers.shift,
                )
            });
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                self.scopes.line = None;
            }
            let by_field = (shift || self.by_field) && interlaced;
            if left {
                self.step(-1, by_field, frames);
            }
            if right {
                self.step(1, by_field, frames);
            }
            if home {
                self.position.frame = 0;
            }
            if end && let Some(frames) = frames {
                self.position.frame = frames.saturating_sub(1);
            }
        }
    }

    fn timeline(
        &mut self,
        ui: &mut Ui,
        frames: Option<u64>,
        interlaced: bool,
        rate: Option<Rational>,
    ) {
        ui.horizontal(|ui| {
            let last = frames.map_or(self.position.frame.max(1), |f| f.saturating_sub(1));
            if ui.button("⏮").on_hover_text("First frame (Home)").clicked() {
                self.position.frame = 0;
            }
            let step = if interlaced {
                "field (Shift+←)"
            } else {
                "frame (←)"
            };
            if ui
                .button("◀")
                .on_hover_text(format!("Back a {step}"))
                .clicked()
            {
                self.step(-1, self.by_field && interlaced, frames);
            }
            // Right to left: the position, the forward buttons, then the slider in what is left.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.monospace(describe(self.position, rate, frames));
                if ui.button("⏭").on_hover_text("Last frame (End)").clicked() {
                    self.position.frame = last;
                }
                if ui
                    .button("▶")
                    .on_hover_text(format!("On a {}", step.replace('←', "→")))
                    .clicked()
                {
                    self.step(1, self.by_field && interlaced, frames);
                }
                ui.spacing_mut().slider_width = (ui.available_width() - 8.0).max(80.0);
                let response = ui.add(
                    egui::Slider::new(&mut self.position.frame, 0..=last.max(1)).show_value(false),
                );
                // The frames in the cache, under the slider.
                let track = Rect::from_min_size(
                    pos2(response.rect.left(), response.rect.bottom() - 3.0),
                    vec2(response.rect.width(), 3.0),
                );
                let span = last.max(1) as f32;
                for run in self.preview.cached() {
                    let x0 = track.left() + track.width() * run.start as f32 / span;
                    let x1 = track.left() + track.width() * (run.end as f32 / span).min(1.0);
                    ui.painter().rect_filled(
                        Rect::from_x_y_ranges(x0..=x1.max(x0 + 1.0), track.y_range()),
                        0.0,
                        ui.visuals().selection.bg_fill,
                    );
                }
            });
        });
    }

    /// Moves a frame, or a field, forward or back.
    fn step(&mut self, by: i64, by_field: bool, frames: Option<u64>) {
        let last = frames.map_or(u64::MAX, |f| f.saturating_sub(1));
        if by_field {
            let field = self.position.field.unwrap_or(0) as i64 + by;
            let frame = self.position.frame as i64 + field.div_euclid(2);
            if frame < 0 || frame as u64 > last {
                return;
            }
            self.position.frame = frame as u64;
            self.position.field = Some(field.rem_euclid(2) as usize);
            self.by_field = true;
        } else {
            self.position.frame = self.position.frame.saturating_add_signed(by).min(last);
        }
    }

    /// Makes the texture from the wanted frame once it is in; until then the old one stays.
    fn update_texture(&mut self, ctx: &egui::Context) {
        refresh(
            ctx,
            &self.preview,
            &mut self.shown,
            self.position,
            "mrvs-preview",
        );
    }

    /// What the scopes read: the frame shown (so they stay with the picture while it updates)
    /// and, for an `[ANALOG-VIDEO]` target, its fields; and the frame's audio (an audio target's
    /// as wanted, since it has no picture to stay with).
    fn input(
        &self,
        analog: Option<mrvs_core::signal::AnalogFormat>,
        audio_target: bool,
        graph: &Graph,
        limits: &[(NodeId, AudioLimit)],
    ) -> Input {
        let position = self.shown.as_ref().map_or(self.position, |s| s.position);
        let audio = if self.scopes.audio || audio_target {
            let at = if audio_target {
                self.position.frame
            } else {
                position.frame
            };
            self.preview.audio(at)
        } else {
            Vec::new()
        };
        let readings = audio_meters::readings(graph, &audio, limits);
        let mut fields = match analog {
            Some(_) => self.preview.fields(position.frame),
            None => Vec::new(),
        };
        if let Some(nth) = position.field
            && fields.len() == 2
        {
            fields = vec![fields.swap_remove(nth.min(1))];
        }
        Input {
            entry: self.shown.as_ref().map(|s| Arc::clone(&s.entry)),
            fields,
            analog,
            position: (position.frame, position.field),
            audio,
            readings,
            audio_target,
        }
    }

    /// A click on the picture selects its line for the scopes; the selected line is marked.
    fn pick_line(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        picture: Rect,
        height: usize,
        analog: Option<mrvs_core::signal::AnalogFormat>,
    ) {
        let height = height as u32;
        if response.clicked()
            && let Some(p) = response.interact_pointer_pos()
            && picture.contains(p)
        {
            let row = (((p.y - picture.top()) / picture.height()) * height as f32) as u32;
            let row = row.min(height.saturating_sub(1));
            self.scopes.line = match &analog {
                Some(f) => frame_line_of_row(f, height, row),
                None => Some(row),
            };
        }
        let row = match (&analog, self.scopes.line) {
            (Some(f), Some(line)) => row_of_frame_line(f, height, line),
            (None, Some(row)) => Some(row),
            _ => None,
        };
        if let Some(row) = row {
            let y = picture.top() + (row as f32 + 0.5) / height.max(1) as f32 * picture.height();
            ui.painter().hline(
                picture.x_range(),
                y,
                Stroke::new(1.0, Color32::from_rgb(255, 210, 60)),
            );
        }
    }
}

fn new_preview(ctx: &egui::Context, registry: &Arc<Registry>) -> Preview {
    let ctx = ctx.clone();
    Preview::new(
        Arc::clone(registry),
        Arc::new(move || ctx.request_repaint()),
    )
}

fn whole() -> Rect {
    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
}

/// Whether `shown` is frame `position` of `preview` as it is now.
fn current(preview: &Preview, shown: Option<&Shown>, position: Position) -> bool {
    shown.is_some_and(|s| {
        s.position == position
            && preview
                .entry(position.frame)
                .is_some_and(|e| Arc::ptr_eq(&e, &s.entry))
    })
}

/// Remakes `shown`'s texture from `preview`'s frame at `position` once it is in.
fn refresh(
    ctx: &egui::Context,
    preview: &Preview,
    shown: &mut Option<Shown>,
    position: Position,
    name: &str,
) {
    let Some(entry) = preview.entry(position.frame) else {
        return;
    };
    if shown
        .as_ref()
        .is_some_and(|s| s.position == position && Arc::ptr_eq(&s.entry, &entry))
    {
        return;
    }
    let picture = match position.field {
        Some(nth) => entry.field_picture(nth),
        None => (*entry.picture).clone(),
    };
    let image = colour_image(&picture);
    match shown {
        Some(s) => {
            s.texture.set(image, TextureOptions::LINEAR);
            s.entry = entry;
            s.position = position;
            s.aspect = picture.aspect;
        }
        None => {
            *shown = Some(Shown {
                texture: ctx.load_texture(name, image, TextureOptions::LINEAR),
                entry,
                position,
                aspect: picture.aspect,
            });
        }
    }
}

/// A and B: split by a line you drag (A left of it, both fitted to A's picture), or side by
/// side. Returns where A's picture is.
fn compare_ui(
    ui: &mut Ui,
    rect: Rect,
    a: &Shown,
    a_tint: Color32,
    c: &mut Compare,
    b_tint: Color32,
) -> Rect {
    let label = |ui: &Ui, at: egui::Pos2, align: Align2, text: &str| {
        let galley = ui.painter().layout_no_wrap(
            text.to_string(),
            FontId::proportional(12.0),
            Color32::WHITE,
        );
        let r = align.anchor_size(at, galley.size()).expand(3.0);
        ui.painter()
            .rect_filled(r, 3.0, Color32::from_black_alpha(160));
        ui.painter()
            .galley(r.min + vec2(3.0, 3.0), galley, Color32::WHITE);
    };
    if c.side_by_side {
        let (left, right) = rect.split_left_right_at_fraction(0.5);
        let fa = fit(left.shrink(2.0), a.aspect);
        ui.painter().image(a.texture.id(), fa, whole(), a_tint);
        label(ui, fa.left_top() + vec2(6.0, 6.0), Align2::LEFT_TOP, "A");
        if let Some(b) = &c.shown {
            let fb = fit(right.shrink(2.0), b.aspect);
            ui.painter().image(b.texture.id(), fb, whole(), b_tint);
            label(ui, fb.left_top() + vec2(6.0, 6.0), Align2::LEFT_TOP, "B");
        }
        return fa;
    }
    let fa = fit(rect, a.aspect);
    let x = fa.left() + fa.width() * c.split;
    let (left, right) = (
        Rect::from_min_max(fa.min, pos2(x, fa.bottom())),
        Rect::from_min_max(pos2(x, fa.top()), fa.max),
    );
    ui.painter()
        .with_clip_rect(left)
        .image(a.texture.id(), fa, whole(), a_tint);
    if let Some(b) = &c.shown {
        ui.painter()
            .with_clip_rect(right)
            .image(b.texture.id(), fa, whole(), b_tint);
    }
    // The split line, dragged by a strip around it.
    let handle = Rect::from_center_size(pos2(x, fa.center().y), vec2(10.0, fa.height()));
    let drag = ui.interact(handle, ui.id().with("ab-split"), Sense::drag());
    if drag.dragged()
        && let Some(p) = drag.interact_pointer_pos()
    {
        c.split = ((p.x - fa.left()) / fa.width().max(1.0)).clamp(0.0, 1.0);
    }
    if drag.hovered() || drag.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    ui.painter()
        .vline(x, fa.y_range(), Stroke::new(1.5, Color32::WHITE));
    label(ui, fa.left_top() + vec2(6.0, 6.0), Align2::LEFT_TOP, "A");
    label(ui, fa.right_top() + vec2(-6.0, 6.0), Align2::RIGHT_TOP, "B");
    fa
}

fn colour_image(picture: &Picture) -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied([picture.width, picture.height], &picture.rgba)
}

/// The largest rect of `aspect` (width over height) centred in `area`.
fn fit(area: Rect, aspect: f64) -> Rect {
    let aspect = aspect.max(0.01) as f32;
    let size = if area.width() / area.height().max(1.0) > aspect {
        vec2(area.height() * aspect, area.height())
    } else {
        vec2(area.width(), area.width() / aspect)
    };
    Rect::from_center_size(area.center(), size)
}

/// `0:01:02.15 · frame 1565 / 2000 · field 2`.
fn describe(position: Position, rate: Option<Rational>, frames: Option<u64>) -> String {
    let n = position.frame;
    let mut text = match rate {
        Some(rate) => {
            let fps = rate.to_f64().round().max(1.0) as u64;
            let seconds = (n as f64 / rate.to_f64()) as u64;
            let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
            format!("{h}:{m:02}:{s:02}.{:02}  ", n % fps)
        }
        None => String::new(),
    };
    text.push_str(&format!("frame {n}"));
    if let Some(frames) = frames {
        text.push_str(&format!(" / {frames}"));
    }
    if let Some(field) = position.field {
        text.push_str(&format!(" · field {}", field + 1));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_read_as_timecode() {
        let at = |frame, field| Position { frame, field };
        assert_eq!(
            describe(at(1565, None), Some(Rational::integer(25)), Some(2000)),
            "0:01:02.15  frame 1565 / 2000"
        );
        assert_eq!(
            describe(at(30, Some(1)), Some(Rational::NTSC_FRAME), None),
            "0:00:01.00  frame 30 · field 2"
        );
    }

    #[test]
    fn fields_step_across_frames() {
        let ctx = egui::Context::default();
        let mut panel = PreviewPanel::new(&ctx, Registry::new());
        panel.position = Position {
            frame: 3,
            field: Some(0),
        };
        panel.step(1, true, Some(10));
        assert_eq!(panel.frame(), (3, Some(1)));
        panel.step(1, true, Some(10));
        assert_eq!(panel.frame(), (4, Some(0)));
        panel.step(-1, true, Some(10));
        assert_eq!(panel.frame(), (3, Some(1)));
        panel.step(1, false, Some(10));
        assert_eq!(panel.frame().0, 4);
        panel.position.frame = 9;
        panel.step(1, false, Some(10));
        assert_eq!(panel.frame().0, 9);
    }

    #[test]
    fn pictures_fit_their_aspect() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 100.0));
        let r = fit(area, 4.0 / 3.0);
        assert!((r.width() - 133.33).abs() < 0.1 && r.height() == 100.0);
        assert_eq!(r.center(), area.center());
    }
}
