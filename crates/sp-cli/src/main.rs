//! `sp-cli` — developer/debug harness for the spotify-rust core.
//!
//! A deliberately dumb view: it parses arguments into `AppCommand` intents,
//! renders `AppState` snapshots, and calls `sp-auth` / `sp-api` for the
//! Web API debugging commands.

mod dotenv;
mod render;
mod session;
mod webapi;

use std::io::{IsTerminal, Write};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use sp_core::{AppCommand, Config, RepeatMode, now_unix_ms};

use session::{Session, SessionOptions};

#[derive(Parser)]
#[command(
    name = "sp-cli",
    version,
    about = "Debug CLI for the spotify-rust headless core"
)]
struct Cli {
    /// Path to config.json (default: the platform config dir for spotify-rust).
    #[arg(long, global = true)]
    config: Option<std::path::PathBuf>,
    /// Log verbosity on stderr (-v info, -vv debug, -vvv trace).
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    verbose: u8,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show Soloist daemon discovery, playback and Web API login status.
    Status,
    /// Follow playback live (spawns Soloist if it is not already running).
    Watch {
        /// Print every inbound Soloist WebSocket frame verbatim (for recording fixtures).
        #[arg(long, conflicts_with = "json")]
        raw: bool,
        /// Print each AppState snapshot as a JSON line.
        #[arg(long)]
        json: bool,
        /// Print the first full snapshot and exit.
        #[arg(long)]
        once: bool,
    },
    /// Play a Spotify URI / open.spotify.com link, or resume when omitted.
    Play {
        uri: Option<String>,
    },
    Pause,
    /// Toggle play/pause.
    Toggle,
    Next,
    Prev,
    /// Seek to an absolute position in ms, or relative with +ms / -ms.
    #[command(allow_negative_numbers = true)]
    Seek {
        position: String,
    },
    /// Set volume 0-100, or adjust relatively with +n / -n.
    #[command(allow_negative_numbers = true)]
    Volume {
        level: String,
    },
    /// on | off | toggle
    Shuffle {
        mode: String,
    },
    /// off | context | track | cycle
    Repeat {
        mode: String,
    },
    /// Show the previous/upcoming queue.
    Queue {
        /// Maximum entries to print per section.
        #[arg(default_value_t = 10)]
        limit: usize,
    },
    /// Append a track to the queue.
    Add {
        uri: String,
    },
    /// Become the active Spotify Connect device.
    Activate,
    /// Give up active-device status.
    Deactivate,
    /// Authorize the Web API (OAuth 2.0 PKCE; opens your browser).
    Login {
        /// Only print the authorization URL instead of opening a browser.
        #[arg(long)]
        no_browser: bool,
    },
    /// Remove stored Web API credentials from the OS keyring.
    Logout,
    /// Search the catalog (GET /search with best_match=true).
    Search {
        query: Vec<String>,
        /// Comma-separated entity types.
        #[arg(
            short = 't',
            long = "type",
            default_value = "track,album,artist,playlist"
        )]
        types: String,
        #[arg(short, long, default_value_t = 5)]
        limit: u32,
    },
    /// GET a raw Web API path (e.g. `/me/playlists?limit=5`) and print the JSON.
    Raw {
        path: String,
    },
    /// Call every read-only Web API endpoint once and report which decode.
    Check {
        /// Test the endpoints that modify the account instead: creates a
        /// private scratch playlist, edits it and deletes it, and saves and
        /// removes one track in the library.
        #[arg(long)]
        write: bool,
    },
    /// List the account's Spotify Connect devices.
    Devices,
    /// Move playback to another device (name fragment or id).
    Transfer {
        device: String,
        /// Start playing on the target even if playback was paused.
        #[arg(long)]
        play: bool,
    },
    /// Start or stop the Soloist daemon. A daemon started here keeps running
    /// after this command (and any frontend) exits.
    Daemon {
        #[command(subcommand)]
        action: DaemonAction,
    },
}

#[derive(Subcommand, Debug)]
enum DaemonAction {
    /// Start Soloist if it is not running, and wait until it is connected.
    Start,
    /// Stop the running Soloist daemon (playback stops for every frontend).
    Stop,
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    init_logging(cli.verbose);
    if let Err(error) = run(cli).await {
        eprintln!("error: {error:#}");
        std::process::exit(1);
    }
}

fn init_logging(verbosity: u8) {
    let level = match verbosity {
        0 => tracing::Level::WARN,
        1 => tracing::Level::INFO,
        2 => tracing::Level::DEBUG,
        _ => tracing::Level::TRACE,
    };
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .init();
}

/// Loads `config.json` (if present), then applies `SPOTIFY_CLIENT_ID`: the
/// process environment wins, then `./.env`, then `<config_dir>/.env`.
async fn load_config(path: Option<std::path::PathBuf>) -> Result<Config> {
    let explicit = path.is_some();
    let path = match path {
        Some(path) => path,
        None => sp_core::config::config_file()?,
    };
    let config = match tokio::fs::read_to_string(&path).await {
        Ok(text) => {
            Config::from_json_str(&text).with_context(|| format!("in {}", path.display()))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !explicit => Config::default(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let key = sp_core::config::CLIENT_ID_ENV;
    let from_env = std::env::var(key).ok().filter(|v| !v.trim().is_empty());
    let client_id = match from_env {
        Some(value) => Some(value),
        None => dotenv::find(key, sp_core::config::config_dir().ok().as_deref()).await,
    };
    Ok(config.with_client_id_override(client_id))
}

async fn run(cli: Cli) -> Result<()> {
    let config = load_config(cli.config).await?;
    match cli.command {
        Command::Status => status(&config).await,
        Command::Watch { raw, json, once } => watch(&config, raw, json, once).await,
        Command::Queue { limit } => {
            let mut session = attach(&config);
            session.wait_ready().await?;
            let state = session.execute(AppCommand::RefreshQueue, false).await?;
            println!("{}", render::queue(&state, limit));
            Ok(())
        }
        Command::Login { no_browser } => webapi::login(&config, no_browser).await,
        Command::Logout => webapi::logout(&config).await,
        Command::Search {
            query,
            types,
            limit,
        } => webapi::search(&config, &query.join(" "), &types, limit).await,
        Command::Raw { path } => webapi::raw(&config, &path).await,
        Command::Check { write: false } => webapi::check(&config).await,
        Command::Check { write: true } => webapi::check_writes(&config).await,
        Command::Devices => webapi::devices(&config).await,
        Command::Transfer { device, play } => webapi::transfer(&config, &device, play).await,
        Command::Daemon { action } => daemon(&config, action).await,
        playback => {
            let command = playback_intent(playback)?;
            let mut session = attach(&config);
            session.wait_ready().await?;
            let state = session.execute(command, true).await?;
            println!("{}", render::details(&state, now_unix_ms()));
            Ok(())
        }
    }
}

async fn daemon(config: &Config, action: DaemonAction) -> Result<()> {
    let data_dir = sp_soloist::resolve_data_dir(None)?;
    match action {
        DaemonAction::Start => {
            let already = sp_soloist::discover(&data_dir).await?.is_some();
            let mut session = Session::start(
                config,
                SessionOptions {
                    spawn_if_missing: true,
                    raw_frames: false,
                },
            );
            let state = session.wait_ready().await?;
            println!(
                "soloist: {} ({})",
                render::soloist_status(&state.soloist),
                if already {
                    "was already running"
                } else {
                    "started; it keeps running until `sp-cli daemon stop`"
                }
            );
            if !already && let Ok(log) = sp_core::config::soloist_log_file() {
                println!("log: {}", log.display());
            }
            Ok(())
        }
        DaemonAction::Stop => {
            match sp_soloist::stop_daemon(&data_dir, Duration::from_secs(10)).await? {
                sp_soloist::StopOutcome::Stopped { pid } => {
                    println!("soloist: stopped (pid {pid})")
                }
                sp_soloist::StopOutcome::NotRunning => println!("soloist: not running"),
            }
            Ok(())
        }
    }
}

fn attach(config: &Config) -> Session {
    Session::start(
        config,
        SessionOptions {
            spawn_if_missing: false,
            raw_frames: false,
        },
    )
}

/// Maps a playback subcommand onto a core intent. Only argument syntax is
/// handled here; clamping, toggling and URI validation live in `sp-core`.
fn playback_intent(command: Command) -> Result<AppCommand> {
    Ok(match command {
        Command::Play { uri: Some(uri) } => AppCommand::Play { uri },
        Command::Play { uri: None } => AppCommand::Resume,
        Command::Pause => AppCommand::Pause,
        Command::Toggle => AppCommand::TogglePlayPause,
        Command::Next => AppCommand::Next,
        Command::Prev => AppCommand::Previous,
        Command::Seek { position } => match parse_relative(&position)? {
            Amount::Absolute(ms) => AppCommand::Seek { position_ms: ms },
            Amount::Relative(delta) => AppCommand::SeekRelative { delta_ms: delta },
        },
        Command::Volume { level } => match parse_relative(&level)? {
            Amount::Absolute(volume) => AppCommand::SetVolume {
                volume: u8::try_from(volume.min(100)).unwrap_or(100),
            },
            Amount::Relative(delta) => AppCommand::AdjustVolume {
                delta: i16::try_from(delta.clamp(-100, 100)).unwrap_or(0),
            },
        },
        Command::Shuffle { mode } => match mode.to_ascii_lowercase().as_str() {
            "on" | "true" => AppCommand::SetShuffle { enabled: true },
            "off" | "false" => AppCommand::SetShuffle { enabled: false },
            "toggle" => AppCommand::ToggleShuffle,
            other => bail!("invalid shuffle mode {other:?} (expected on, off or toggle)"),
        },
        Command::Repeat { mode } => {
            if mode.eq_ignore_ascii_case("cycle") {
                AppCommand::CycleRepeat
            } else {
                AppCommand::SetRepeat {
                    mode: mode.parse::<RepeatMode>()?,
                }
            }
        }
        Command::Add { uri } => AppCommand::AddToQueue { uri },
        Command::Activate => AppCommand::Activate,
        Command::Deactivate => AppCommand::Deactivate,
        _ => bail!("not a playback command"),
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Amount {
    Absolute(u64),
    Relative(i64),
}

/// `1234` is absolute; `+1234` / `-1234` are relative.
fn parse_relative(input: &str) -> Result<Amount> {
    let input = input.trim();
    let parsed = if input.starts_with(['+', '-']) {
        input.parse::<i64>().map(Amount::Relative).ok()
    } else {
        input.parse::<u64>().map(Amount::Absolute).ok()
    };
    parsed.with_context(|| format!("invalid number {input:?} (use N, +N or -N)"))
}

async fn status(config: &Config) -> Result<()> {
    let discovered = match sp_soloist::resolve_data_dir(None) {
        Ok(data_dir) => sp_soloist::discover(&data_dir).await,
        Err(error) => Err(error),
    };
    match discovered {
        Ok(Some(addr)) => println!("soloist: running, WebSocket at ws://{addr}"),
        Ok(None) => println!("soloist: not running (start it with `sp-cli daemon start`)"),
        Err(error) => println!("soloist: {error}"),
    }
    println!("web api: {}", webapi::status_line(config).await);

    let mut session = attach(config);
    match session.wait_ready().await {
        Ok(_) => {
            // The build date arrives from a side task; give it a moment.
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                session
                    .state
                    .wait_for(|s| s.soloist_expires_at_ms.is_some()),
            )
            .await;
            let state = session.state.borrow().clone();
            let now = now_unix_ms();
            if let Some(expiry) = render::soloist_expiry(&state, now) {
                println!("soloist build: {expiry}");
            }
            println!("{}", render::details(&state, now));
        }
        Err(error) => println!("playback: {error:#}"),
    }
    Ok(())
}

async fn watch(config: &Config, raw: bool, json: bool, once: bool) -> Result<()> {
    let mut session = Session::start(
        config,
        SessionOptions {
            spawn_if_missing: true,
            raw_frames: raw,
        },
    );

    if raw {
        let mut frames = session
            .raw_frames
            .take()
            .context("raw frame tap unavailable")?;
        loop {
            tokio::select! {
                frame = frames.recv() => match frame {
                    Some(frame) => println!("{frame}"),
                    None => break,
                },
                changed = session.state.changed() => {
                    if changed.is_err() { break; }
                    let status = session.state.borrow().soloist.clone();
                    if status.is_terminal() {
                        bail!("{}", render::soloist_status(&status));
                    }
                }
                _ = tokio::signal::ctrl_c() => break,
            }
        }
        return Ok(());
    }

    if once {
        let state = session.wait_ready().await?;
        if json {
            println!("{}", serde_json::to_string_pretty(&*state)?);
        } else {
            println!("{}", render::details(&state, now_unix_ms()));
        }
        return Ok(());
    }

    let interactive = std::io::stdout().is_terminal() && !json;
    let mut ticker = tokio::time::interval(Duration::from_millis(250));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_line = String::new();
    let mut last_status = None;
    let mut last_error = None;
    loop {
        let state = session.state.borrow_and_update().clone();
        if json {
            println!("{}", serde_json::to_string(&*state)?);
        } else {
            if last_status.as_ref() != Some(&state.soloist) {
                finish_line(interactive, &mut last_line);
                println!("soloist: {}", render::soloist_status(&state.soloist));
                last_status = Some(state.soloist.clone());
            }
            if last_error != state.last_error {
                if let Some(error) = &state.last_error {
                    finish_line(interactive, &mut last_line);
                    println!("error: {error}");
                }
                last_error = state.last_error.clone();
            }
            draw(
                interactive,
                &render::now_playing(&state, now_unix_ms()),
                &mut last_line,
            )?;
        }
        if state.soloist.is_terminal() {
            finish_line(interactive, &mut last_line);
            bail!("{}", render::soloist_status(&state.soloist));
        }

        let playing = state.playback.status == sp_core::PlaybackStatus::Playing;
        tokio::select! {
            changed = session.state.changed() => if changed.is_err() { break },
            // Local interpolation only: tick the progress display while playing.
            _ = ticker.tick(), if interactive && playing => {}
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    finish_line(interactive, &mut last_line);
    session.core.send(AppCommand::Shutdown).await;
    Ok(())
}

/// Redraws the status line in place on a TTY; prints only changes otherwise.
fn draw(interactive: bool, line: &str, last_line: &mut String) -> Result<()> {
    if line == last_line {
        return Ok(());
    }
    let mut out = std::io::stdout().lock();
    if interactive {
        write!(out, "\r\x1b[2K{line}")?;
    } else {
        // Without a TTY the ticking clock would spam; drop the position part.
        writeln!(out, "{line}")?;
    }
    out.flush()?;
    *last_line = line.to_string();
    Ok(())
}

fn finish_line(interactive: bool, last_line: &mut String) {
    if interactive && !last_line.is_empty() {
        println!();
        last_line.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn relative_amounts() {
        assert_eq!(parse_relative("1500").unwrap(), Amount::Absolute(1500));
        assert_eq!(parse_relative("+1500").unwrap(), Amount::Relative(1500));
        assert_eq!(
            parse_relative(" -15000 ").unwrap(),
            Amount::Relative(-15000)
        );
        assert!(parse_relative("abc").is_err());
        assert!(parse_relative("").is_err());
    }

    fn intent(args: &[&str]) -> Result<AppCommand> {
        let cli = Cli::try_parse_from(std::iter::once("sp-cli").chain(args.iter().copied()))?;
        playback_intent(cli.command)
    }

    #[test]
    fn subcommands_map_to_intents() {
        assert_eq!(intent(&["play"]).unwrap(), AppCommand::Resume);
        assert_eq!(
            intent(&["play", "spotify:track:abc"]).unwrap(),
            AppCommand::Play {
                uri: "spotify:track:abc".into()
            }
        );
        assert_eq!(
            intent(&["seek", "-5000"]).unwrap(),
            AppCommand::SeekRelative { delta_ms: -5000 }
        );
        assert_eq!(
            intent(&["seek", "90000"]).unwrap(),
            AppCommand::Seek { position_ms: 90000 }
        );
        assert_eq!(
            intent(&["volume", "250"]).unwrap(),
            AppCommand::SetVolume { volume: 100 }
        );
        assert_eq!(
            intent(&["volume", "+5"]).unwrap(),
            AppCommand::AdjustVolume { delta: 5 }
        );
        assert_eq!(
            intent(&["shuffle", "toggle"]).unwrap(),
            AppCommand::ToggleShuffle
        );
        assert_eq!(
            intent(&["repeat", "track"]).unwrap(),
            AppCommand::SetRepeat {
                mode: RepeatMode::Track
            }
        );
        assert_eq!(
            intent(&["repeat", "cycle"]).unwrap(),
            AppCommand::CycleRepeat
        );
        assert!(intent(&["repeat", "sometimes"]).is_err());
        assert!(intent(&["shuffle", "maybe"]).is_err());
    }
}
