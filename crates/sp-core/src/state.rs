use serde::{Deserialize, Serialize};

use crate::event::PlayerEvent;
use crate::library::Library;
use crate::model::{Playback, Queue};

/// Lifecycle of the Soloist playback daemon as seen by the supervisor.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SoloistStatus {
    #[default]
    Disconnected,
    /// Discovering / spawning / dialing.
    Connecting,
    Connected,
    /// Lost the daemon; retrying with backoff.
    Reconnecting {
        attempt: u32,
    },
    /// The `soloist` executable could not be found.
    BinaryNotFound,
    /// Soloist exited with code 10: the 90-day build expired. Terminal — the
    /// user must install a newer binary.
    BinaryExpired,
    /// Terminal failure with a human-readable reason.
    Failed {
        reason: String,
    },
}

impl SoloistStatus {
    /// True when the supervisor has given up and will not retry.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::BinaryNotFound | Self::BinaryExpired | Self::Failed { .. }
        )
    }
}

/// Soloist's login / Spotify Connect presence (`auth_state`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub logged_in: bool,
    pub is_active: bool,
    pub device_name: String,
}

/// Web API (OAuth) session status.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AuthState {
    #[default]
    Unknown,
    LoggedOut,
    LoggedIn {
        /// Days left before the 180-day refresh token expires, once inside the
        /// warning window.
        refresh_expires_in_days: Option<u32>,
    },
    /// The refresh token was rejected (`invalid_grant`) or expired.
    NeedsReauth,
}

/// Immutable snapshot rendered by frontends (shared as `Arc<AppState>`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AppState {
    pub soloist: SoloistStatus,
    pub device: Option<DeviceInfo>,
    pub playback: Playback,
    pub queue: Queue,
    /// Optimistic seek target shown until the engine confirms with a
    /// `position_sync`.
    pub pending_seek_ms: Option<u64>,
    pub auth: AuthState,
    /// Search results, playlists and the open collection (Web API).
    pub library: Library,
    /// Most recent backend / validation error, until cleared.
    pub last_error: Option<String>,
    /// Number of commands the backend has acknowledged (`command_result`).
    /// Lets one-shot frontends wait for a command to land.
    pub command_acks: u64,
    /// When the installed Soloist build expires (Unix ms), once known.
    pub soloist_expires_at_ms: Option<u64>,
}

impl AppState {
    /// Whole days until the Soloist build expires (`0` once it has), if known.
    pub fn soloist_expires_in_days(&self, now_ms: u64) -> Option<u32> {
        const DAY_MS: u64 = 86_400_000;
        self.soloist_expires_at_ms
            .map(|at| u32::try_from(at.saturating_sub(now_ms) / DAY_MS).unwrap_or(u32::MAX))
    }

    /// Position to render at `now_ms` (Unix epoch ms): the pending seek target
    /// if one is outstanding, else the locally interpolated position.
    pub fn progress_ms(&self, now_ms: u64) -> u64 {
        match self.pending_seek_ms {
            Some(target) => match self.playback.duration_ms() {
                Some(duration) => target.min(duration),
                None => target,
            },
            None => self.playback.position_ms(now_ms),
        }
    }

    /// Pure reducer: fold one backend event into the state.
    pub fn apply(&mut self, event: PlayerEvent) {
        match event {
            PlayerEvent::Status(status) => {
                if status != SoloistStatus::Connected {
                    // An in-flight seek can no longer be confirmed.
                    self.pending_seek_ms = None;
                }
                self.soloist = status;
            }
            PlayerEvent::Device(device) => self.device = Some(device),
            PlayerEvent::DeviceChanged {
                is_active,
                device_name,
            } => {
                // Soloist only reports device changes for a logged-in session.
                let device = self.device.get_or_insert_with(|| DeviceInfo {
                    logged_in: true,
                    ..DeviceInfo::default()
                });
                device.is_active = is_active;
                if let Some(name) = device_name {
                    device.device_name = name;
                }
            }
            PlayerEvent::PlaybackSnapshot(playback) => {
                self.playback = *playback;
                self.pending_seek_ms = None;
            }
            PlayerEvent::PlaybackChanged { status } => self.playback.status = status,
            PlayerEvent::TrackChanged(track) => {
                self.playback.track = Some(*track);
                // The old anchor belongs to the previous item; wait for the
                // engine's next position_sync instead of guessing.
                self.playback.anchor = None;
                self.pending_seek_ms = None;
            }
            PlayerEvent::QueueChanged(queue) => self.queue = queue,
            PlayerEvent::VolumeChanged { volume } => self.playback.volume = Some(volume.min(100)),
            PlayerEvent::PositionSync(anchor) => {
                self.playback.anchor = Some(anchor);
                self.pending_seek_ms = None;
            }
            PlayerEvent::OptionsChanged(options) => self.playback.options = options,
            PlayerEvent::ContextChanged { uri } => self.playback.context_uri = uri,
            PlayerEvent::StateInvalidated => {}
            PlayerEvent::BuildExpiry { expires_at_ms } => {
                self.soloist_expires_at_ms = Some(expires_at_ms);
            }
            PlayerEvent::CommandResult { .. } => {
                self.command_acks = self.command_acks.wrapping_add(1)
            }
            PlayerEvent::Error { message } => {
                self.pending_seek_ms = None;
                self.last_error = Some(message);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{PlaybackStatus, PositionAnchor, Track};

    fn playing_state() -> AppState {
        let mut state = AppState::default();
        state.apply(PlayerEvent::PlaybackSnapshot(Box::new(Playback {
            status: PlaybackStatus::Playing,
            track: Some(Track {
                uri: "spotify:track:a".into(),
                duration_ms: Some(200_000),
                ..Default::default()
            }),
            anchor: Some(PositionAnchor {
                position_ms: 10_000,
                timestamp_ms: 1_000,
                speed: 1.0,
            }),
            volume: Some(40),
            ..Default::default()
        })));
        state
    }

    #[test]
    fn snapshot_then_interpolate() {
        let state = playing_state();
        assert_eq!(state.progress_ms(3_000), 12_000);
    }

    #[test]
    fn pending_seek_wins_until_position_sync() {
        let mut state = playing_state();
        state.pending_seek_ms = Some(90_000);
        assert_eq!(state.progress_ms(3_000), 90_000);
        state.pending_seek_ms = Some(900_000);
        assert_eq!(state.progress_ms(3_000), 200_000, "clamped to duration");

        state.apply(PlayerEvent::PositionSync(PositionAnchor {
            position_ms: 90_100,
            timestamp_ms: 3_000,
            speed: 1.0,
        }));
        assert_eq!(state.pending_seek_ms, None);
        assert_eq!(state.progress_ms(3_400), 90_500);
    }

    #[test]
    fn track_change_resets_position() {
        let mut state = playing_state();
        state.pending_seek_ms = Some(5);
        state.apply(PlayerEvent::TrackChanged(Box::new(Track {
            uri: "spotify:track:b".into(),
            ..Default::default()
        })));
        assert_eq!(
            state.playback.track.as_ref().map(|t| t.uri.as_str()),
            Some("spotify:track:b")
        );
        assert_eq!(state.progress_ms(999_999), 0);
        assert_eq!(state.pending_seek_ms, None);
    }

    #[test]
    fn pause_freezes_progress() {
        let mut state = playing_state();
        state.apply(PlayerEvent::PlaybackChanged {
            status: PlaybackStatus::Paused,
        });
        assert_eq!(state.progress_ms(50_000), 10_000);
    }

    #[test]
    fn errors_and_status_clear_pending_seek() {
        let mut state = playing_state();
        state.pending_seek_ms = Some(1);
        state.apply(PlayerEvent::Error {
            message: "seek requires an explicit non-negative position_ms".into(),
        });
        assert_eq!(state.pending_seek_ms, None);
        assert!(
            state
                .last_error
                .as_deref()
                .unwrap()
                .starts_with("seek requires")
        );

        state.pending_seek_ms = Some(1);
        state.apply(PlayerEvent::Status(SoloistStatus::Reconnecting {
            attempt: 1,
        }));
        assert_eq!(state.pending_seek_ms, None);
        assert!(!state.soloist.is_terminal());
        state.apply(PlayerEvent::Status(SoloistStatus::BinaryExpired));
        assert!(state.soloist.is_terminal());
    }

    #[test]
    fn device_changed_updates_presence() {
        let mut state = AppState::default();
        state.apply(PlayerEvent::DeviceChanged {
            is_active: true,
            device_name: Some("spotify-rust".into()),
        });
        let device = state.device.clone().unwrap();
        assert!(device.logged_in && device.is_active);
        state.apply(PlayerEvent::DeviceChanged {
            is_active: false,
            device_name: None,
        });
        let device = state.device.unwrap();
        assert!(!device.is_active);
        assert_eq!(device.device_name, "spotify-rust");
    }

    #[test]
    fn command_results_are_counted() {
        let mut state = AppState::default();
        state.apply(PlayerEvent::CommandResult {
            command: "set_volume".into(),
        });
        state.apply(PlayerEvent::CommandResult {
            command: "set_volume".into(),
        });
        assert_eq!(state.command_acks, 2);
    }

    #[test]
    fn volume_is_clamped() {
        let mut state = AppState::default();
        state.apply(PlayerEvent::VolumeChanged { volume: 250 });
        assert_eq!(state.playback.volume, Some(100));
    }

    #[test]
    fn state_serializes() {
        let json = serde_json::to_value(playing_state()).unwrap();
        assert_eq!(json["soloist"]["status"], "disconnected");
        assert_eq!(json["playback"]["status"], "playing");
        let back: AppState = serde_json::from_value(json).unwrap();
        assert_eq!(back, playing_state());
    }

    #[test]
    fn build_expiry_is_recorded_and_counted_in_whole_days() {
        const DAY: u64 = 86_400_000;
        let mut state = AppState::default();
        assert_eq!(state.soloist_expires_in_days(0), None);
        state.apply(PlayerEvent::BuildExpiry {
            expires_at_ms: 10 * DAY,
        });
        assert_eq!(state.soloist_expires_in_days(0), Some(10));
        assert_eq!(state.soloist_expires_in_days(DAY / 2), Some(9));
        assert_eq!(state.soloist_expires_in_days(11 * DAY), Some(0));
    }
}
