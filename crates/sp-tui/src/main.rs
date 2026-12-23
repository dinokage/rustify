//! Terminal UI for spotify-rust: a view over the core's [`AppState`].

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

use crate::ui::Ui;

/// How often the progress bar is redrawn while something is playing.
const TICK: Duration = Duration::from_millis(250);

#[derive(Parser, Debug)]
#[command(name = "sp-tui", version, about = "Terminal UI for spotify-rust")]
struct Cli {
    /// Path to config.json (default: the platform config directory).
    #[arg(long)]
    config: Option<PathBuf>,
    /// Only attach to a running Soloist daemon; never start one.
    #[arg(long)]
    no_spawn: bool,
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

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    if !std::io::stdout().is_terminal() {
        bail!("sp-tui needs a terminal; use sp-cli for scripted use");
    }
    init_logging(cli.verbose)?;
    let config = sp_app::load_config(cli.config).await?;
    let app = sp_app::start(
        &config,
        StartOptions {
            spawn_soloist: !cli.no_spawn,
            raw_frames: false,
            web_api: true,
        },
    );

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

async fn run(terminal: &mut DefaultTerminal, mut app: App) -> Result<()> {
    let mut ui = Ui {
        notice: app.web_api_error.take(),
        ..Ui::default()
    };
    // Also the first use of the login session: its answer tells the core
    // (and the footer) whether the Web API is usable.
    if ui.notice.is_none() {
        app.core.send(AppCommand::LoadPlaylists).await;
    }
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut dirty = true;
    while !ui.quit {
        if dirty {
            let state = app.state.borrow_and_update().clone();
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
