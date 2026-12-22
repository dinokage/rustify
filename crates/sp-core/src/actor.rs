//! The headless core: one Tokio task that owns [`AppState`].
//!
//! Frontends send [`AppCommand`]s and render `Arc<AppState>` snapshots from a
//! `watch` channel. The playback backend is reached only through channels of
//! domain types, so this module does no I/O of its own.

use std::sync::Arc;

use tokio::sync::{mpsc, watch};
use tracing::{debug, warn};

use crate::command::{AppCommand, PlayerCommand};
use crate::config::now_unix_ms;
use crate::event::PlayerEvent;
use crate::state::{AppState, AuthState, SoloistStatus};
use crate::uri::SpotifyUri;

const COMMAND_BUFFER: usize = 64;

/// Frontend-facing handle: cheap to clone, one per view.
#[derive(Debug, Clone)]
pub struct CoreHandle {
    commands: mpsc::Sender<AppCommand>,
    state: watch::Receiver<Arc<AppState>>,
}

impl CoreHandle {
    /// Queues an intent. Returns `false` if the core has stopped.
    pub async fn send(&self, command: AppCommand) -> bool {
        self.commands.send(command).await.is_ok()
    }

    /// Non-async variant for UI threads; returns `false` if the core has
    /// stopped or its queue is full.
    pub fn try_send(&self, command: AppCommand) -> bool {
        self.commands.try_send(command).is_ok()
    }

    /// Latest snapshot.
    pub fn snapshot(&self) -> Arc<AppState> {
        self.state.borrow().clone()
    }

    /// A receiver to await state changes on.
    pub fn subscribe(&self) -> watch::Receiver<Arc<AppState>> {
        self.state.clone()
    }
}

/// Reduces backend events and user intents into [`AppState`] snapshots.
pub struct CoreActor {
    commands: mpsc::Receiver<AppCommand>,
    events: mpsc::Receiver<PlayerEvent>,
    player: mpsc::Sender<PlayerCommand>,
    state_tx: watch::Sender<Arc<AppState>>,
    state: AppState,
    clock: fn() -> u64,
}

impl CoreActor {
    /// Wires the actor to a backend's event stream and command sink.
    pub fn new(
        events: mpsc::Receiver<PlayerEvent>,
        player: mpsc::Sender<PlayerCommand>,
    ) -> (Self, CoreHandle) {
        let (command_tx, commands) = mpsc::channel(COMMAND_BUFFER);
        let state = AppState::default();
        let (state_tx, state_rx) = watch::channel(Arc::new(state.clone()));
        let actor = Self {
            commands,
            events,
            player,
            state_tx,
            state,
            clock: now_unix_ms,
        };
        (
            actor,
            CoreHandle {
                commands: command_tx,
                state: state_rx,
            },
        )
    }

    /// Seeds the Web API session status shown to frontends.
    pub fn with_auth_state(mut self, auth: AuthState) -> Self {
        self.state.auth = auth;
        self.publish();
        self
    }

    /// Overrides the wall clock (Unix epoch ms) — for deterministic tests.
    pub fn with_clock(mut self, clock: fn() -> u64) -> Self {
        self.clock = clock;
        self
    }

    /// Runs until [`AppCommand::Shutdown`] or until every [`CoreHandle`] is dropped.
    pub async fn run(mut self) {
        let mut events_open = true;
        loop {
            tokio::select! {
                command = self.commands.recv() => match command {
                    None | Some(AppCommand::Shutdown) => break,
                    Some(command) => self.handle_command(command).await,
                },
                event = self.events.recv(), if events_open => match event {
                    Some(event) => self.handle_event(event).await,
                    None => {
                        events_open = false;
                        // Keep a terminal status (e.g. BinaryExpired) visible.
                        if !self.state.soloist.is_terminal() {
                            self.state.apply(PlayerEvent::Status(SoloistStatus::Disconnected));
                        }
                    }
                },
            }
            self.publish();
        }
        debug!("core actor stopped");
    }

    fn publish(&mut self) {
        if **self.state_tx.borrow() != self.state {
            self.state_tx.send_replace(Arc::new(self.state.clone()));
        }
    }

    async fn handle_event(&mut self, event: PlayerEvent) {
        // Event-driven follow-ups (never timer polling).
        let follow_up = match &event {
            PlayerEvent::TrackChanged(_) => Some(PlayerCommand::GetQueue { limit: 0 }),
            PlayerEvent::StateInvalidated => Some(PlayerCommand::GetState),
            _ => None,
        };
        self.state.apply(event);
        if let Some(command) = follow_up {
            self.dispatch(command).await;
        }
    }

    async fn handle_command(&mut self, command: AppCommand) {
        match self.resolve(command) {
            Ok(Some(player_command)) => {
                if let PlayerCommand::Seek { position_ms } = player_command {
                    self.state.pending_seek_ms = Some(position_ms);
                }
                self.dispatch(player_command).await;
            }
            Ok(None) => {}
            Err(message) => self.state.last_error = Some(message),
        }
    }

    async fn dispatch(&mut self, command: PlayerCommand) {
        if self.player.send(command).await.is_err() {
            warn!("playback backend is gone; dropping command");
            self.state.pending_seek_ms = None;
            self.state.last_error = Some("playback backend is not running".to_string());
        }
    }

    /// Turns an intent into a concrete backend command using current state.
    fn resolve(&mut self, command: AppCommand) -> Result<Option<PlayerCommand>, String> {
        let playback = &self.state.playback;
        Ok(Some(match command {
            AppCommand::Play { uri } => {
                let uri: SpotifyUri = uri.parse().map_err(|e: crate::CoreError| e.to_string())?;
                if !uri.is_playable() {
                    return Err(format!("{uri} is not playable"));
                }
                PlayerCommand::Play {
                    uri: uri.to_string(),
                }
            }
            AppCommand::Resume => PlayerCommand::Resume,
            AppCommand::Pause => PlayerCommand::Pause,
            AppCommand::TogglePlayPause => {
                if playback.status.is_active() {
                    PlayerCommand::Pause
                } else {
                    PlayerCommand::Resume
                }
            }
            AppCommand::Next => PlayerCommand::SkipNext,
            AppCommand::Previous => PlayerCommand::SkipPrev,
            AppCommand::Seek { position_ms } => PlayerCommand::Seek {
                position_ms: clamp_to_duration(position_ms, playback.duration_ms()),
            },
            AppCommand::SeekRelative { delta_ms } => {
                let current = self.state.progress_ms((self.clock)());
                let target = current.saturating_add_signed(delta_ms);
                PlayerCommand::Seek {
                    position_ms: clamp_to_duration(target, playback.duration_ms()),
                }
            }
            AppCommand::SetVolume { volume } => PlayerCommand::SetVolume {
                volume: volume.min(100),
            },
            AppCommand::AdjustVolume { delta } => {
                let Some(current) = playback.volume else {
                    return Err("volume is not known yet".to_string());
                };
                let volume = (i32::from(current) + i32::from(delta)).clamp(0, 100);
                PlayerCommand::SetVolume {
                    volume: u8::try_from(volume).unwrap_or(100),
                }
            }
            AppCommand::SetShuffle { enabled } => PlayerCommand::SetShuffle { enabled },
            AppCommand::ToggleShuffle => PlayerCommand::SetShuffle {
                enabled: !playback.options.shuffle,
            },
            AppCommand::SetRepeat { mode } => PlayerCommand::SetRepeat { mode },
            AppCommand::CycleRepeat => PlayerCommand::SetRepeat {
                mode: playback.options.repeat.cycle(),
            },
            AppCommand::AddToQueue { uri } => {
                let uri: SpotifyUri = uri.parse().map_err(|e: crate::CoreError| e.to_string())?;
                if !uri.is_track() {
                    return Err(format!("only tracks can be queued, got {uri}"));
                }
                PlayerCommand::AddToQueue {
                    uri: uri.to_string(),
                }
            }
            AppCommand::RefreshQueue => PlayerCommand::GetQueue { limit: 0 },
            AppCommand::RefreshState => PlayerCommand::GetState,
            AppCommand::Activate => PlayerCommand::Activate,
            AppCommand::Deactivate => PlayerCommand::Deactivate,
            AppCommand::ClearError => {
                self.state.last_error = None;
                return Ok(None);
            }
            // Handled by the run loop.
            AppCommand::Shutdown => return Ok(None),
        }))
    }
}

fn clamp_to_duration(position_ms: u64, duration_ms: Option<u64>) -> u64 {
    match duration_ms {
        Some(duration) => position_ms.min(duration),
        None => position_ms,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::model::{
        Playback, PlaybackOptions, PlaybackStatus, PositionAnchor, RepeatMode, Track,
    };

    struct Harness {
        handle: CoreHandle,
        events: mpsc::Sender<PlayerEvent>,
        player: mpsc::Receiver<PlayerCommand>,
        state: watch::Receiver<Arc<AppState>>,
        task: tokio::task::JoinHandle<()>,
    }

    async fn wait_state(
        state: &mut watch::Receiver<Arc<AppState>>,
        predicate: impl Fn(&AppState) -> bool,
    ) -> Arc<AppState> {
        tokio::time::timeout(Duration::from_secs(2), state.wait_for(|s| predicate(s)))
            .await
            .expect("timed out waiting for state")
            .expect("state channel closed")
            .clone()
    }

    fn spawn() -> Harness {
        let (events, event_rx) = mpsc::channel(16);
        let (player_tx, player) = mpsc::channel(16);
        let (actor, handle) = CoreActor::new(event_rx, player_tx);
        let state = handle.subscribe();
        let task = tokio::spawn(actor.with_clock(|| 5_000).run());
        Harness {
            handle,
            events,
            player,
            state,
            task,
        }
    }

    impl Harness {
        async fn next_player_command(&mut self) -> PlayerCommand {
            tokio::time::timeout(Duration::from_secs(2), self.player.recv())
                .await
                .expect("timed out waiting for a player command")
                .expect("player channel closed")
        }

        async fn wait_for(&mut self, predicate: impl Fn(&AppState) -> bool) -> Arc<AppState> {
            wait_state(&mut self.state, predicate).await
        }

        async fn seed_playing(&mut self) {
            let snapshot = Playback {
                status: PlaybackStatus::Playing,
                track: Some(Track {
                    uri: "spotify:track:a".into(),
                    duration_ms: Some(100_000),
                    ..Default::default()
                }),
                anchor: Some(PositionAnchor {
                    position_ms: 20_000,
                    timestamp_ms: 1_000,
                    speed: 1.0,
                }),
                volume: Some(95),
                options: PlaybackOptions {
                    shuffle: true,
                    repeat: RepeatMode::Context,
                    playback_speed: 1.0,
                },
                ..Default::default()
            };
            self.events
                .send(PlayerEvent::PlaybackSnapshot(Box::new(snapshot)))
                .await
                .unwrap();
            self.wait_for(|s| s.playback.status == PlaybackStatus::Playing)
                .await;
        }
    }

    #[tokio::test]
    async fn resolves_toggles_from_state() {
        let mut h = spawn();
        // Nothing playing yet: toggle resumes.
        assert!(h.handle.send(AppCommand::TogglePlayPause).await);
        assert_eq!(h.next_player_command().await, PlayerCommand::Resume);

        h.seed_playing().await;
        h.handle.send(AppCommand::TogglePlayPause).await;
        assert_eq!(h.next_player_command().await, PlayerCommand::Pause);
        h.handle.send(AppCommand::ToggleShuffle).await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::SetShuffle { enabled: false }
        );
        h.handle.send(AppCommand::CycleRepeat).await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::SetRepeat {
                mode: RepeatMode::Track
            }
        );
        h.handle.send(AppCommand::AdjustVolume { delta: 20 }).await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::SetVolume { volume: 100 }
        );
        h.handle
            .send(AppCommand::AdjustVolume { delta: -200 })
            .await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::SetVolume { volume: 0 }
        );
        h.handle.send(AppCommand::SetVolume { volume: 250 }).await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::SetVolume { volume: 100 }
        );
    }

    #[tokio::test]
    async fn seek_is_optimistic_until_position_sync() {
        let mut h = spawn();
        h.seed_playing().await;

        // Clock is pinned at 5_000 => interpolated position is 24_000.
        h.handle
            .send(AppCommand::SeekRelative { delta_ms: 10_000 })
            .await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::Seek {
                position_ms: 34_000
            }
        );
        let state = h.wait_for(|s| s.pending_seek_ms.is_some()).await;
        assert_eq!(state.progress_ms(5_000), 34_000);

        h.events
            .send(PlayerEvent::PositionSync(PositionAnchor {
                position_ms: 34_050,
                timestamp_ms: 5_000,
                speed: 1.0,
            }))
            .await
            .unwrap();
        let state = h.wait_for(|s| s.pending_seek_ms.is_none()).await;
        assert_eq!(state.progress_ms(5_000), 34_050);

        // Relative seeks clamp at both ends; absolute seeks clamp to duration.
        h.handle
            .send(AppCommand::SeekRelative { delta_ms: -999_999 })
            .await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::Seek { position_ms: 0 }
        );
        h.handle
            .send(AppCommand::Seek {
                position_ms: 999_999,
            })
            .await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::Seek {
                position_ms: 100_000
            }
        );
    }

    #[tokio::test]
    async fn validates_uris_before_dispatch() {
        let mut h = spawn();
        h.handle
            .send(AppCommand::Play {
                uri: "https://open.spotify.com/album/abc123?si=x".into(),
            })
            .await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::Play {
                uri: "spotify:album:abc123".into()
            }
        );

        h.handle
            .send(AppCommand::Play {
                uri: "not a uri".into(),
            })
            .await;
        let state = h.wait_for(|s| s.last_error.is_some()).await;
        assert!(
            state
                .last_error
                .as_deref()
                .unwrap()
                .contains("invalid Spotify URI")
        );

        h.handle.send(AppCommand::ClearError).await;
        h.wait_for(|s| s.last_error.is_none()).await;

        h.handle
            .send(AppCommand::AddToQueue {
                uri: "spotify:album:abc123".into(),
            })
            .await;
        let state = h.wait_for(|s| s.last_error.is_some()).await;
        assert!(
            state
                .last_error
                .as_deref()
                .unwrap()
                .contains("only tracks can be queued")
        );

        h.handle
            .send(AppCommand::AddToQueue {
                uri: "spotify:track:abc123".into(),
            })
            .await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::AddToQueue {
                uri: "spotify:track:abc123".into()
            }
        );
        assert!(
            h.player.try_recv().is_err(),
            "rejected commands must not reach the backend"
        );
    }

    #[tokio::test]
    async fn events_trigger_follow_up_requests() {
        let mut h = spawn();
        h.events
            .send(PlayerEvent::TrackChanged(Box::new(Track {
                uri: "spotify:track:b".into(),
                ..Default::default()
            })))
            .await
            .unwrap();
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::GetQueue { limit: 0 }
        );
        h.events.send(PlayerEvent::StateInvalidated).await.unwrap();
        assert_eq!(h.next_player_command().await, PlayerCommand::GetState);
    }

    #[tokio::test]
    async fn backend_loss_keeps_terminal_status_and_core_alive() {
        let Harness {
            handle,
            events,
            player,
            mut state,
            task,
        } = spawn();
        events
            .send(PlayerEvent::Status(SoloistStatus::BinaryExpired))
            .await
            .unwrap();
        wait_state(&mut state, |s| s.soloist == SoloistStatus::BinaryExpired).await;
        drop(events);
        drop(player);

        handle.send(AppCommand::Pause).await;
        let snapshot = wait_state(&mut state, |s| s.last_error.is_some()).await;
        assert_eq!(snapshot.soloist, SoloistStatus::BinaryExpired);
        assert_eq!(
            snapshot.last_error.as_deref(),
            Some("playback backend is not running")
        );

        assert!(handle.send(AppCommand::Shutdown).await);
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn non_terminal_backend_loss_becomes_disconnected() {
        let Harness {
            handle: _handle,
            events,
            player: _player,
            mut state,
            task: _task,
        } = spawn();
        events
            .send(PlayerEvent::Status(SoloistStatus::Connected))
            .await
            .unwrap();
        wait_state(&mut state, |s| s.soloist == SoloistStatus::Connected).await;
        drop(events);
        wait_state(&mut state, |s| s.soloist == SoloistStatus::Disconnected).await;
    }

    #[tokio::test]
    async fn stops_when_all_handles_drop() {
        let h = spawn();
        let Harness {
            handle,
            task,
            events: _events,
            player: _player,
            state: _state,
        } = h;
        drop(handle);
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
    }
}
