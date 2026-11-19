//! The preview panel under the graph (#25): the selected node's output (or a pinned one), a
//! timeline to scrub, frame and field stepping, and the preview's quality. The work is
//! `mrvs_frontend::preview`'s; this draws it.
//!
//! - **What it shows:** the selected node's first output (a sink shows what feeds it), or the
//!   pinned node's. It keeps the last one when nothing is selected. A node with several outputs
//!   gets a choice of port.
//! - **While it updates** after an edit, the last picture stays, dimmed, until the new one
//!   arrives.
//! - **Keys** (with the pointer over the panel): ← → a frame, Shift+← → a field, Home and End.

use std::sync::Arc;

use egui::{Color32, Key, Rect, RichText, Sense, TextureHandle, TextureOptions, Ui, pos2, vec2};
use mrvs_core::Rational;
use mrvs_core::graph::{Graph, NodeId, Quality};
use mrvs_core::module::{Ports, Registry};
use mrvs_frontend::preview::{Entry, Picture, Preview, Target};

use crate::cost::{cost_table, duration};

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
}

impl PreviewPanel {
    pub fn new(ctx: &egui::Context, registry: Registry) -> Self {
        let ctx = ctx.clone();
        PreviewPanel {
            preview: Preview::new(Arc::new(registry), Arc::new(move || ctx.request_repaint())),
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
        }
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
        self.shown.as_ref().is_some_and(|s| {
            s.position == self.position
                && self
                    .preview
                    .entry(self.position.frame)
                    .is_some_and(|e| Arc::ptr_eq(&e, &s.entry))
        })
    }

    /// Stops previewing (the panel is closed): the running run is cancelled.
    pub fn close(&mut self, graph: &Graph) {
        self.preview.update(graph, None, self.quality, 0);
    }

    /// The node being previewed.
    pub fn previewed(&self) -> Option<NodeId> {
        self.target_node()
    }

    fn target_node(&self) -> Option<NodeId> {
        self.pinned.or(self.node)
    }

    /// Shows the panel. `graph` has its paths resolved; `ports` gives a node's ports.
    pub fn show<'a>(
        &mut self,
        ui: &mut Ui,
        graph: &Graph,
        registry: &Registry,
        selected: Option<NodeId>,
        ports: impl Fn(NodeId) -> Option<&'a Ports>,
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

        let wake = self
            .preview
            .update(graph, target, self.quality, self.position.frame);
        if let Some(after) = wake {
            ui.ctx().request_repaint_after(after);
        }
        let info = self.preview.info().cloned();
        let frames = info.as_ref().and_then(|i| i.frames);
        let interlaced = info.as_ref().is_some_and(|i| i.fields_per_frame == 2);
        if let Some(frames) = frames {
            self.position.frame = self.position.frame.min(frames.saturating_sub(1));
        }
        self.position.field =
            (self.by_field && interlaced).then(|| self.position.field.unwrap_or(0));

        // Toolbar.
        ui.horizontal(|ui| {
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
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button("Cost", |ui| {
                    cost_table(ui, "preview-costs", self.preview.costs(), registry);
                })
                .response
                .on_hover_text("What each module cost in the preview's last run");
                if let Some(error) = self.preview.error() {
                    ui.colored_label(ui.visuals().error_fg_color, "Can't preview")
                        .on_hover_text(error);
                } else if self.preview.entry(self.position.frame).is_none() && target.is_some() {
                    ui.spinner();
                    ui.weak("Updating…");
                } else if let Some(t) = self.preview.updated_in() {
                    ui.weak(format!("Updated in {}", duration(t)));
                }
                if let Some(info) = &info {
                    ui.weak(info.format.short());
                }
            });
        });

        // The timeline, at the bottom.
        let rate = info.as_ref().map(|i| i.frame_rate);
        egui::Panel::bottom("preview-timeline")
            .show_separator_line(false)
            .show(ui, |ui| self.timeline(ui, frames, interlaced, rate));

        // The picture.
        self.update_texture(ui.ctx());
        let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        ui.painter().rect_filled(rect, 0.0, Color32::BLACK);
        if let Some(error) = self.preview.error() {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                error,
                egui::FontId::proportional(13.0),
                ui.visuals().error_fg_color,
            );
        } else if let Some(shown) = &self.shown {
            let fit = fit(rect, shown.aspect);
            let current = self.is_current();
            let tint = if current {
                Color32::WHITE
            } else {
                Color32::from_gray(110)
            };
            ui.painter().image(
                shown.texture.id(),
                fit,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                tint,
            );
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
        let Some(entry) = self.preview.entry(self.position.frame) else {
            return;
        };
        if self
            .shown
            .as_ref()
            .is_some_and(|s| s.position == self.position && Arc::ptr_eq(&s.entry, &entry))
        {
            return;
        }
        let picture = match self.position.field {
            Some(nth) => entry.field_picture(nth),
            None => (*entry.picture).clone(),
        };
        let image = colour_image(&picture);
        match &mut self.shown {
            Some(shown) => {
                shown.texture.set(image, TextureOptions::LINEAR);
                shown.entry = entry;
                shown.position = self.position;
                shown.aspect = picture.aspect;
            }
            None => {
                self.shown = Some(Shown {
                    texture: ctx.load_texture("mrvs-preview", image, TextureOptions::LINEAR),
                    entry,
                    position: self.position,
                    aspect: picture.aspect,
                });
            }
        }
    }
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
