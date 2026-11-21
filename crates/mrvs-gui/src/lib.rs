//! `mrvs-gui`: the MRVS graphical pipeline editor. It edits the same pipeline files `mrvs render`
//! reads.
//!
//! Part of MRVS, the Modular Retro Video Simulator. See `docs/ARCHITECTURE.md`.
//!
//! - [`document`]: the pipeline being edited, its file and its undo [`history`]; no UI.
//! - [`graph_view`]: the node editor (`egui-snarl`) over the document's graph.
//! - [`palette`]: the module types by category, searchable.
//! - [`params_panel`]: the selected node's parameters, generated from their metadata.
//! - [`preview_panel`]: the selected node's output, with a timeline and field stepping
//!   (`mrvs_frontend::preview` does the work).
//! - [`render`]: rendering on a background thread, as `mrvs render` does; [`render_dialog`] is
//!   its window, with what each module cost ([`cost`]).
//! - [`live_check`]: the pipeline built in the background after each edit, for its notices and
//!   errors.
//! - [`app`]: the window, menus, shortcuts and dialogs.
//! - [`examples`]: the example pipelines, built in.

pub mod app;
pub mod cost;
pub mod document;
pub mod examples;
pub mod graph_view;
pub mod history;
pub mod live_check;
pub mod palette;
pub mod params_panel;
pub mod preview_panel;
pub mod render;
pub mod render_dialog;
pub mod scopes;
