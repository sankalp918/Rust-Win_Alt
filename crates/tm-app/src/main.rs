//! Desktop shell for the task manager.
#![forbid(unsafe_code)]
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;

use std::sync::Arc;
use std::time::Duration;

use tm_core::policy::TerminationPolicy;
use tm_core::sampler::{Sampler, SamplerConfig};
use tm_probe::{SysinfoControl, SysinfoSource};

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Task Manager")
            .with_inner_size([980.0, 640.0])
            .with_min_inner_size([640.0, 400.0]),
        ..Default::default()
    };
    eframe::run_native(
        "rust-task-manager",
        options,
        Box::new(|cc| {
            let source =
                SysinfoSource::new().map_err(|e| format!("cannot read system information: {e}"))?;
            let policy = TerminationPolicy::for_current_platform(std::process::id());
            let ctx = cc.egui_ctx.clone();
            let sampler = Sampler::spawn(
                Box::new(source),
                SamplerConfig {
                    interval: Duration::from_secs(1),
                    history_len: 120,
                },
            )
            .with_on_sample(move || ctx.request_repaint());
            let control: Arc<dyn tm_core::source::ProcessControl> =
                Arc::new(SysinfoControl::new(policy.clone()));
            Ok(Box::new(app::TaskManagerApp::new(sampler, control, policy)))
        }),
    )
}
