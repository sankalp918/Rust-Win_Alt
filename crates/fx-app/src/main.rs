//! Desktop shell for the file explorer.
#![forbid(unsafe_code)]
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod deep;
mod icons;
mod usage;

use std::path::PathBuf;

fn main() -> eframe::Result {
    // Optional first argument: the folder to open.
    let requested = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .filter(|p| p.is_dir());
    let start = requested
        .or_else(fx_fs::places::home_dir)
        .or_else(|| {
            fx_fs::places::drives()
                .first()
                .map(|d| d.path().to_path_buf())
        })
        .unwrap_or_else(|| PathBuf::from("."));
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Explorer")
            .with_inner_size([1100.0, 680.0])
            .with_min_inner_size([700.0, 420.0]),
        ..Default::default()
    };
    eframe::run_native(
        "rust-explorer",
        options,
        Box::new(move |cc| Ok(Box::new(app::ExplorerApp::new(&cc.egui_ctx, start)))),
    )
}
