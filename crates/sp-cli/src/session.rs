//! Wires the Soloist backend to the core actor for CLI commands.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use sp_core::{AppCommand, AppState, Config, CoreActor, CoreHandle, SoloistStatus};
use sp_soloist::SoloistConfig;
use tokio::sync::{mpsc, watch};

use crate::render;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const ACK_TIMEOUT: Duration = Duration::from_secs(4);
/// How long a just-started daemon gets to restore its stored login.
const LOGIN_GRACE: Duration = Duration::from_secs(5);
/// Grace period for follow-up events (volume_changed, playback_changed, ...)
/// after a command is acknowledged.
const SETTLE: Duration = Duration::from_millis(400);

pub struct Session {
    pub core: CoreHandle,
    pub state: watch::Receiver<Arc<AppState>>,
    /// Raw inbound WebSocket frames, when requested.
    pub raw_frames: Option<mpsc::Receiver<String>>,
}

pub struct SessionOptions {
    /// Spawn Soloist when no running daemon is discovered. A spawned daemon
    /// keeps running after this process exits. One-shot playback commands
    /// only attach, so a typo never starts a Connect device as a side effect.
    pub spawn_if_missing: bool,
    pub raw_frames: bool,
}

impl Session {
    pub fn start(config: &Config, options: SessionOptions) -> Self {
        let (raw_tx, raw_rx) = if options.raw_frames {
            let (tx, rx) = mpsc::channel(256);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let backend = sp_soloist::spawn(SoloistConfig {
            device_name: config.device_name.clone(),
            spawn_if_missing: options.spawn_if_missing,
            raw_frames: raw_tx,
            // A daemon we start outlives this process (the default), so its
            // output needs somewhere to go.
            log_file: sp_core::config::soloist_log_file().ok(),
            volume_file: sp_core::config::volume_file().ok(),
            ..SoloistConfig::default()
        });
        let (actor, core) = CoreActor::new(backend.events, backend.commands);
        tokio::spawn(actor.run());
        let state = core.subscribe();
        Self {
            core,
            state,
            raw_frames: raw_rx,
        }
    }

    /// Waits until Soloist is connected and has reported its login state.
    pub async fn wait_ready(&mut self) -> Result<Arc<AppState>> {
        let ready = tokio::time::timeout(
            CONNECT_TIMEOUT,
            self.state.wait_for(|s| {
                s.soloist.is_terminal()
                    || (s.soloist == SoloistStatus::Connected && s.device.is_some())
            }),
        )
        .await
        .map(|result| result.map(|state| state.clone()));
        let state = match ready {
            Ok(Ok(state)) => state,
            Ok(Err(_)) => bail!("core stopped unexpectedly"),
            Err(_) => {
                let status = render::soloist_status(&self.state.borrow().soloist);
                bail!(
                    "timed out waiting for soloist ({status}); is it running? try `sp-cli daemon start`"
                );
            }
        };
        if state.soloist.is_terminal() {
            bail!("{}", render::soloist_status(&state.soloist));
        }
        // A freshly started daemon reports "logged out" for a moment while it
        // restores its stored session (about 0.6 s in practice).
        let state = if state.device.as_ref().is_some_and(|d| d.logged_in) {
            state
        } else {
            let _ = tokio::time::timeout(
                LOGIN_GRACE,
                self.state.wait_for(|s| {
                    s.soloist.is_terminal() || s.device.as_ref().is_some_and(|d| d.logged_in)
                }),
            )
            .await;
            self.state.borrow().clone()
        };
        if !state.device.as_ref().is_some_and(|d| d.logged_in) {
            bail!(
                "soloist is not logged in — pair it once with: soloist -n \"{}\" --pair",
                sp_core::APP_NAME
            );
        }
        // Soloist pushes playback_state right after auth_state; give it a moment.
        let _ = tokio::time::timeout(
            SETTLE,
            self.state
                .wait_for(|s| s.playback.track.is_some() || s.playback.volume.is_some()),
        )
        .await;
        // ...and the reply to the get_queue the backend sends on connect.
        let _ = tokio::time::timeout(
            SETTLE,
            self.state
                .wait_for(|s| !s.queue.upcoming.is_empty() || !s.queue.previous.is_empty()),
        )
        .await;
        Ok(self.state.borrow().clone())
    }

    /// Sends one intent and waits for Soloist to acknowledge or reject it.
    pub async fn execute(
        &mut self,
        command: AppCommand,
        expects_ack: bool,
    ) -> Result<Arc<AppState>> {
        let before = self.state.borrow().clone();
        if before.last_error.is_some() {
            self.core.send(AppCommand::ClearError).await;
            let _ =
                tokio::time::timeout(SETTLE, self.state.wait_for(|s| s.last_error.is_none())).await;
        }
        let acks_before = self.state.borrow().command_acks;
        if !self.core.send(command).await {
            bail!("core stopped unexpectedly");
        }
        let wait = self.state.wait_for(|s| {
            s.last_error.is_some()
                || (expects_ack && s.command_acks > acks_before)
                || s.soloist.is_terminal()
        });
        let timeout = if expects_ack { ACK_TIMEOUT } else { SETTLE };
        match tokio::time::timeout(timeout, wait).await {
            Ok(Ok(state)) => {
                if let Some(error) = &state.last_error {
                    return Err(anyhow!("{error}"));
                }
                if state.soloist.is_terminal() {
                    bail!("{}", render::soloist_status(&state.soloist));
                }
            }
            Ok(Err(_)) => bail!("core stopped unexpectedly"),
            Err(_) if expects_ack => {
                bail!("soloist did not acknowledge the command within {ACK_TIMEOUT:?}")
            }
            Err(_) => {}
        }
        // Let the resulting state events land (and catch late errors).
        tokio::time::sleep(SETTLE).await;
        let state = self.state.borrow().clone();
        if let Some(error) = &state.last_error {
            return Err(anyhow!("{error}"));
        }
        Ok(state)
    }
}
