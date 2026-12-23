//! Attach-or-spawn supervision loop bridging Soloist to the core's channels.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use sp_core::{PlayerCommand, PlayerEvent, SoloistStatus};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::client::{self, Session, WsStream};
use crate::config::{EXIT_CODE_EXPIRED, SoloistConfig};
use crate::discovery;
use crate::error::SoloistError;
use crate::paths;
use crate::protocol::encode_command;

/// "No volume seen yet" marker (real volumes are 0..=100).
const VOLUME_UNKNOWN: u8 = u8::MAX;
/// How often a changed volume is written to `volume_file`.
const VOLUME_SAVE_INTERVAL: Duration = Duration::from_millis(250);
/// Time allowed for `soloist --version`.
// Generous: this runs beside the connection, never in its way, and the
// first launch of a binary can take seconds on a loaded machine.
const VERSION_TIMEOUT: Duration = Duration::from_secs(8);
/// The daemon log is started afresh once it grows past this.
const LOG_MAX_BYTES: u64 = 1024 * 1024;

/// How long a spawned daemon gets to die after being killed at shutdown.
const KILL_TIMEOUT: Duration = Duration::from_secs(1);

/// Handle to a running Soloist supervisor.
///
/// Send [`PlayerCommand`]s into `commands`, read [`PlayerEvent`]s from
/// `events`. Dropping every command sender, or the event receiver, shuts the
/// supervisor down (killing a daemon it spawned, never one it attached to).
#[derive(Debug)]
pub struct SoloistBackend {
    pub commands: mpsc::Sender<PlayerCommand>,
    pub events: mpsc::Receiver<PlayerEvent>,
    /// Completes when the supervisor has stopped (shutdown or terminal status).
    pub task: JoinHandle<()>,
}

/// Starts the supervisor on the current Tokio runtime.
///
/// Never fails synchronously: discovery, spawn and connection problems arrive
/// as [`PlayerEvent::Status`]. Must be called from within a Tokio runtime.
pub fn spawn(config: SoloistConfig) -> SoloistBackend {
    let (commands, command_rx) = mpsc::channel(config.command_buffer.max(1));
    let (event_tx, events) = mpsc::channel(config.event_buffer.max(1));
    if config.report_build_expiry {
        tokio::spawn(report_build_expiry(config.binary.clone(), event_tx.clone()));
    }
    let supervisor = Supervisor {
        config,
        commands: command_rx,
        events: event_tx,
        child: None,
        volume: Arc::new(AtomicU8::new(VOLUME_UNKNOWN)),
        saved_volume: VOLUME_UNKNOWN,
    };
    SoloistBackend {
        commands,
        events,
        task: tokio::spawn(supervisor.run()),
    }
}

/// Why a phase of the supervisor loop ended without a connection.
enum Flow {
    /// Transient: back off, then discover / spawn / dial again.
    Retry(String),
    /// Give up for good with this status.
    Terminal(SoloistStatus),
    /// The frontend went away.
    Shutdown,
}

struct Supervisor {
    config: SoloistConfig,
    commands: mpsc::Receiver<PlayerCommand>,
    events: mpsc::Sender<PlayerEvent>,
    /// The daemon process, only if *we* spawned it. Killed on shutdown unless
    /// `keep_daemon_running` is set.
    child: Option<Child>,
    /// Last volume the daemon reported (`VOLUME_UNKNOWN` until one arrives).
    volume: Arc<AtomicU8>,
    /// The value last written to `volume_file`.
    saved_volume: u8,
}

impl Supervisor {
    async fn run(mut self) {
        let mut attempt: u32 = 0;
        if self.status(SoloistStatus::Connecting).await {
            loop {
                let flow = match self.connect().await {
                    Ok(ws) => {
                        attempt = 0;
                        self.session(ws).await
                    }
                    Err(flow) => flow,
                };
                let reason = match flow {
                    Flow::Retry(reason) => reason,
                    Flow::Terminal(status) => {
                        warn!(?status, "soloist supervisor giving up");
                        self.status(status).await;
                        break;
                    }
                    Flow::Shutdown => break,
                };
                attempt = attempt.saturating_add(1);
                if self
                    .config
                    .max_reconnect_attempts
                    .is_some_and(|max| attempt > max)
                {
                    warn!(%reason, "soloist supervisor out of reconnect attempts");
                    self.status(SoloistStatus::Failed { reason }).await;
                    break;
                }
                let delay = self.config.backoff_delay(attempt);
                warn!(attempt, ?delay, %reason, "soloist unavailable; retrying");
                if !self.status(SoloistStatus::Reconnecting { attempt }).await {
                    break;
                }
                match self.guarded(tokio::time::sleep(delay)).await {
                    // A daemon exiting mid-backoff is just one more reason to retry.
                    Ok(()) | Err(Flow::Retry(_)) => {}
                    Err(Flow::Terminal(status)) => {
                        self.status(status).await;
                        break;
                    }
                    Err(Flow::Shutdown) => break,
                }
            }
        }
        self.stop().await;
        debug!("soloist supervisor stopped");
    }

    /// Emits a lifecycle status. `false` when the event receiver is gone.
    async fn status(&mut self, status: SoloistStatus) -> bool {
        self.events.send(PlayerEvent::Status(status)).await.is_ok()
    }

    /// Writes the last seen volume to `volume_file` if it changed.
    async fn persist_volume(&mut self) {
        let Some(path) = self.config.volume_file.clone() else {
            return;
        };
        let volume = self.volume.load(Ordering::Relaxed);
        if volume == VOLUME_UNKNOWN || volume == self.saved_volume {
            return;
        }
        if let Some(parent) = path.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        match tokio::fs::write(&path, volume.to_string()).await {
            Ok(()) => self.saved_volume = volume,
            Err(error) => debug!(%error, path = %path.display(), "could not save the volume"),
        }
    }

    /// The volume to start a daemon with, if one was saved.
    async fn saved_initial_volume(&self) -> Option<u8> {
        let path = self.config.volume_file.as_ref()?;
        let text = tokio::fs::read_to_string(path).await.ok()?;
        text.trim().parse::<u8>().ok().filter(|v| *v <= 100)
    }

    /// Kills a daemon we spawned, unless it is meant to outlive us. An
    /// attached daemon is never touched.
    async fn stop(&mut self) {
        self.persist_volume().await;
        if self.config.keep_daemon_running {
            if let Some(child) = self.child.take() {
                info!(pid = ?child.id(), "leaving the soloist daemon running");
            }
            return;
        }
        if let Some(mut child) = self.child.take() {
            info!("stopping the soloist daemon we spawned");
            if let Err(error) = child.start_kill() {
                debug!(%error, "soloist child was already gone");
            }
            if tokio::time::timeout(KILL_TIMEOUT, child.wait())
                .await
                .is_err()
            {
                warn!("soloist child did not exit after being killed");
            }
        }
    }

    /// Runs `work` while staying responsive to everything else: commands sent
    /// while disconnected are rejected with an error event (so the core never
    /// blocks on a full channel), a dropped frontend means shutdown, and the
    /// exit of a spawned daemon is noticed immediately.
    async fn guarded<T>(&mut self, work: impl Future<Output = T>) -> Result<T, Flow> {
        tokio::pin!(work);
        loop {
            tokio::select! {
                output = &mut work => return Ok(output),
                command = self.commands.recv() => match command {
                    None => return Err(Flow::Shutdown),
                    Some(command) => {
                        debug!(?command, "dropping command: soloist is not connected");
                        let event = PlayerEvent::Error { message: "soloist is not connected".to_string() };
                        if self.events.send(event).await.is_err() {
                            return Err(Flow::Shutdown);
                        }
                    }
                },
                () = self.events.closed() => return Err(Flow::Shutdown),
                exit = wait_child(&mut self.child) => {
                    self.child = None;
                    return Err(exit_flow(exit));
                }
            }
        }
    }

    /// Discovery-first: attach to a live daemon if one is advertised, else
    /// spawn our own and wait for it to publish its port.
    async fn connect(&mut self) -> Result<WsStream, Flow> {
        let data_dir = match paths::resolve_data_dir(self.config.data_dir.as_deref()) {
            Ok(dir) => dir,
            Err(error) => {
                return Err(Flow::Terminal(SoloistStatus::Failed {
                    reason: error.to_string(),
                }));
            }
        };
        let probe_timeout = self.config.probe_timeout;
        let discovered = self
            .guarded(discovery::discover_with_timeout(&data_dir, probe_timeout))
            .await?;
        let addr = match discovered {
            Ok(Some(addr)) => {
                debug!(%addr, spawned_by_us = self.child.is_some(), "found a running soloist daemon");
                addr
            }
            Err(error @ SoloistError::NonLoopback(_)) => {
                return Err(non_loopback(&data_dir, &error));
            }
            other => {
                if let Err(error) = other {
                    warn!(%error, "ignoring unusable soloist endpoint files");
                }
                if self.child.is_none() {
                    if !self.config.spawn_if_missing {
                        return Err(Flow::Retry("no running soloist daemon found".to_string()));
                    }
                    self.spawn_child().await?;
                }
                let wait = wait_for_endpoint(
                    data_dir.clone(),
                    self.config.port_wait_timeout,
                    self.config.port_poll_interval,
                    probe_timeout,
                );
                match self.guarded(wait).await? {
                    Ok(addr) => addr,
                    Err(error @ SoloistError::NonLoopback(_)) => {
                        return Err(non_loopback(&data_dir, &error));
                    }
                    Err(error) => return Err(Flow::Retry(error.to_string())),
                }
            }
        };
        let connect_timeout = self.config.connect_timeout;
        match self.guarded(client::connect(addr, connect_timeout)).await? {
            Ok(ws) => Ok(ws),
            Err(error @ SoloistError::NonLoopback(_)) => Err(non_loopback(&data_dir, &error)),
            Err(error) => Err(Flow::Retry(error.to_string())),
        }
    }

    async fn spawn_child(&mut self) -> Result<(), Flow> {
        let override_path = self.config.binary.clone();
        let resolved = self
            .guarded(tokio::task::spawn_blocking(move || {
                paths::resolve_binary(override_path.as_deref())
            }))
            .await?;
        let binary = match resolved {
            Ok(Ok(binary)) => binary,
            Ok(Err(_)) => return Err(Flow::Terminal(SoloistStatus::BinaryNotFound)),
            Err(error) => return Err(Flow::Retry(format!("binary lookup failed: {error}"))),
        };
        let (stdout, stderr) = daemon_output(self.config.log_file.as_deref());
        let keep = self.config.keep_daemon_running;
        let initial_volume = self.saved_initial_volume().await;
        let mut command = Command::new(&binary);
        command.args(self.config.spawn_args());
        if let Some(volume) = initial_volume {
            command.arg("--initial-volume").arg(volume.to_string());
        }
        command
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .kill_on_drop(!keep);
        if keep {
            detach(&mut command);
        }
        match command.spawn() {
            Ok(child) => {
                info!(binary = %binary.display(), pid = ?child.id(), "spawned soloist");
                self.child = Some(child);
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Err(Flow::Terminal(SoloistStatus::BinaryNotFound))
            }
            Err(error) => Err(Flow::Retry(SoloistError::Spawn(error).to_string())),
        }
    }

    /// Pumps one connection until it is lost or the frontend goes away.
    async fn session(&mut self, ws: WsStream) -> Flow {
        if !self.status(SoloistStatus::Connected).await {
            return Flow::Shutdown;
        }
        info!("connected to soloist");
        let mut session = Session::start(
            ws,
            self.events.clone(),
            self.config.raw_frames.clone(),
            Arc::clone(&self.volume),
        );
        let mut save_tick = tokio::time::interval(VOLUME_SAVE_INTERVAL);
        // Soloist pushes auth_state / playback_state by itself; the queue must
        // be asked for, and only once it is logged in: a daemon that has just
        // started rejects commands until it has restored its session.
        let mut queue_requested = false;
        let login = session.login_signal();
        loop {
            tokio::select! {
                () = login.notified(), if !queue_requested => {
                    queue_requested = true;
                    for frame in encode_command(&PlayerCommand::GetQueue { limit: 0 }) {
                        if !session.send(frame).await {
                            return Flow::Retry("soloist writer stopped".to_string());
                        }
                    }
                }
                _ = save_tick.tick() => self.persist_volume().await,
                command = self.commands.recv() => match command {
                    None => {
                        session.shutdown().await;
                        return Flow::Shutdown;
                    }
                    Some(command) => {
                        // Multi-frame commands (repeat) go out back to back, in order.
                        for frame in encode_command(&command) {
                            if !session.send(frame).await {
                                return Flow::Retry("soloist writer stopped".to_string());
                            }
                        }
                    }
                },
                reason = session.closed() => return match reason {
                    Some(reason) if !self.events.is_closed() => Flow::Retry(reason),
                    _ => Flow::Shutdown,
                },
                () = self.events.closed() => {
                    session.shutdown().await;
                    return Flow::Shutdown;
                }
                exit = wait_child(&mut self.child) => {
                    self.child = None;
                    return exit_flow(exit);
                }
            }
        }
    }
}

fn non_loopback(data_dir: &Path, error: &SoloistError) -> Flow {
    Flow::Terminal(SoloistStatus::Failed {
        reason: format!("{error} (advertised in {})", data_dir.display()),
    })
}

/// Resolves when the spawned daemon exits; never resolves when there is none.
async fn wait_child(child: &mut Option<Child>) -> io::Result<ExitStatus> {
    match child {
        Some(child) => child.wait().await,
        None => std::future::pending().await,
    }
}

/// Exit code 10 is the 90-day build expiry: terminal. Anything else is retried.
fn exit_flow(exit: io::Result<ExitStatus>) -> Flow {
    match exit {
        Ok(status) if status.code() == Some(EXIT_CODE_EXPIRED) => {
            Flow::Terminal(SoloistStatus::BinaryExpired)
        }
        Ok(status) => Flow::Retry(format!("soloist exited unexpectedly ({status})")),
        Err(error) => Flow::Retry(format!("could not wait for soloist: {error}")),
    }
}

/// Polls until the daemon advertises an endpoint that accepts TCP, bounded by `timeout`.
async fn wait_for_endpoint(
    data_dir: PathBuf,
    timeout: Duration,
    poll_interval: Duration,
    probe_timeout: Duration,
) -> Result<SocketAddr, SoloistError> {
    let poll = async {
        loop {
            match discovery::discover_with_timeout(&data_dir, probe_timeout).await {
                Ok(Some(addr)) => return Ok(addr),
                Err(error @ SoloistError::NonLoopback(_)) => return Err(error),
                // Missing, half-written or stale files: keep waiting.
                Ok(None) | Err(_) => tokio::time::sleep(poll_interval).await,
            }
        }
    };
    tokio::time::timeout(timeout, poll)
        .await
        .map_err(|_| SoloistError::Timeout("waiting for soloist to publish ws.port"))?
}

/// Looks the build date up once and tells the core when the build expires.
async fn report_build_expiry(binary: Option<PathBuf>, events: mpsc::Sender<PlayerEvent>) {
    let resolved =
        tokio::task::spawn_blocking(move || paths::resolve_binary(binary.as_deref())).await;
    let Ok(Ok(binary)) = resolved else {
        return;
    };
    match crate::build::build_expiry_ms(&binary, VERSION_TIMEOUT).await {
        Some(expires_at_ms) => {
            let _ = events
                .send(PlayerEvent::BuildExpiry { expires_at_ms })
                .await;
        }
        None => debug!(binary = %binary.display(), "could not read the soloist build date"),
    }
}

/// Puts the daemon in its own process group so a Ctrl-C aimed at the frontend
/// (delivered to the whole foreground group) does not also stop playback.
#[cfg(unix)]
fn detach(command: &mut Command) {
    command.process_group(0);
}

#[cfg(windows)]
fn detach(command: &mut Command) {
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

#[cfg(not(any(unix, windows)))]
fn detach(_command: &mut Command) {}

/// Opens the daemon log for appending; falls back to discarding the output.
fn daemon_output(log_file: Option<&std::path::Path>) -> (Stdio, Stdio) {
    let Some(path) = log_file else {
        return (Stdio::null(), Stdio::null());
    };
    let open = || -> io::Result<(std::fs::File, std::fs::File)> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Soloist logs the account's username, so keep the file private, and
        // start it afresh rather than letting it grow without bound.
        let oversized = std::fs::metadata(path).is_ok_and(|m| m.len() > LOG_MAX_BYTES);
        let mut options = std::fs::OpenOptions::new();
        options.create(true);
        if oversized {
            options.write(true).truncate(true);
        } else {
            options.append(true);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        Ok((file.try_clone()?, file))
    };
    match open() {
        Ok((out, err)) => (Stdio::from(out), Stdio::from(err)),
        Err(error) => {
            warn!(path = %path.display(), %error, "cannot open the soloist log; discarding daemon output");
            (Stdio::null(), Stdio::null())
        }
    }
}
