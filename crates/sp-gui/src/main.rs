//! Desktop UI for spotify-rust: a window over the core's [`AppState`].

mod images;
mod nav;
mod now_playing;
mod pages;
mod player;
mod shell;
mod sidebar;
#[cfg(test)]
mod testing;
mod theme;
mod tray;

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use clap::Parser;
use eframe::egui;
use sp_app::{App, StartOptions};
use sp_core::{AppCommand, Config, PlaybackStatus, now_unix_ms};

use crate::images::Images;
use sp_os::MediaKeys;

/// How often the scrubber moves while something is playing.
const TICK: Duration = Duration::from_millis(200);

#[derive(Parser, Debug)]
#[command(name = "sp-gui", version, about = "Desktop UI for spotify-rust")]
struct Cli {
    /// Path to config.json (default: the platform config directory).
    #[arg(long)]
    config: Option<PathBuf>,
    /// Only attach to a running Soloist daemon; never start one.
    #[arg(long)]
    no_spawn: bool,
    /// Do not register for the keyboard's media keys or the system's Now
    /// Playing display.
    #[arg(long)]
    no_media_keys: bool,
    /// Do not add an item to the menu bar.
    #[arg(long)]
    no_tray: bool,
    /// Log more to the log file (-v info, -vv debug, -vvv trace).
    #[arg(short, long, action = clap::ArgAction::Count)]
    verbose: u8,
}

fn init_logging(verbosity: u8) -> Result<()> {
    let level = match verbosity {
        0 => tracing::Level::WARN,
        1 => tracing::Level::INFO,
        2 => tracing::Level::DEBUG,
        _ => tracing::Level::TRACE,
    };
    let path = sp_core::config::log_file()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_ansi(false)
        .with_writer(Mutex::new(file))
        .init();
    Ok(())
}

struct Gui {
    app: App,
    runtime: tokio::runtime::Handle,
    view: nav::View,
    images: Images,
    media_keys: Option<MediaKeys>,
    tray: Option<tray::Tray>,
    config: Config,
    /// Where the configuration was loaded from, if not the default place.
    config_path: Option<PathBuf>,
}

impl Gui {
    fn new(
        cc: &eframe::CreationContext<'_>,
        mut app: App,
        runtime: tokio::runtime::Handle,
        config: Config,
        cli: &Cli,
    ) -> Self {
        theme::apply_style(&cc.egui_ctx);
        // Wake the window whenever the core publishes a new state.
        let mut changes = app.state.clone();
        let ctx = cc.egui_ctx.clone();
        runtime.spawn(async move {
            while changes.changed().await.is_ok() {
                ctx.request_repaint();
            }
        });
        let view = nav::View {
            notice: app.web_api_error.take(),
            ..nav::View::default()
        };
        // Also the first use of the login session: its answer tells the core
        // whether the Web API is usable.
        if view.notice.is_none() {
            app.core.try_send(AppCommand::LoadLibrary);
            app.core.try_send(AppCommand::LoadHome);
        }
        // The window's event loop is the main thread's run loop, which is
        // what the system delivers media keys on.
        let media_keys = (!cli.no_media_keys)
            .then(|| {
                let core = app.core.clone();
                let ctx = cc.egui_ctx.clone();
                MediaKeys::start(move |command| {
                    core.try_send(command);
                    ctx.request_repaint();
                })
                .map_err(|error| tracing::info!(%error, "running without media keys"))
                .ok()
            })
            .flatten();
        let tray = (!cli.no_tray)
            .then(|| tray::Tray::start(app.core.clone(), cc.egui_ctx.clone()))
            .flatten();
        Self {
            tray,
            images: Images::new(sp_app::covers(), runtime.clone()),
            app,
            runtime,
            view,
            media_keys,
            config,
            config_path: cli.config.clone(),
        }
    }
}

impl eframe::App for Gui {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let state = self.app.state.borrow_and_update().clone();
        let now = now_unix_ms();
        if let Some(keys) = &mut self.media_keys {
            keys.update(&state, now);
        }
        if let Some(tray) = &mut self.tray {
            tray.show_track(state.playback.track.as_ref().map(|t| t.display_name()));
        }
        let (mut out, mut save) = (Vec::new(), false);
        let mut cx = nav::Cx {
            state: &state,
            images: &mut self.images,
            out: &mut out,
            now_ms: now,
            config: &mut self.config,
            save_config: &mut save,
        };
        shell::draw(ui, &mut self.view, &mut cx);
        for command in out {
            if !self.app.core.try_send(command) {
                tracing::warn!("the core is busy or has stopped; an action was dropped");
            }
        }
        if save {
            let (config, path) = (self.config.clone(), self.config_path.clone());
            self.runtime.spawn(async move {
                if let Err(error) = sp_app::save_config(&config, path).await {
                    tracing::warn!(%error, "the settings could not be saved");
                }
            });
        }
        // Only a moving scrubber needs a frame without an event.
        if state.playback.status == PlaybackStatus::Playing {
            ui.ctx().request_repaint_after(TICK);
        }
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    init_logging(cli.verbose)?;
    let runtime = tokio::runtime::Runtime::new().context("starting the async runtime")?;
    let (config, app) = runtime.block_on(async {
        let config = sp_app::load_config(cli.config.clone()).await?;
        let app = sp_app::start(
            &config,
            StartOptions {
                spawn_soloist: !cli.no_spawn,
                raw_frames: false,
                web_api: true,
            },
        );
        anyhow::Ok((config, app))
    })?;
    let handle = runtime.handle().clone();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(sp_core::APP_NAME)
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size(shell::MIN_SIZE),
        ..Default::default()
    };
    eframe::run_native(
        sp_core::APP_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(Gui::new(cc, app, handle, config, &cli)))),
    )
    .map_err(|error| anyhow!("the window could not be opened: {error}"))
}
