//! Desktop shell for the event viewer.
#![forbid(unsafe_code)]
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> eframe::Result {
    // `--demo` shows the built-in sample log instead of the live one, so the
    // program can be tried on any machine and compared like for like.
    let demo = std::env::args_os().skip(1).any(|a| a == "--demo");
    let source = if demo {
        ev_probe::demo_source()
    } else {
        ev_probe::default_source()
    };
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(if demo {
                "Event Viewer (demo data)"
            } else {
                "Event Viewer"
            })
            .with_inner_size([1180.0, 720.0])
            .with_min_inner_size([760.0, 460.0]),
        ..Default::default()
    };
    eframe::run_native(
        "rust-eventviewer",
        options,
        Box::new(move |cc| {
            Ok(Box::new(ev_app::app::EventViewerApp::new(
                &cc.egui_ctx,
                source,
            )))
        }),
    )
}
