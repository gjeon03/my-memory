#[path = "../app/mod.rs"]
mod app;

use anyhow::{Context, Result, bail};
use eframe::egui;
use std::{env, path::PathBuf};

const USAGE: &str = "my-memory [--data-dir PATH]";

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let data_dir = match args.as_slice() {
        [] => {
            PathBuf::from(env::var_os("HOME").context("HOME is unavailable; use --data-dir PATH")?)
                .join("Library/Application Support/My Memory")
        }
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{USAGE}");
            return Ok(());
        }
        [flag, path] if flag == "--data-dir" && !path.is_empty() => PathBuf::from(path),
        _ => bail!("{USAGE}"),
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("My Memory")
            .with_inner_size([1320.0, 810.0])
            .with_min_inner_size([640.0, 450.0]),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "My Memory",
        options,
        Box::new(move |cc| Ok(Box::new(app::MemoryApp::new(&cc.egui_ctx, &data_dir)?))),
    )
    .map_err(|e| {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("My Memory · 보관소 열기 실패")
            .set_description(e.to_string())
            .show();
        anyhow::anyhow!("{e}")
    })
}
