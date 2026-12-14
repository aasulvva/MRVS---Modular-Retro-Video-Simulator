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
pub mod audio_meters;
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

/// The window icon: `packaging/icons/mrvs.png` (drawn by `make_icon.py` there), built in.
pub fn icon() -> egui::IconData {
    let png = include_bytes!("../../../packaging/icons/mrvs.png");
    let mut reader = png::Decoder::new(std::io::Cursor::new(&png[..]))
        .read_info()
        .expect("the built-in icon is a valid PNG");
    let size = reader
        .output_buffer_size()
        .expect("the icon fits in memory");
    let mut rgba = vec![0; size];
    let info = reader
        .next_frame(&mut rgba)
        .expect("the built-in icon is a valid PNG");
    assert!(
        info.color_type == png::ColorType::Rgba && info.bit_depth == png::BitDepth::Eight,
        "the built-in icon is 8-bit RGBA"
    );
    rgba.truncate(info.buffer_size());
    egui::IconData {
        rgba,
        width: info.width,
        height: info.height,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn icon_decodes() {
        let icon = super::icon();
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
    }
}
