//! Terminal UI for spotify-rust: a view over the core's [`AppState`].

mod cover;
mod ui;
mod view;

use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::Parser;
use crossterm::event::{
    DisableMouseCapture, EnableMouseCapture, Event, EventStream, KeyEventKind, MouseEventKind,
};
use futures_util::StreamExt;
use ratatui::DefaultTerminal;
use sp_app::{App, StartOptions};
use sp_core::{AppCommand, PlaybackStatus, now_unix_ms};
use sp_os::MediaKeys;

use crate::ui::Ui;

/// How often the progress bar is redrawn while something is playing.
const TICK: Duration = Duration::from_millis(250);
/// How long the main thread serves the system's run loop between checks for
/// new state and for the UI having quit.
const MEDIA_KEY_POLL: Duration = Duration::from_millis(50);

#[derive(Parser, Debug)]
#[command(name = "sp-tui", version, about = "Terminal UI for spotify-rust")]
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
    /// Log more to the log file (-v info, -vv debug, -vvv trace).
    #[arg(short, long, action = clap::ArgAction::Count)]
    verbose: u8,
}

/// Logs go to a file: the terminal belongs to the UI.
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

/// The terminal session: runs on the runtime's threads, so that the main
/// thread stays free for the operating system's media-key delivery.
async fn session(app: App) -> Result<()> {
    // `init` also installs a panic hook that restores the terminal.
    let mut terminal = ratatui::init();
    // Mouse reporting is switched off again on the way out, also when the
    // way out is a panic: a terminal left reporting prints escape codes.
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = crossterm::execute!(std::io::stdout(), DisableMouseCapture);
        previous_hook(info);
    }));
    let captured = crossterm::execute!(std::io::stdout(), EnableMouseCapture);
    let result = match captured {
        Ok(()) => run(&mut terminal, app).await,
        Err(error) => Err(error).context("enabling mouse support"),
    };
    let _ = crossterm::execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    result
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if !std::io::stdout().is_terminal() {
        bail!("sp-tui needs a terminal; use sp-cli for scripted use");
    }
    init_logging(cli.verbose)?;
    let runtime = tokio::runtime::Runtime::new().context("starting the async runtime")?;
    let app = runtime.block_on(async {
        let config = sp_app::load_config(cli.config).await?;
        anyhow::Ok(sp_app::start(
            &config,
            StartOptions {
                spawn_soloist: !cli.no_spawn,
                raw_frames: false,
                web_api: true,
            },
        ))
    })?;

    let core = app.core.clone();
    let mut state = app.state.clone();
    let ui = runtime.spawn(session(app));

    // Media keys arrive on the main thread's run loop (macOS), so this
    // thread does nothing else until the UI has finished.
    let mut media_keys = if cli.no_media_keys {
        None
    } else {
        match MediaKeys::start(move |command| {
            core.try_send(command);
        }) {
            Ok(keys) => Some(keys),
            Err(error) => {
                tracing::info!(%error, "running without media keys");
                None
            }
        }
    };
    while !ui.is_finished() {
        sp_os::pump(MEDIA_KEY_POLL);
        if let Some(keys) = &mut media_keys
            && state.has_changed().unwrap_or(false)
        {
            let snapshot = state.borrow_and_update().clone();
            keys.update(&snapshot, now_unix_ms());
        }
    }
    // Withdraw from the system's media controls before the terminal is left.
    media_keys.take();
    runtime.block_on(ui).context("the UI task failed")?
}

async fn run(terminal: &mut DefaultTerminal, mut app: App) -> Result<()> {
    let mut ui = Ui {
        notice: app.web_api_error.take(),
        ..Ui::default()
    };
    // Also the first use of the login session: its answer tells the core
    // (and the footer) whether the Web API is usable.
    if ui.notice.is_none() {
        app.core.send(AppCommand::LoadLibrary).await;
    }
    // Covers are fetched and decoded off this loop and arrive on a channel.
    let covers = sp_app::covers();
    let (cover_tx, mut cover_rx) = tokio::sync::mpsc::channel::<ui::Cover>(4);
    let mut cover_url: Option<String> = None;
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut dirty = true;
    while !ui.quit {
        if dirty {
            let state = app.state.borrow_and_update().clone();
            let wanted = state
                .playback
                .track
                .as_ref()
                .and_then(|track| track.cover(sp_core::CoverSize::Small))
                .map(|cover| cover.url.clone());
            if wanted != cover_url {
                cover_url = wanted.clone();
                ui.cover = None;
                if let (Some(url), Some(covers)) = (wanted, covers.clone()) {
                    let done = cover_tx.clone();
                    tokio::spawn(async move {
                        let decoded = match covers.fetch(&url).await {
                            Ok(bytes) => {
                                tokio::task::spawn_blocking(move || cover::decode(&url, &bytes))
                                    .await
                                    .unwrap_or_else(|error| Err(error.to_string()))
                            }
                            Err(error) => Err(error),
                        };
                        match decoded {
                            Ok(cover) => {
                                let _ = done.send(cover).await;
                            }
                            Err(error) => tracing::warn!(%error, "no cover for this track"),
                        }
                    });
                }
            }
            terminal.draw(|frame| view::draw(frame, &mut ui, &state, now_unix_ms()))?;
            dirty = false;
        }
        tokio::select! {
            event = events.next() => match event {
                Some(Ok(Event::Key(key))) if key.kind == KeyEventKind::Press => {
                    let state = app.state.borrow().clone();
                    for command in ui.on_key(key, &state) {
                        if !app.core.send(command).await {
                            bail!("the core stopped unexpectedly");
                        }
                    }
                    dirty = true;
                }
                Some(Ok(Event::Mouse(mouse))) => {
                    // Plain pointer movement does nothing here.
                    if mouse.kind != MouseEventKind::Moved {
                        let state = app.state.borrow().clone();
                        for command in ui.on_mouse(mouse, &state, now_unix_ms()) {
                            if !app.core.send(command).await {
                                bail!("the core stopped unexpectedly");
                            }
                        }
                        dirty = true;
                    }
                }
                Some(Ok(_)) => dirty = true,
                Some(Err(error)) => return Err(error).context("reading terminal input"),
                None => break,
            },
            Some(cover) = cover_rx.recv() => {
                // A cover that arrives after the track changed is dropped.
                if cover_url.as_deref() == Some(cover.url.as_str()) {
                    ui.cover = Some(cover);
                    dirty = true;
                }
            }
            changed = app.state.changed() => {
                if changed.is_err() {
                    bail!("the core stopped unexpectedly");
                }
                dirty = true;
            }
            _ = tick.tick() => {
                // Only a moving progress bar (or a quota countdown) needs a
                // redraw without an event.
                let state = app.state.borrow();
                dirty |= state.playback.status == PlaybackStatus::Playing
                    || state.library.quota_until_ms.is_some();
            }
        }
    }
    Ok(())
}
