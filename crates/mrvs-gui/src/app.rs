//! The application window: menus, shortcuts, the panels (palette, parameters, preview) around
//! the graph, and the dialogs.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{Key, KeyboardShortcut, Modifiers, Ui};
use mrvs_core::graph::{Graph, NodeId};
use mrvs_core::module::Registry;
use mrvs_core::signal::SignalKind;
use serde::{Deserialize, Serialize};

use crate::document::Document;
use crate::examples::EXAMPLES;
use crate::graph_view::{Action, GraphView, kind_colour};
use crate::live_check::{Checked, LiveCheck};
use crate::palette::Palette;
use crate::params_panel::{ParamsPanel, random_seed};
use crate::preview_panel::PreviewPanel;
use crate::render::resolved;
use crate::render_dialog::RenderDialog;

/// How many recent files File → Open Recent lists.
const RECENT: usize = 10;
/// How long a refusal or confirmation stays on top of the graph.
const TOAST: Duration = Duration::from_secs(6);

/// What the app remembers between runs.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    recent: Vec<PathBuf>,
    /// The preview panel is closed (View → Preview).
    hide_preview: bool,
    /// The preview's waveform monitor and vectorscope are on.
    waveform: bool,
    vectorscope: bool,
    /// Nodes with macros open in Simple mode (View → Simple Mode, #142).
    simple: bool,
}

impl Settings {
    fn remember(&mut self, path: &Path) {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        self.recent.retain(|p| *p != path);
        self.recent.insert(0, path);
        self.recent.truncate(RECENT);
    }
}

/// Something that replaces the document, waiting for an answer about unsaved changes.
#[derive(Debug, Clone)]
enum Replace {
    New,
    OpenDialog,
    Open(PathBuf),
    Example(usize),
    Quit,
}

/// A pipeline that failed to load only because of bad parameters, offered for a lenient load.
struct Lenient {
    source: Source,
    error: String,
}

#[derive(Clone)]
enum Source {
    File(PathBuf),
    Example(usize),
}

struct Message {
    text: String,
    error: bool,
    at: Instant,
}

/// The MRVS GUI.
pub struct MrvsApp {
    registry: Registry,
    doc: Document,
    view: GraphView,
    palette: Palette,
    params: ParamsPanel,
    settings: Settings,
    message: Option<Message>,
    /// Waiting for "save changes?" before this.
    pending: Option<Replace>,
    lenient: Option<Lenient>,
    /// Why a file couldn't be opened, shown until dismissed.
    open_error: Option<String>,
    /// Parameters a lenient load ignored, shown until dismissed.
    warnings: Vec<String>,
    /// A rename in progress: the node, the text and the last refusal.
    rename: Option<(NodeId, String, Option<String>)>,
    /// The window may close (the user answered about unsaved changes).
    allow_close: bool,
    /// Close the window at the start of the next frame.
    quit: bool,
    /// The structural check of the graph as it was when last checked.
    check: Option<(Graph, Result<(), String>)>,
    /// The background build, and its latest result (and whether it is for the graph as it is).
    live: LiveCheck,
    checked: Option<(Checked, bool)>,
    render: RenderDialog,
    preview: PreviewPanel,
    /// The window was asked to close while a render runs: asking whether to stop it.
    quit_render: bool,
    title: String,
    /// `MRVS_GUI_SCREENSHOT=FILE.png`: save the window to FILE after a few frames, then quit
    /// (for documentation screenshots and checking the GUI starts).
    screenshot: Option<(PathBuf, u32, bool)>,
    /// `MRVS_GUI_SHOW=LABEL`: select that node at start (for screenshots of its parameters).
    show: Option<String>,
}

impl MrvsApp {
    /// The app, opening `file` if given.
    pub fn new(cc: &eframe::CreationContext<'_>, file: Option<PathBuf>) -> Self {
        let settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, eframe::APP_KEY))
            .unwrap_or_default();
        let registry = mrvs_frontend::registry();
        let mut app = MrvsApp {
            preview: PreviewPanel::new(&cc.egui_ctx, registry.clone()),
            view: GraphView::new(&registry),
            registry,
            doc: Document::new(random_seed()),
            palette: Palette::default(),
            params: ParamsPanel::default(),
            settings,
            message: None,
            pending: None,
            lenient: None,
            open_error: None,
            warnings: Vec::new(),
            rename: None,
            allow_close: false,
            quit: false,
            check: None,
            live: LiveCheck::default(),
            checked: None,
            render: RenderDialog::default(),
            quit_render: false,
            title: String::new(),
            screenshot: std::env::var_os("MRVS_GUI_SCREENSHOT")
                .map(|p| (PathBuf::from(p), 0, false)),
            show: std::env::var("MRVS_GUI_SHOW").ok(),
        };
        app.preview.scopes.waveform = app.settings.waveform;
        app.preview.scopes.vectors = app.settings.vectorscope;
        if let Some(file) = file {
            app.open_argument(&file);
        }
        app
    }

    /// Opens the pipeline named on the command line. A relative path is relative to the working
    /// directory; when that has no such file but it names one of the examples
    /// (`examples/vhs-sp-x264.json` run from elsewhere), the built-in example opens instead.
    fn open_argument(&mut self, file: &Path) {
        let path = std::path::absolute(file).unwrap_or_else(|_| file.to_path_buf());
        let example = file
            .file_name()
            .and_then(|name| EXAMPLES.iter().position(|e| name == e.file));
        match example {
            Some(i) if !path.exists() => {
                self.open_example(i, false);
                self.info(format!(
                    "{} isn't in {}; opened the built-in example of that name",
                    file.display(),
                    std::env::current_dir()
                        .map_or_else(|_| "?".into(), |d| d.display().to_string())
                ));
            }
            _ => self.open(&path, false),
        }
    }

    /// The preview panel (for tests).
    #[doc(hidden)]
    pub fn preview_panel(&self) -> &PreviewPanel {
        &self.preview
    }

    /// The pipeline being edited (for tests).
    #[doc(hidden)]
    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// The selected nodes (for tests).
    #[doc(hidden)]
    pub fn selection(&self) -> Vec<NodeId> {
        self.view.selected().to_vec()
    }

    /// The render window (for tests).
    #[doc(hidden)]
    pub fn render_dialog(&self) -> &RenderDialog {
        &self.render
    }

    /// The live check's latest result, if it is for the graph as it is (for tests).
    #[doc(hidden)]
    pub fn live_check(&self) -> Option<&Checked> {
        self.checked
            .as_ref()
            .filter(|(_, current)| *current)
            .map(|(c, _)| c)
    }

    /// The status bar's message, if one shows (for tests).
    #[doc(hidden)]
    pub fn status_message(&self) -> Option<&str> {
        self.message.as_ref().map(|m| m.text.as_str())
    }

    fn info(&mut self, text: impl Into<String>) {
        self.message = Some(Message {
            text: text.into(),
            error: false,
            at: Instant::now(),
        });
    }

    fn error(&mut self, text: impl Into<String>) {
        self.message = Some(Message {
            text: text.into(),
            error: true,
            at: Instant::now(),
        });
    }

    /// Replaces the document, asking first if it has unsaved changes.
    fn request(&mut self, what: Replace) {
        if self.doc.is_dirty() {
            self.pending = Some(what);
        } else {
            self.perform(what);
        }
    }

    fn perform(&mut self, what: Replace) {
        match what {
            Replace::New => {
                self.set_document(Document::new(random_seed()));
                self.info("New pipeline");
            }
            Replace::OpenDialog => {
                let mut dialog = rfd::FileDialog::new().add_filter("MRVS pipeline", &["json"]);
                if let Some(dir) = self.doc.path().and_then(Path::parent) {
                    dialog = dialog.set_directory(dir);
                }
                if let Some(path) = dialog.pick_file() {
                    self.open(&path, false);
                }
            }
            Replace::Open(path) => self.open(&path, false),
            Replace::Example(i) => self.open_example(i, false),
            Replace::Quit => {
                self.allow_close = true;
                self.quit = true;
            }
        }
    }

    fn set_document(&mut self, doc: Document) {
        self.doc = doc;
        self.check = None;
        self.checked = None;
        self.view.fit();
        self.view.select(None);
    }

    fn open(&mut self, path: &Path, lenient: bool) {
        match Document::open(path, &self.registry, lenient) {
            Ok((doc, warnings)) => {
                self.set_document(doc);
                self.settings.remember(path);
                self.warnings = warnings.iter().map(ToString::to_string).collect();
                self.info(format!("Opened {}", path.display()));
            }
            Err(e) if e.lenient_would_help() && !lenient => {
                self.lenient = Some(Lenient {
                    source: Source::File(path.to_path_buf()),
                    error: e.to_string(),
                });
            }
            Err(e) => {
                self.error(format!("{}: {e}", path.display()));
                self.open_error = Some(format!("{}\n\n{e}", path.display()));
            }
        }
    }

    fn open_example(&mut self, index: usize, lenient: bool) {
        let example = EXAMPLES[index];
        match Document::parse(example.json, &self.registry, None, lenient) {
            Ok((doc, warnings)) => {
                self.set_document(doc);
                self.warnings = warnings.iter().map(ToString::to_string).collect();
                self.info(format!(
                    "Opened the example {} (Save As to keep it)",
                    example.file
                ));
            }
            Err(e) if !lenient && matches!(e, mrvs_core::file::LoadError::Param { .. }) => {
                self.lenient = Some(Lenient {
                    source: Source::Example(index),
                    error: e.to_string(),
                });
            }
            Err(e) => self.error(format!("{}: {e}", example.file)),
        }
    }

    /// Saves to the document's file, or asks where. Returns whether it saved.
    fn save(&mut self) -> bool {
        match self.doc.path().map(Path::to_path_buf) {
            Some(path) => self.save_to(&path),
            None => self.save_as(),
        }
    }

    fn save_as(&mut self) -> bool {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("MRVS pipeline", &["json"])
            .set_file_name(match self.doc.path() {
                Some(_) => self.doc.title(),
                None => "pipeline.json".to_string(),
            });
        if let Some(dir) = self.doc.path().and_then(Path::parent) {
            dialog = dialog.set_directory(dir);
        }
        let Some(mut path) = dialog.save_file() else {
            return false;
        };
        if path.extension().is_none() {
            path.set_extension("json");
        }
        self.save_to(&path)
    }

    fn save_to(&mut self, path: &Path) -> bool {
        match self.doc.save_as(path) {
            Ok(()) => {
                self.settings.remember(path);
                self.info(format!("Saved {}", path.display()));
                true
            }
            Err(e) => {
                self.error(format!("Couldn't save {}: {e}", path.display()));
                false
            }
        }
    }

    fn undo(&mut self) {
        if !self.doc.undo() {
            self.info("Nothing to undo");
        }
    }

    fn redo(&mut self) {
        if !self.doc.redo() {
            self.info("Nothing to redo");
        }
    }

    fn delete_selected(&mut self) {
        for id in self.view.selected().to_vec() {
            self.doc.remove_node(id);
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let cmd = Modifiers::COMMAND;
        let shift = Modifiers::COMMAND | Modifiers::SHIFT;
        let pressed = |m, k| ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(m, k)));
        // Shifted shortcuts first: Ctrl+Z also matches Ctrl+Shift+Z.
        if pressed(shift, Key::S) {
            self.save_as();
        } else if pressed(cmd, Key::S) {
            self.save();
        }
        if pressed(cmd, Key::N) {
            self.request(Replace::New);
        }
        if pressed(cmd, Key::O) {
            self.request(Replace::OpenDialog);
        }
        if pressed(cmd, Key::R) {
            self.render.open = true;
        }
        // Text fields have their own undo.
        if !ctx.egui_wants_keyboard_input() {
            if pressed(shift, Key::Z) || pressed(cmd, Key::Y) {
                self.redo();
            } else if pressed(cmd, Key::Z) {
                self.undo();
            }
            if pressed(Modifiers::NONE, Key::Delete) {
                self.delete_selected();
            }
        }
    }

    fn menu_bar(&mut self, ui: &mut Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.add(button("New", "Ctrl+N")).clicked() {
                    self.request(Replace::New);
                }
                if ui.add(button("Open…", "Ctrl+O")).clicked() {
                    self.request(Replace::OpenDialog);
                }
                ui.menu_button("Open Recent", |ui| {
                    if self.settings.recent.is_empty() {
                        ui.weak("No recent files");
                    }
                    let mut chosen = None;
                    for path in &self.settings.recent {
                        if ui.button(path.display().to_string()).clicked() {
                            chosen = Some(path.clone());
                        }
                    }
                    if !self.settings.recent.is_empty() {
                        ui.separator();
                        if ui.button("Clear").clicked() {
                            self.settings.recent.clear();
                        }
                    }
                    if let Some(path) = chosen {
                        self.request(Replace::Open(path));
                    }
                });
                ui.menu_button("Examples", |ui| {
                    for (i, example) in EXAMPLES.iter().enumerate() {
                        if ui
                            .button(example.title)
                            .on_hover_text(example.file)
                            .clicked()
                        {
                            self.request(Replace::Example(i));
                        }
                    }
                });
                ui.separator();
                if ui.add(button("Save", "Ctrl+S")).clicked() {
                    self.save();
                }
                if ui.add(button("Save As…", "Ctrl+Shift+S")).clicked() {
                    self.save_as();
                }
                ui.separator();
                if ui.button("Quit").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Edit", |ui| {
                if ui
                    .add_enabled(self.doc.can_undo(), button("Undo", "Ctrl+Z"))
                    .clicked()
                {
                    self.undo();
                }
                if ui
                    .add_enabled(self.doc.can_redo(), button("Redo", "Ctrl+Shift+Z"))
                    .clicked()
                {
                    self.redo();
                }
                ui.separator();
                let selected = !self.view.selected().is_empty();
                if ui.add_enabled(selected, button("Delete", "Del")).clicked() {
                    self.delete_selected();
                }
            });
            ui.menu_button("Render", |ui| {
                if ui.add(button("Render…", "Ctrl+R")).clicked() {
                    self.render.open = true;
                }
                if ui
                    .add_enabled(self.render.is_running(), egui::Button::new("Cancel Render"))
                    .clicked()
                {
                    self.render.cancel();
                }
            });
            ui.menu_button("View", |ui| {
                if ui
                    .add(button("Fit to Window", "double-click"))
                    .on_hover_text("Show the whole pipeline (or double-click the background)")
                    .clicked()
                {
                    self.view.fit();
                }
                ui.separator();
                ui.checkbox(&mut self.view.show_formats, "Port formats")
                    .on_hover_text("The format negotiated on each port, next to its name");
                ui.checkbox(&mut self.view.show_forms, "Connection signal forms")
                    .on_hover_text(
                        "Label analog connections with their form: composite, S-Video, YPbPr…",
                    );
                ui.checkbox(&mut self.settings.simple, "Simple Mode")
                    .on_hover_text(
                        "Open nodes in Simple mode: a few scales from 0 (pristine) to 7 \
                         (ruined) instead of every parameter. Each node can switch.",
                    );
                ui.separator();
                let mut preview = !self.settings.hide_preview;
                if ui
                    .checkbox(&mut preview, "Preview")
                    .on_hover_text("The selected node's output, under the graph")
                    .changed()
                {
                    self.settings.hide_preview = !preview;
                }
            });
        });
    }

    /// The structural check (ports and connections, no media opened), redone when the graph
    /// changes.
    fn structure(&mut self) -> Result<(), String> {
        if self
            .check
            .as_ref()
            .is_none_or(|(g, _)| g != self.doc.graph())
        {
            let result = match self.doc.graph().nodes().next() {
                None => Err("the pipeline is empty".to_string()),
                Some(_) => self
                    .doc
                    .graph()
                    .check(&self.registry)
                    .map_err(|e| e.to_string()),
            };
            self.check = Some((self.doc.graph().clone(), result));
        }
        self.check.as_ref().expect("set above").1.clone()
    }

    /// Why the pipeline can't render as it is, if it can't.
    fn blocked(&self) -> Option<String> {
        match self.check.as_ref().map(|(_, r)| r) {
            Some(Err(e)) => Some(e.clone()),
            _ => self
                .checked
                .as_ref()
                .filter(|(_, current)| *current)
                .and_then(|(c, _)| c.error.clone()),
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            for kind in SignalKind::ALL {
                ui.colored_label(kind_colour(kind), format!("⏺ {kind}"));
            }
            ui.separator();
            let warn = ui.visuals().warn_fg_color;
            match (self.check.as_ref().map(|(_, r)| r), &self.checked) {
                (Some(Err(e)), _) => {
                    if self.doc.graph().nodes().next().is_some() {
                        ui.colored_label(warn, format!("Not complete: {e}"));
                    }
                }
                (_, Some((checked, true))) => match &checked.error {
                    Some(e) => {
                        ui.colored_label(ui.visuals().error_fg_color, format!("Can't render: {e}"));
                    }
                    None => {
                        ui.label("✔ Ready to render");
                        let count = checked.notice_count();
                        if count > 0 {
                            let list = self.notice_list(checked);
                            ui.colored_label(
                                warn,
                                format!("⚠ {count} notice{}", if count == 1 { "" } else { "s" }),
                            )
                            .on_hover_text(list);
                        }
                    }
                },
                _ => {
                    ui.weak("Checking…");
                }
            }
            if let Some(status) = self.render.status() {
                ui.separator();
                if ui
                    .link(status)
                    .on_hover_text("Show the render window")
                    .clicked()
                {
                    self.render.open = true;
                }
            }
            if let Some(m) = &self.message {
                ui.separator();
                if m.error {
                    ui.colored_label(ui.visuals().error_fg_color, &m.text);
                } else {
                    ui.label(&m.text);
                }
            }
        });
    }

    /// The notices as `label: text` lines.
    fn notice_list(&self, checked: &Checked) -> String {
        let graph = self.doc.graph();
        checked
            .notices
            .iter()
            .flat_map(|(id, texts)| {
                let label = graph.node(*id).map_or("?", |n| n.label.as_str());
                texts.iter().map(move |t| format!("{label}: {t}"))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The last refusal or confirmation, over the graph for a few seconds.
    fn toast(&self, ui: &Ui) {
        let Some(m) = self.message.as_ref().filter(|m| m.error) else {
            return;
        };
        let age = m.at.elapsed();
        if age > TOAST {
            return;
        }
        ui.ctx().request_repaint_after(TOAST - age);
        let rect = ui.max_rect();
        egui::Area::new(egui::Id::new("toast"))
            .fixed_pos(egui::pos2(rect.center().x, rect.bottom() - 16.0))
            .pivot(egui::Align2::CENTER_BOTTOM)
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(rect.width() * 0.8);
                    ui.colored_label(ui.visuals().error_fg_color, &m.text);
                });
            });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if self.quit_render {
            let mut answer = None;
            egui::Modal::new(egui::Id::new("quit-render")).show(ctx, |ui| {
                ui.heading("A render is running");
                ui.label("Stop it and quit? The file it was writing is removed.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Stop and quit").clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Keep rendering").clicked()
                        || ui.input(|i| i.key_pressed(Key::Escape))
                    {
                        answer = Some(false);
                    }
                });
            });
            if let Some(stop) = answer {
                self.quit_render = false;
                if stop {
                    // Closing again goes on to the unsaved-changes question, if there is one;
                    // dropping the job waits for the render to remove its partial file.
                    self.render.cancel();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        if let Some(what) = self.pending.clone() {
            let mut answer = None;
            egui::Modal::new(egui::Id::new("unsaved")).show(ctx, |ui| {
                ui.heading("Unsaved changes");
                ui.label(format!(
                    "Save the changes to \"{}\" first?",
                    self.doc.title()
                ));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        answer = Some(Some(true));
                    }
                    if ui.button("Don't save").clicked() {
                        answer = Some(Some(false));
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        answer = Some(None);
                    }
                });
            });
            match answer {
                Some(Some(save)) => {
                    self.pending = None;
                    if !save || self.save() {
                        self.perform(what);
                    }
                }
                Some(None) => self.pending = None,
                None => {}
            }
        }

        if let Some(offer) = &self.lenient {
            let mut answer = None;
            egui::Modal::new(egui::Id::new("lenient")).show(ctx, |ui| {
                ui.heading("The pipeline has parameters this version can't use");
                ui.label(&offer.error);
                ui.label("Open it anyway, with those parameters at their defaults?");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Open with defaults").clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        answer = Some(false);
                    }
                });
            });
            if let Some(yes) = answer {
                let source = offer.source.clone();
                self.lenient = None;
                if yes {
                    match source {
                        Source::File(path) => self.open(&path, true),
                        Source::Example(i) => self.open_example(i, true),
                    }
                }
            }
        }

        if let Some(error) = &self.open_error {
            let mut close = false;
            egui::Modal::new(egui::Id::new("open-error")).show(ctx, |ui| {
                ui.heading("Couldn't open the pipeline");
                ui.label(error);
                ui.add_space(8.0);
                close = ui.button("OK").clicked()
                    || ui.input(|i| i.key_pressed(Key::Escape) || i.key_pressed(Key::Enter));
            });
            if close {
                self.open_error = None;
            }
        }

        if !self.warnings.is_empty() {
            let mut open = true;
            egui::Window::new("Opened with defaults")
                .open(&mut open)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.label("These parameters were ignored; the nodes use their defaults:");
                    for w in &self.warnings {
                        ui.label(format!("• {w}"));
                    }
                });
            if !open {
                self.warnings.clear();
            }
        }

        if let Some((id, text, error)) = &mut self.rename {
            let mut done = None;
            egui::Modal::new(egui::Id::new("rename")).show(ctx, |ui| {
                ui.heading("Rename");
                let response = ui.text_edit_singleline(text);
                response.request_focus();
                if let Some(e) = error {
                    ui.colored_label(ui.visuals().error_fg_color, e.as_str());
                }
                ui.horizontal(|ui| {
                    let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if ui.button("Rename").clicked() || enter {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        done = Some(false);
                    }
                });
            });
            match done {
                Some(true) => match self.doc.rename(*id, text) {
                    Ok(()) => self.rename = None,
                    Err(e) => *error = Some(e),
                },
                Some(false) => self.rename = None,
                None => {}
            }
        }
    }

    fn run_actions(&mut self, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Rename(id) => {
                    if let Some(node) = self.doc.graph().node(id) {
                        self.rename = Some((id, node.label.clone(), None));
                    }
                }
                Action::Duplicate(id) => {
                    self.doc.duplicate_node(id);
                }
                Action::Delete(id) => self.doc.remove_node(id),
            }
        }
    }
}

fn write_png(path: &Path, image: &egui::ColorImage) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let [w, h] = image.size;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let bytes: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
    encoder
        .write_header()
        .and_then(|mut w| w.write_image_data(&bytes))
        .map_err(|e| e.to_string())
}

/// A menu entry with its shortcut.
fn button<'a>(text: &'a str, shortcut: &'a str) -> egui::Button<'a> {
    egui::Button::new(text).shortcut_text(shortcut)
}

impl eframe::App for MrvsApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            if self.render.is_running() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.quit_render = true;
            } else if self.doc.is_dirty() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.pending = Some(Replace::Quit);
            }
        }
        if std::mem::take(&mut self.quit) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.shortcuts(&ctx);

        let graph = resolved(&self.doc);
        if self.structure().is_ok() {
            self.checked = self
                .live
                .update(&graph, &ctx)
                .map(|(c, current)| (c.clone(), current));
        }

        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("palette")
            .resizable(true)
            .default_size(210.0)
            .show(ui, |ui| {
                if let Some(type_id) = self.palette.show(ui, &self.registry) {
                    let at = GraphView::next_position(self.doc.graph());
                    match self.doc.add_node(&self.registry, type_id, at) {
                        Ok(id) => self.view.select(Some(id)),
                        Err(e) => self.error(e),
                    }
                }
            });
        if let Some(label) = self.show.take() {
            let mut nodes = self.doc.graph().nodes();
            let id = nodes.find(|(_, n)| n.label == label).map(|(id, _)| id);
            self.view.select(id);
        }
        let selected = match self.view.selected() {
            [id] => Some(*id),
            _ => None,
        };
        let none = Checked::default();
        // Capped so that a wide parameter (a long option or path) can't squeeze out the editor.
        let room = ui.available_width();
        egui::Panel::right("params")
            .resizable(true)
            .default_size(380.0)
            .size_range(280.0..=(room * 0.5).max(300.0))
            .show(ui, |ui| {
                let checked = self.checked.as_ref().map_or(&none, |(c, _)| c);
                let selected = selected.map(|id| (id, self.view.ports(id)));
                self.params.simple_by_default = self.settings.simple;
                self.params
                    .show(ui, &mut self.doc, &self.registry, selected, checked);
            });
        if self.settings.hide_preview {
            self.preview.close(&graph);
            self.view.previewed = None;
            self.view.compared = None;
        } else {
            let height = ui.available_height();
            egui::Panel::bottom("preview")
                .resizable(true)
                .default_size(340.0)
                .size_range(140.0..=(height * 0.75).max(160.0))
                .show(ui, |ui| {
                    let view = &self.view;
                    let limits = self
                        .checked
                        .as_ref()
                        .map_or(&[][..], |(c, _)| &c.audio_limits);
                    self.preview.show(
                        ui,
                        &graph,
                        &self.registry,
                        selected,
                        |id| view.ports(id),
                        limits,
                    );
                });
            self.view.previewed = self.preview.previewed();
            self.view.compared = self.preview.compared();
            self.settings.waveform = self.preview.scopes.waveform;
            self.settings.vectorscope = self.preview.scopes.vectors;
        }
        egui::CentralPanel::default().show(ui, |ui| {
            let mut refusal = None;
            let checked = self.checked.as_ref().map_or(&none, |(c, _)| c);
            let actions = self
                .view
                .show(ui, &mut self.doc, &self.registry, checked, &mut refusal);
            if let Some(reason) = refusal {
                self.error(reason);
            }
            self.toast(ui);
            self.run_actions(actions);
        });
        self.dialogs(&ctx);
        let blocked = self.blocked();
        self.render
            .show(&ctx, &mut self.doc, &self.registry, blocked.as_deref());

        if let Some(note) = self.doc.take_note() {
            self.info(note);
        }

        // One undo step per gesture: commit once nothing is being dragged or typed.
        let busy = ctx.dragged_id().is_some()
            || ctx.input(|i| i.pointer.any_down())
            || ctx.egui_wants_keyboard_input();
        if !busy {
            self.doc.commit();
        }

        let title = format!(
            "{}{} — MRVS",
            self.doc.title(),
            if self.doc.is_dirty() { " *" } else { "" }
        );
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Let the layout settle (panels and node sizes take a frame or two), and the preview
        // arrive (for up to a minute), first.
        let preview = &self.preview;
        let settled = self.settings.hide_preview
            || preview.previewed().is_none()
            || preview.is_current()
            || preview.preview().error().is_some();
        let Some((path, frames, sent)) = &mut self.screenshot else {
            return;
        };
        *frames += 1;
        if !*sent && *frames >= 10 && (settled || *frames > 3600) {
            *sent = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
        ctx.request_repaint();
        let image = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(image) = image {
            if let Err(e) = write_png(path, &image) {
                eprintln!("error: couldn't write {}: {e}", path.display());
            }
            self.allow_close = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.settings);
    }
}
