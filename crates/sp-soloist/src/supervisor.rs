//! Attach-or-spawn supervision loop bridging Soloist to the core's channels.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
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
    let supervisor = Supervisor {
        config,
        commands: command_rx,
        events: event_tx,
        child: None,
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
    /// The daemon process, only if *we* spawned it. `kill_on_drop` is set.
    child: Option<Child>,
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

    /// Kills a daemon we spawned. An attached daemon is never touched.
    async fn stop(&mut self) {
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
        let mut command = Command::new(&binary);
        command
            .args(self.config.spawn_args())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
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
        let mut session = Session::start(ws, self.events.clone(), self.config.raw_frames.clone());
        // Soloist pushes auth_state / playback_state by itself; the queue must be asked for.
        for frame in encode_command(&PlayerCommand::GetQueue { limit: 0 }) {
            if !session.send(frame).await {
                return Flow::Retry("soloist writer stopped".to_string());
            }
        }
        loop {
            tokio::select! {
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
