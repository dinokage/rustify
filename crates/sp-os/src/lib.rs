//! Operating-system media controls: the keyboard's media keys, headphone
//! buttons, and the system's Now Playing display.
//!
//! macOS only for now. There the commands are delivered on the main dispatch
//! queue, so the process's main thread has to run its run loop: a frontend
//! keeps that thread for [`pump`] and does its own work elsewhere. (Verified
//! 2026-12-23 with a throwaway program: a process with no window and no
//! `NSApplication` receives the keys this way.)

use std::time::Duration;

use sp_core::{AppCommand, AppState};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum OsError {
    #[error("media controls are not supported on this platform yet")]
    Unsupported,
    #[error("the system refused the media controls: {0}")]
    Platform(String),
}

/// Playback status, a pending seek target, and the position anchor as
/// `(position_ms, timestamp_ms)`: everything the shown position derives from.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
type PlaybackKey = (sp_core::PlaybackStatus, Option<u64>, Option<(u64, u64)>);

/// What the system was last told, so that it is told again only on change.
// Used by the macOS implementation and by the tests on every platform.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Default)]
struct Shown {
    track_uri: Option<String>,
    playback: Option<PlaybackKey>,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl Shown {
    fn of(state: &AppState) -> Self {
        let playback = &state.playback;
        Self {
            track_uri: playback.track.as_ref().map(|t| t.uri.clone()),
            playback: Some((
                playback.status,
                state.pending_seek_ms,
                playback.anchor.map(|a| (a.position_ms, a.timestamp_ms)),
            )),
        }
    }
}

/// Lets the main thread's run loop work for `duration` (elsewhere: sleeps).
/// Call it in a loop from the main thread for as long as media keys should
/// arrive.
pub fn pump(duration: Duration) {
    #[cfg(target_os = "macos")]
    {
        use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
        // SAFETY: reading an immutable constant exported by CoreFoundation.
        let mode = unsafe { kCFRunLoopDefaultMode };
        CFRunLoop::run_in_mode(mode, duration, false);
    }
    #[cfg(not(target_os = "macos"))]
    std::thread::sleep(duration);
}

#[cfg(target_os = "macos")]
mod platform {
    use std::time::Duration;

    use souvlaki::{
        MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition,
        PlatformConfig, SeekDirection,
    };
    use sp_core::{AppCommand, AppState, CoverSize, PlaybackStatus};

    use super::{OsError, Shown};

    /// Step of the "seek forward / backward" keys, which carry no amount.
    const SEEK_STEP_MS: i64 = 10_000;

    fn signed(direction: SeekDirection, ms: i64) -> i64 {
        match direction {
            SeekDirection::Forward => ms,
            SeekDirection::Backward => -ms,
        }
    }

    /// The intent a system command stands for; `None` for those we ignore.
    pub(crate) fn command(event: MediaControlEvent) -> Option<AppCommand> {
        Some(match event {
            MediaControlEvent::Play => AppCommand::Resume,
            MediaControlEvent::Pause | MediaControlEvent::Stop => AppCommand::Pause,
            MediaControlEvent::Toggle => AppCommand::TogglePlayPause,
            MediaControlEvent::Next => AppCommand::Next,
            MediaControlEvent::Previous => AppCommand::Previous,
            MediaControlEvent::Seek(direction) => AppCommand::SeekRelative {
                delta_ms: signed(direction, SEEK_STEP_MS),
            },
            MediaControlEvent::SeekBy(direction, amount) => AppCommand::SeekRelative {
                delta_ms: signed(
                    direction,
                    i64::try_from(amount.as_millis()).unwrap_or(i64::MAX),
                ),
            },
            MediaControlEvent::SetPosition(MediaPosition(position)) => AppCommand::Seek {
                position_ms: u64::try_from(position.as_millis()).unwrap_or(u64::MAX),
            },
            MediaControlEvent::SetShuffle(enabled) => AppCommand::SetShuffle { enabled },
            // Volume is the system's own on macOS; the rest has no meaning
            // for a terminal program.
            _ => return None,
        })
    }

    pub struct MediaKeys {
        controls: MediaControls,
        shown: Shown,
    }

    impl MediaKeys {
        pub fn start(send: impl Fn(AppCommand) + Send + 'static) -> Result<Self, OsError> {
            let mut controls = MediaControls::new(PlatformConfig {
                display_name: sp_core::APP_NAME,
                dbus_name: "spotify_rust",
                hwnd: None,
            })
            .map_err(|e| OsError::Platform(e.to_string()))?;
            controls
                .attach(move |event| {
                    if let Some(command) = command(event) {
                        send(command);
                    }
                })
                .map_err(|e| OsError::Platform(e.to_string()))?;
            Ok(Self {
                controls,
                shown: Shown::default(),
            })
        }

        pub fn update(&mut self, state: &AppState, now_ms: u64) {
            let next = Shown::of(state);
            if next.track_uri != self.shown.track_uri {
                let track = state.playback.track.as_ref();
                let artists = track.map(|t| t.artist_line()).unwrap_or_default();
                let metadata = MediaMetadata {
                    title: track.map(|t| t.display_name()),
                    artist: (!artists.is_empty()).then_some(artists.as_str()),
                    album: track.and_then(|t| t.album.as_ref()?.name.as_deref()),
                    cover_url: track
                        .and_then(|t| t.cover(CoverSize::Default))
                        .map(|c| c.url.as_str()),
                    duration: track.and_then(|t| t.duration_ms).map(Duration::from_millis),
                };
                if let Err(error) = self.controls.set_metadata(metadata) {
                    tracing::warn!(%error, "could not publish the playing track");
                }
            }
            if next.playback != self.shown.playback {
                let progress = Some(MediaPosition(Duration::from_millis(
                    state.progress_ms(now_ms),
                )));
                let playback = match state.playback.status {
                    PlaybackStatus::Playing | PlaybackStatus::Buffering => {
                        MediaPlayback::Playing { progress }
                    }
                    PlaybackStatus::Paused => MediaPlayback::Paused { progress },
                    PlaybackStatus::Stopped | PlaybackStatus::Unknown => MediaPlayback::Stopped,
                };
                if let Err(error) = self.controls.set_playback(playback) {
                    tracing::warn!(%error, "could not publish the playback state");
                }
            }
            self.shown = next;
        }
    }

    impl Drop for MediaKeys {
        fn drop(&mut self) {
            // Leave the system's Now Playing display empty behind us.
            let _ = self.controls.set_playback(MediaPlayback::Stopped);
            let _ = self.controls.detach();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn system_commands_map_to_intents() {
            let ms = Duration::from_millis;
            for (event, expected) in [
                (MediaControlEvent::Toggle, Some(AppCommand::TogglePlayPause)),
                (MediaControlEvent::Play, Some(AppCommand::Resume)),
                (MediaControlEvent::Stop, Some(AppCommand::Pause)),
                (MediaControlEvent::Next, Some(AppCommand::Next)),
                (MediaControlEvent::Previous, Some(AppCommand::Previous)),
                (
                    MediaControlEvent::Seek(SeekDirection::Backward),
                    Some(AppCommand::SeekRelative { delta_ms: -10_000 }),
                ),
                (
                    MediaControlEvent::SeekBy(SeekDirection::Forward, ms(2_500)),
                    Some(AppCommand::SeekRelative { delta_ms: 2_500 }),
                ),
                (
                    MediaControlEvent::SetPosition(MediaPosition(ms(61_000))),
                    Some(AppCommand::Seek {
                        position_ms: 61_000,
                    }),
                ),
                (
                    MediaControlEvent::SetShuffle(true),
                    Some(AppCommand::SetShuffle { enabled: true }),
                ),
                (MediaControlEvent::SetVolume(0.5), None),
                (MediaControlEvent::Quit, None),
            ] {
                assert_eq!(command(event), expected);
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use sp_core::{AppCommand, AppState};

    use super::OsError;

    pub struct MediaKeys;

    impl MediaKeys {
        pub fn start(_send: impl Fn(AppCommand) + Send + 'static) -> Result<Self, OsError> {
            Err(OsError::Unsupported)
        }

        pub fn update(&mut self, _state: &AppState, _now_ms: u64) {}
    }
}

/// The process's registration as the system's media player.
///
/// Create it and call [`MediaKeys::update`] from the main thread, with
/// [`pump`] running there in between. Dropping it withdraws the registration.
pub struct MediaKeys(platform::MediaKeys);

impl MediaKeys {
    /// Registers with the system. `send` is called, on the main thread, with
    /// the intent for each key press; it must not block.
    pub fn start(send: impl Fn(AppCommand) + Send + 'static) -> Result<Self, OsError> {
        platform::MediaKeys::start(send).map(Self)
    }

    /// Tells the system what is playing, if that changed since the last call.
    pub fn update(&mut self, state: &AppState, now_ms: u64) {
        self.0.update(state, now_ms);
    }
}

#[cfg(test)]
mod tests {
    use sp_core::{PlaybackStatus, PlayerEvent, PositionAnchor, Track};

    use super::*;

    #[test]
    fn what_is_shown_changes_with_the_track_the_status_and_a_seek() {
        let mut state = AppState::default();
        let idle = Shown::of(&state);
        state.apply(PlayerEvent::TrackChanged(Box::new(Track {
            uri: "spotify:track:a".into(),
            ..Default::default()
        })));
        let with_track = Shown::of(&state);
        assert_ne!(idle.track_uri, with_track.track_uri);
        assert_eq!(idle.playback, with_track.playback);

        state.apply(PlayerEvent::PlaybackChanged {
            status: PlaybackStatus::Playing,
        });
        let playing = Shown::of(&state);
        assert_ne!(with_track.playback, playing.playback);
        // Time passing alone changes nothing: the system extrapolates.
        assert_eq!(playing, Shown::of(&state));
        state.apply(PlayerEvent::PositionSync(PositionAnchor {
            position_ms: 30_000,
            timestamp_ms: 1,
            speed: 1.0,
        }));
        assert_ne!(playing.playback, Shown::of(&state).playback);
    }
}
