//! `mrvs-gui [PIPELINE.json]`: the MRVS graphical pipeline editor.

// A release build on Windows opens no console window beside the GUI.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::path::PathBuf;

/// mimalloc rather than the system allocator (#205): glibc keeps a heap per thread, and every
/// preview run starts new threads, so freed frame buffers piled up across a session.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> eframe::Result<()> {
    let file = std::env::args_os().nth(1).map(PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("MRVS")
            .with_app_id("mrvs-gui")
            .with_icon(mrvs_gui::icon())
            .with_inner_size([1440.0, 880.0])
            .with_min_inner_size([800.0, 500.0]),
        ..Default::default()
    };
    eframe::run_native(
        "mrvs-gui",
        options,
        Box::new(|cc| Ok(Box::new(mrvs_gui::app::MrvsApp::new(cc, file)))),
    )
}
