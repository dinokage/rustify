//! Plain-text rendering of core state. Presentation only — no domain logic.

use sp_core::{AppState, AuthState, PlaybackStatus, QueueItem, SoloistStatus, Track};

/// `m:ss` (or `h:mm:ss`) from milliseconds.
pub fn clock(ms: u64) -> String {
    let total = ms / 1000;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn soloist_status(status: &SoloistStatus) -> String {
    match status {
        SoloistStatus::Disconnected => "disconnected".into(),
        SoloistStatus::Connecting => "connecting".into(),
        SoloistStatus::Connected => "connected".into(),
        SoloistStatus::Reconnecting { attempt } => format!("reconnecting (attempt {attempt})"),
        SoloistStatus::BinaryNotFound => {
            "soloist binary not found (set SOLOIST_BIN or install it to ~/.local/bin/soloist)"
                .into()
        }
        SoloistStatus::BinaryExpired => {
            "soloist build expired (exit code 10) — install a newer soloist binary".into()
        }
        SoloistStatus::Failed { reason } => format!("failed: {reason}"),
    }
}

pub fn auth_state(state: &AuthState) -> String {
    match state {
        AuthState::Unknown => "unknown".into(),
        AuthState::LoggedOut => "logged out (run `sp-cli login`)".into(),
        AuthState::LoggedIn {
            refresh_expires_in_days: None,
        } => "logged in".into(),
        AuthState::LoggedIn {
            refresh_expires_in_days: Some(days),
        } => {
            format!(
                "logged in — refresh token expires in {days} day(s); run `sp-cli login` to renew"
            )
        }
        AuthState::NeedsReauth => "session expired — run `sp-cli login`".into(),
    }
}

pub fn track_line(track: &Track) -> String {
    let artists = track.artist_line();
    if artists.is_empty() {
        track.display_name().to_string()
    } else {
        format!("{artists} — {}", track.display_name())
    }
}

fn status_glyph(status: PlaybackStatus) -> &'static str {
    match status {
        PlaybackStatus::Playing => "▶",
        PlaybackStatus::Paused => "⏸",
        PlaybackStatus::Buffering => "…",
        PlaybackStatus::Stopped => "■",
        PlaybackStatus::Unknown => "?",
    }
}

/// One-line "now playing" summary at `now_ms`.
pub fn now_playing(state: &AppState, now_ms: u64) -> String {
    let playback = &state.playback;
    let Some(track) = &playback.track else {
        return format!("{} nothing playing", status_glyph(playback.status));
    };
    let mut line = format!("{} {}", status_glyph(playback.status), track_line(track));
    let position = clock(state.progress_ms(now_ms));
    match track.duration_ms {
        Some(duration) => line.push_str(&format!("  [{position} / {}]", clock(duration))),
        None => line.push_str(&format!("  [{position}]")),
    }
    if let Some(quality) = &playback.audio_quality {
        line.push_str(&format!("  {}", quality.badge()));
    }
    if let Some(volume) = playback.volume {
        line.push_str(&format!("  vol {volume}"));
    }
    if playback.options.shuffle {
        line.push_str("  shuffle");
    }
    if playback.options.repeat != sp_core::RepeatMode::Off {
        line.push_str(&format!("  repeat:{}", playback.options.repeat));
    }
    line
}

/// Multi-line detail view used by `status` and one-shot commands.
pub fn details(state: &AppState, now_ms: u64) -> String {
    let mut out = vec![now_playing(state, now_ms)];
    if let Some(track) = &state.playback.track {
        if let Some(album) = track.album.as_ref().and_then(|a| a.name.as_deref()) {
            out.push(format!("  album:   {album}"));
        }
        out.push(format!("  uri:     {}", track.uri));
    }
    if let Some(context) = &state.playback.context_uri {
        out.push(format!("  context: {context}"));
    }
    if let Some(device) = &state.device {
        out.push(format!(
            "  device:  {} ({}{})",
            device.device_name,
            if device.logged_in {
                "logged in"
            } else {
                "not logged in"
            },
            if device.is_active { ", active" } else { "" },
        ));
    }
    if let Some(warning) = expiry_warning(state, now_ms) {
        out.push(format!("  warning: {warning}"));
    }
    out.join("\n")
}

/// Days left at which the Soloist build expiry becomes a warning.
pub const EXPIRY_WARNING_DAYS: u32 = 14;

/// "N days left" for the Soloist build, once known.
pub fn soloist_expiry(state: &AppState, now_ms: u64) -> Option<String> {
    Some(match state.soloist_expires_in_days(now_ms)? {
        0 => "expired or expires today — download a new soloist build".to_string(),
        1 => "expires in 1 day".to_string(),
        days => format!("expires in {days} days"),
    })
}

/// The expiry line, only when it is close enough to act on.
pub fn expiry_warning(state: &AppState, now_ms: u64) -> Option<String> {
    let days = state.soloist_expires_in_days(now_ms)?;
    (days <= EXPIRY_WARNING_DAYS)
        .then(|| soloist_expiry(state, now_ms))
        .flatten()
        .map(|text| format!("soloist build {text}"))
}

fn queue_entry(index: usize, item: &QueueItem) -> String {
    let duration = item
        .track
        .duration_ms
        .map(clock)
        .unwrap_or_else(|| "-:--".into());
    format!(
        "  {index:>3}. {}  [{duration}]  ({})",
        track_line(&item.track),
        item.source
    )
}

pub fn queue(state: &AppState, limit: usize) -> String {
    let mut out = Vec::new();
    let previous = &state.queue.previous;
    if !previous.is_empty() {
        out.push(format!("Previous ({}):", previous.len()));
        // Soloist orders `previous` from most recently played to oldest.
        out.extend(
            previous
                .iter()
                .take(limit)
                .enumerate()
                .map(|(i, item)| queue_entry(i + 1, item)),
        );
    }
    let upcoming = &state.queue.upcoming;
    out.push(format!("Upcoming ({}):", upcoming.len()));
    if upcoming.is_empty() {
        out.push("  (queue is empty)".into());
    }
    out.extend(
        upcoming
            .iter()
            .take(limit)
            .enumerate()
            .map(|(i, item)| queue_entry(i + 1, item)),
    );
    if upcoming.len() > limit {
        out.push(format!("  … {} more", upcoming.len() - limit));
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use sp_core::{
        AudioQuality, AudioQualityTier, EntityRef, Playback, PlaybackOptions, PositionAnchor,
        Queue, RepeatMode,
    };

    fn track(name: &str) -> Track {
        Track {
            uri: format!("spotify:track:{name}"),
            name: Some(name.to_string()),
            artists: vec![EntityRef {
                uri: "spotify:artist:x".into(),
                name: Some("Artist".into()),
            }],
            duration_ms: Some(185_000),
            ..Default::default()
        }
    }

    #[test]
    fn clock_formats() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(65_999), "1:05");
        assert_eq!(clock(3_723_000), "1:02:03");
    }

    #[test]
    fn now_playing_line() {
        let state = AppState {
            playback: Playback {
                status: PlaybackStatus::Playing,
                track: Some(track("Song")),
                audio_quality: Some(AudioQuality {
                    tier: AudioQualityTier::Lossless,
                    source_bit_depth: Some(24),
                }),
                anchor: Some(PositionAnchor {
                    position_ms: 60_000,
                    timestamp_ms: 1_000,
                    speed: 1.0,
                }),
                volume: Some(40),
                options: PlaybackOptions {
                    shuffle: true,
                    repeat: RepeatMode::Track,
                    playback_speed: 1.0,
                },
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            now_playing(&state, 6_000),
            "▶ Artist — Song  [1:05 / 3:05]  Lossless 24-bit  vol 40  shuffle  repeat:track"
        );
        assert_eq!(now_playing(&AppState::default(), 0), "■ nothing playing");
    }

    #[test]
    fn queue_listing_truncates() {
        let item = |n: &str| QueueItem {
            uid: n.into(),
            source: "context".into(),
            track: track(n),
        };
        let state = AppState {
            queue: Queue {
                previous: vec![item("p1"), item("p2")],
                upcoming: vec![item("a"), item("b"), item("c")],
            },
            ..Default::default()
        };
        let text = queue(&state, 2);
        assert!(text.contains("Previous (2):"));
        assert!(text.contains("Upcoming (3):"));
        assert!(text.contains("  1. Artist — a  [3:05]  (context)"));
        assert!(!text.contains("— c"));
        assert!(text.ends_with("… 1 more"));
        assert!(queue(&AppState::default(), 5).contains("(queue is empty)"));
    }

    #[test]
    fn expiry_is_shown_always_but_warned_about_only_when_close() {
        const DAY: u64 = 86_400_000;
        let now = 1_800_000_000_000;
        let mut state = AppState::default();
        assert_eq!(soloist_expiry(&state, now), None);
        assert_eq!(expiry_warning(&state, now), None);

        state.soloist_expires_at_ms = Some(now + 89 * DAY + 5);
        assert_eq!(
            soloist_expiry(&state, now).as_deref(),
            Some("expires in 89 days")
        );
        assert_eq!(expiry_warning(&state, now), None);

        state.soloist_expires_at_ms = Some(now + 14 * DAY);
        assert_eq!(
            expiry_warning(&state, now).as_deref(),
            Some("soloist build expires in 14 days")
        );
        assert!(details(&state, now).contains("warning: soloist build expires in 14 days"));

        state.soloist_expires_at_ms = Some(now + DAY + 1);
        assert_eq!(
            soloist_expiry(&state, now).as_deref(),
            Some("expires in 1 day")
        );

        state.soloist_expires_at_ms = Some(now - DAY);
        assert!(expiry_warning(&state, now).unwrap().contains("expired"));
    }
}
