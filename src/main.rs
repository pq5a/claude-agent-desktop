//! Claude Agent Desktop: a Windows app that runs a Claude Code-style agent loop
//! against the Anthropic Messages API, with an egui interface.
// Hide the console window in release builds. Debug builds keep it for logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod api;
mod backend;
mod claude_md;
mod commands;
mod config;
mod cost;
mod events;
mod git;
mod logging;
mod paths;
mod permissions;
mod prompt;
#[cfg(test)]
mod repo_checks;
mod secrets;
mod session;
mod tools;
mod ui;
mod update;
mod version;

use std::path::PathBuf;
use std::sync::Arc;

use config::{AppConfig, AppDirs, Settings};

fn main() {
    let args: Vec<String> = std::env::args().collect();

    // Helper mode, started by a finished update: replace the old exe, then relaunch it.
    if let Some(pos) = args.iter().position(|a| a == "--apply-update") {
        let code = match args.get(pos + 1) {
            Some(target) => update::run_apply_helper(&PathBuf::from(target)),
            None => 2,
        };
        std::process::exit(code);
    }

    let dirs = AppDirs::new();
    if let Err(e) = std::fs::create_dir_all(&dirs.root) {
        eprintln!("Could not create {}: {e}", dirs.root.display());
    }
    let _log_guard = logging::init(&dirs.logs_dir());

    let (config, config_warning) = AppConfig::load_or_create(&dirs.config_file());
    if let Some(warning) = &config_warning {
        tracing::warn!("{warning}");
    }
    let settings = Settings::load(&dirs.settings_file(), &config);
    let key = secrets::load_key();

    let http = match api::ApiClient::build_http() {
        Ok(http) => http,
        Err(e) => {
            eprintln!("Could not start the network client: {e}");
            std::process::exit(1);
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("Could not start the async runtime: {e}");
            std::process::exit(1);
        }
    };

    let workspace = settings
        .last_workspace
        .clone()
        .filter(|p| p.is_dir())
        .or_else(dirs::home_dir)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(std::env::temp_dir);

    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = std::sync::mpsc::channel();

    let has_key = key.is_some();
    let sessions_dir = dirs.sessions_dir();
    let settings_path = dirs.settings_file();
    let repo = config.github_repo.clone();

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("Claude Agent")
        .with_inner_size([1000.0, 720.0])
        .with_min_inner_size([520.0, 400.0]);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")) {
        viewport = viewport.with_icon(Arc::new(icon));
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let result = eframe::run_native(
        "Claude Agent",
        options,
        Box::new(move |cc| {
            let emit = Arc::new(agent::Emitter {
                tx: ev_tx,
                ctx: cc.egui_ctx.clone(),
            });
            runtime.spawn(backend::run(
                cmd_rx,
                emit,
                http,
                config.clone(),
                sessions_dir,
                workspace.clone(),
                key,
            ));
            // Keep the runtime alive for the whole GUI session.
            std::mem::forget(runtime);
            Ok(Box::new(ui::App::new(
                ev_rx,
                cmd_tx,
                config,
                settings,
                settings_path,
                has_key,
                workspace,
                repo,
            )))
        }),
    );

    if let Err(e) = result {
        eprintln!("The window could not be opened: {e}");
        std::process::exit(1);
    }
}
