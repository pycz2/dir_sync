#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Starts the window.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use dir_sync::app::App;
use dir_sync::theme;
use eframe::egui::{IconData, ViewportBuilder};

mod picker;

type Failure = Box<dyn std::error::Error + Send + Sync>;

/// `DIR_SYNC_DATA` moves the data elsewhere, for example for a trial run.
fn data_dir() -> Result<PathBuf, Failure> {
    if let Some(dir) = std::env::var_os("DIR_SYNC_DATA") {
        return Ok(dir.into());
    }
    let dirs = directories::ProjectDirs::from("io.github", "pycz2", "dir_sync");
    Ok(dirs.ok_or("no home directory")?.data_dir().to_owned())
}

/// Two windows would write to the same sessions, so only one may run.
fn lock(data: &Path) -> Result<File, Failure> {
    fs::create_dir_all(data)?;
    let file = File::create(data.join("lock"))?;
    file.try_lock()
        .map_err(|_| "Dir Sync уже запущен / is already running")?;
    Ok(file)
}

fn start() -> Result<(), Failure> {
    let data = data_dir()?;
    let _lock = lock(&data)?;
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"));
    let viewport = ViewportBuilder::default()
        .with_title("Dir Sync")
        .with_app_id("io.github.pycz2.dir_sync")
        .with_icon(icon.unwrap_or_else(|_| IconData::default()))
        .with_inner_size([1240.0, 800.0])
        .with_min_inner_size([820.0, 520.0]);
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "Dir Sync",
        options,
        Box::new(move |cc| {
            theme::install(&cc.egui_ctx);
            Ok(Box::new(App::new(&data, Box::new(picker::pick_folder))?))
        }),
    )
    .map_err(|err| err.to_string().into())
}

fn main() {
    if let Err(err) = start() {
        picker::show_error(&err.to_string());
        std::process::exit(1);
    }
}
