//! The render window: the pipeline's input and output files, the range, seed and threads, then
//! the render's progress and its result. It isn't modal, so editing goes on while it renders
//! (the render works on a copy).
//!
//! The file fields edit the document's path parameters and the seed field its seed, so the saved
//! file renders the same from `mrvs render`. The range and threads are this render's only, as
//! they are options of `mrvs render` rather than part of the file.
//!
//! Its Details show what each module has cost, live while it renders and kept after, so the
//! bottleneck is plain.

use egui::{Key, Ui};
use mrvs_core::graph::NodeCost;
use mrvs_core::module::{ParamValue, PathRole, Registry};
use mrvs_frontend::audio_level::Verdict;
use mrvs_frontend::paths::slots;
use mrvs_frontend::range::parse_range;
use mrvs_frontend::render::{Prepared, RenderOptions, prepare};

use crate::cost::cost_table;
use crate::document::Document;
use crate::params_panel::{Draft, pick_file, seed_field};
use crate::render::{RenderJob, base_dir, describe, resolved};

/// What the last render (or attempt) came to.
struct Outcome {
    lines: Vec<String>,
    error: bool,
    /// What each output's audio measured, coloured by its verdict.
    audio: Vec<(String, Verdict)>,
}

#[derive(Default)]
pub struct RenderDialog {
    pub open: bool,
    range: String,
    /// Worker threads; 0 is one per CPU.
    threads: usize,
    seed: Draft,
    /// A prepared render waiting for "overwrite these files?".
    confirm: Option<Prepared>,
    /// The notices of the render started last.
    notices: Vec<String>,
    job: Option<RenderJob>,
    outcome: Option<Outcome>,
    /// What each module cost in the last render.
    costs: Vec<NodeCost>,
}

impl RenderDialog {
    /// Whether a render is running (and not already stopping).
    pub fn is_running(&self) -> bool {
        self.job.as_ref().is_some_and(|j| !j.is_cancelling())
    }

    /// Stops the running render.
    pub fn cancel(&self) {
        if let Some(job) = &self.job {
            job.cancel();
        }
    }

    /// A short line for the status bar while a render runs.
    pub fn status(&self) -> Option<String> {
        let job = self.job.as_ref()?;
        let (fraction, text) = describe(job.progress(), job.elapsed());
        Some(match fraction {
            Some(f) => format!("Rendering {:.0}% ({text})", f * 100.0),
            None => format!("Rendering ({text})"),
        })
    }

    /// The last render's result line (for tests).
    #[doc(hidden)]
    pub fn outcome(&self) -> Option<(&[String], bool)> {
        self.outcome.as_ref().map(|o| (o.lines.as_slice(), o.error))
    }

    /// Shows the window when open, and collects a finished render either way. `blocked` is why
    /// the pipeline can't render as it is, if it can't.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        doc: &mut Document,
        registry: &Registry,
        blocked: Option<&str>,
    ) {
        self.collect();
        if !self.open {
            return;
        }
        let mut open = self.open;
        egui::Window::new("Render")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(560.0)
            // Placed by its top edge, so lines appearing (progress, results) grow it downward
            // instead of moving its buttons.
            .pivot(egui::Align2::CENTER_TOP)
            .default_pos({
                let screen = ctx.content_rect();
                egui::pos2(screen.center().x, screen.top() + screen.height() * 0.15)
            })
            .show(ctx, |ui| self.contents(ui, doc, registry, blocked));
        // Escape closes it unless something in it has the keyboard.
        if ctx.input(|i| i.key_pressed(Key::Escape)) && !ctx.egui_wants_keyboard_input() {
            open = false;
        }
        self.open = open;
    }

    fn collect(&mut self) {
        let Some(result) = self.job.as_mut().and_then(RenderJob::finished) else {
            return;
        };
        if let Some(job) = self.job.take() {
            self.costs = job.costs();
        }
        self.outcome = Some(match result {
            Ok(rendered) => Outcome {
                lines: vec![rendered.summary()],
                error: false,
                audio: rendered
                    .audio
                    .iter()
                    .map(|a| (a.line(), a.verdict()))
                    .collect(),
            },
            Err(failed) => Outcome {
                lines: std::iter::once(if failed.cancelled {
                    "Cancelled".to_string()
                } else {
                    failed.error.clone()
                })
                .chain(failed.cleanup_messages())
                .collect(),
                error: !failed.cancelled,
                audio: Vec::new(),
            },
        });
    }

    fn contents(
        &mut self,
        ui: &mut Ui,
        doc: &mut Document,
        registry: &Registry,
        blocked: Option<&str>,
    ) {
        let running = self.job.is_some();
        egui::Grid::new("render-settings")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                for role in [PathRole::Input, PathRole::Output] {
                    self.files(ui, doc, registry, role);
                }

                ui.label("Range").on_hover_text(
                    "Render only part of the input: START..END, as seconds or [hh:]mm:ss \
                     (10..20, 1:30..2:00); either side may be empty",
                );
                ui.add_enabled(
                    !running,
                    egui::TextEdit::singleline(&mut self.range)
                        .hint_text("all (or 10..20, 1:30..2:00)")
                        .desired_width(220.0),
                );
                ui.end_row();

                ui.label("Seed").on_hover_text(
                    "The pipeline's seed (saved with it): the same file and seed render \
                     identically",
                );
                let seed = doc.graph().seed();
                if let Some(new) = seed_field(
                    ui,
                    self.seed
                        .for_key(&format!("render {seed}"), &seed.to_string()),
                ) {
                    doc.set_seed(new);
                }
                ui.end_row();

                ui.label("Threads");
                let cpus = std::thread::available_parallelism().map_or(1, usize::from);
                ui.add_enabled(
                    !running,
                    egui::DragValue::new(&mut self.threads)
                        .range(0..=cpus.max(64))
                        .custom_formatter(|n, _| {
                            if n == 0.0 {
                                format!("auto ({cpus})")
                            } else {
                                format!("{n}")
                            }
                        }),
                );
                ui.end_row();
            });

        ui.weak(format!(
            "Relative paths are relative to {}",
            match doc.path() {
                Some(_) => format!("the pipeline's folder, {}", base_dir(doc).display()),
                None => format!(
                    "the working folder, {} (save the pipeline to use its folder)",
                    base_dir(doc).display()
                ),
            }
        ));

        let range = match self.range.trim() {
            "" => Ok(None),
            text => parse_range(text).map(Some),
        };
        if let Err(e) = &range {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
        if let Some(why) = blocked.filter(|_| !running) {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!("Can't render yet: {why}"),
            );
        }

        ui.separator();
        if let Some(job) = &self.job {
            let (fraction, text) = describe(job.progress(), job.elapsed());
            let bar = match fraction {
                Some(f) => egui::ProgressBar::new(f).show_percentage(),
                None => egui::ProgressBar::new(0.0).animate(true),
            };
            ui.add(bar.text(text));
            ui.horizontal(|ui| {
                if job.is_cancelling() {
                    ui.add_enabled(false, egui::Button::new("Cancelling…"));
                } else if ui.button("Cancel").clicked() {
                    job.cancel();
                }
                ui.weak(format!(
                    "to {}",
                    job.outputs()
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            });
        } else if let Some(prepared) = &self.confirm {
            ui.label("These files exist and will be overwritten:");
            for path in prepared.existing() {
                ui.monospace(path.display().to_string());
            }
            let mut answer = None;
            ui.horizontal(|ui| {
                if ui.button("Overwrite").clicked() {
                    answer = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(false);
                }
            });
            match answer {
                Some(true) => {
                    let prepared = self.confirm.take().expect("checked above");
                    self.run(prepared, ui.ctx());
                }
                Some(false) => self.confirm = None,
                None => {}
            }
        } else {
            let can = blocked.is_none() && range.is_ok();
            let start = ui
                .add_enabled(can, egui::Button::new("Render"))
                .on_hover_text("Ctrl+Enter")
                .clicked()
                || (can && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Enter)));
            if start && let Ok(range) = range {
                self.start(doc, registry, range, ui.ctx());
            }
        }

        for notice in &self.notices {
            ui.colored_label(ui.visuals().warn_fg_color, format!("⚠ {notice}"));
        }
        if let Some(outcome) = &self.outcome {
            for line in &outcome.lines {
                if outcome.error {
                    ui.colored_label(ui.visuals().error_fg_color, line);
                } else {
                    ui.label(line);
                }
            }
            for (line, verdict) in &outcome.audio {
                match verdict {
                    Verdict::Clips => ui.colored_label(ui.visuals().error_fg_color, line),
                    Verdict::OverLimit | Verdict::Hot | Verdict::Quiet => {
                        ui.colored_label(ui.visuals().warn_fg_color, line)
                    }
                    Verdict::Silent | Verdict::Fine => ui.label(line),
                };
            }
        }

        let costs = match &self.job {
            Some(job) => job.costs(),
            None => self.costs.clone(),
        };
        if !costs.is_empty() {
            egui::CollapsingHeader::new("Details")
                .id_salt("render-details")
                .show(ui, |ui| cost_table(ui, "render-costs", &costs, registry));
        }
    }

    /// What each module cost in the running render, or the last one (for tests).
    #[doc(hidden)]
    pub fn costs(&self) -> Vec<NodeCost> {
        match &self.job {
            Some(job) => job.costs(),
            None => self.costs.clone(),
        }
    }

    /// A row per input (or output) file of the pipeline's sources (or sinks).
    fn files(&mut self, ui: &mut Ui, doc: &mut Document, registry: &Registry, role: PathRole) {
        for slot in slots(doc.graph(), registry, role) {
            let what = match role {
                PathRole::Input => "Input",
                PathRole::Output => "Output",
            };
            ui.label(format!("{what}: {}", slot.label))
                .on_hover_text(slot.describe());
            let mut text = slot.path.clone();
            let mut new = None;
            ui.horizontal(|ui| {
                let edit = egui::TextEdit::singleline(&mut text)
                    .hint_text("not set")
                    .desired_width(360.0);
                if ui.add(edit).changed() {
                    new = Some(text.clone());
                }
                if ui.button("…").on_hover_text("Choose a file").clicked()
                    && let Some(path) = pick_file(role, slot.extensions, &slot.path)
                {
                    new = Some(path);
                }
            });
            if let Some(path) = new {
                // A path parameter takes any text.
                let _ = doc.set_param(slot.node, slot.param, ParamValue::Path(path));
            }
            ui.end_row();
        }
    }

    /// Builds the render and starts it, or asks first when it would overwrite files.
    fn start(
        &mut self,
        doc: &Document,
        registry: &Registry,
        range: Option<mrvs_core::module::TimeRange>,
        ctx: &egui::Context,
    ) {
        self.outcome = None;
        self.notices.clear();
        self.costs.clear();
        let options = RenderOptions {
            range,
            threads: (self.threads > 0).then_some(self.threads),
        };
        match prepare(&resolved(doc), registry, &options) {
            Err(e) => {
                self.outcome = Some(Outcome {
                    lines: vec![e],
                    error: true,
                    audio: Vec::new(),
                })
            }
            Ok(prepared) => {
                self.notices = prepared.notices.iter().map(ToString::to_string).collect();
                if prepared.existing().is_empty() {
                    self.run(prepared, ctx);
                } else {
                    self.confirm = Some(prepared);
                }
            }
        }
    }

    fn run(&mut self, prepared: Prepared, ctx: &egui::Context) {
        let ctx = ctx.clone();
        self.job = Some(RenderJob::start(prepared, move || ctx.request_repaint()));
    }
}
