//! Backend-agnostic playback domain models.
//!
//! These are *not* wire DTOs: `sp-soloist` owns the Soloist JSON shapes and
//! converts them into these flattened types.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Kind of Spotify entity a URI refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Track,
    Album,
    Artist,
    Show,
    Episode,
    Audiobook,
    Playlist,
    User,
    #[default]
    #[serde(other)]
    Unknown,
}

impl EntityKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Track => "track",
            Self::Album => "album",
            Self::Artist => "artist",
            Self::Show => "show",
            Self::Episode => "episode",
            Self::Audiobook => "audiobook",
            Self::Playlist => "playlist",
            Self::User => "user",
            Self::Unknown => "unknown",
        }
    }

    /// Parses the `<kind>` segment of a Spotify URI / share link.
    pub fn from_segment(segment: &str) -> Option<Self> {
        Some(match segment {
            "track" => Self::Track,
            "album" => Self::Album,
            "artist" => Self::Artist,
            "show" => Self::Show,
            "episode" => Self::Episode,
            "audiobook" => Self::Audiobook,
            "playlist" => Self::Playlist,
            "user" => Self::User,
            _ => return None,
        })
    }
}

impl fmt::Display for EntityKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Streaming quality tier reported by the playback engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioQualityTier {
    Low,
    Normal,
    High,
    VeryHigh,
    Lossless,
    #[default]
    #[serde(other)]
    Unknown,
}

impl AudioQualityTier {
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Normal => "Normal",
            Self::High => "High",
            Self::VeryHigh => "Very High",
            Self::Lossless => "Lossless",
            Self::Unknown => "Unknown",
        }
    }
}

/// Live audio quality of the current stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AudioQuality {
    pub tier: AudioQualityTier,
    /// Source bit depth (`16` / `24`); only reported for lossless streams.
    pub source_bit_depth: Option<u8>,
}

impl AudioQuality {
    /// Human-readable badge, e.g. `Lossless 24-bit` or `Very High`.
    pub fn badge(&self) -> String {
        match self.source_bit_depth {
            Some(bits) => format!("{} {bits}-bit", self.tier.label()),
            None => self.tier.label().to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackStatus {
    Playing,
    Paused,
    Buffering,
    /// Nothing loaded: Soloist's `idle`, and our default before the first
    /// snapshot arrives.
    #[default]
    #[serde(alias = "idle")]
    Stopped,
    #[serde(other)]
    Unknown,
}

impl PlaybackStatus {
    /// True while the user perceives playback as "on" (playing or buffering).
    pub fn is_active(self) -> bool {
        matches!(self, Self::Playing | Self::Buffering)
    }
}

impl fmt::Display for PlaybackStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Playing => "playing",
            Self::Paused => "paused",
            Self::Buffering => "buffering",
            Self::Stopped => "stopped",
            Self::Unknown => "unknown",
        })
    }
}

/// Unified repeat mode. `sp-soloist` translates it into the engine's separate
/// `set_repeat_track` / `set_repeat_context` toggles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    #[default]
    Off,
    Context,
    Track,
}

impl RepeatMode {
    /// Next mode in the usual UI cycle: off -> context -> track -> off.
    pub fn cycle(self) -> Self {
        match self {
            Self::Off => Self::Context,
            Self::Context => Self::Track,
            Self::Track => Self::Off,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Context => "context",
            Self::Track => "track",
        }
    }
}

impl fmt::Display for RepeatMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RepeatMode {
    type Err = CoreError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Self::Off),
            "context" | "all" => Ok(Self::Context),
            "track" | "one" => Ok(Self::Track),
            _ => Err(CoreError::InvalidRepeatMode(s.to_string())),
        }
    }
}

/// A playback position sample. UI progress is interpolated locally from the
/// latest anchor; nothing polls the engine for position.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PositionAnchor {
    /// Position at `timestamp_ms`.
    pub position_ms: u64,
    /// Unix epoch milliseconds when the position was sampled.
    pub timestamp_ms: u64,
    /// Playback rate (`0` while paused, `1` at normal speed).
    pub speed: f64,
}

impl PositionAnchor {
    /// `clamp(position_ms + max(0, now_ms - timestamp_ms) * speed, 0, duration_ms)`.
    pub fn estimate_ms(&self, now_ms: u64, duration_ms: Option<u64>) -> u64 {
        let elapsed = now_ms.saturating_sub(self.timestamp_ms) as f64;
        let speed = if self.speed.is_finite() {
            self.speed.max(0.0)
        } else {
            0.0
        };
        let estimate = (self.position_ms as f64 + elapsed * speed).max(0.0);
        // `as` saturates for out-of-range floats.
        let estimate = estimate as u64;
        match duration_ms {
            Some(duration) => estimate.min(duration),
            None => estimate,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverSize {
    Small,
    Default,
    Large,
    #[serde(rename = "xlarge")]
    XLarge,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverImage {
    pub url: String,
    pub size: CoverSize,
}

/// A named reference to another entity (artist, album, show...).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EntityRef {
    pub uri: String,
    pub name: Option<String>,
}

/// A playable item (track or episode) with whatever metadata the engine sent.
///
/// Queue entries beyond the engine's metadata window arrive with only `uri`
/// and `kind`, so every descriptive field is optional.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Track {
    pub uri: String,
    pub kind: EntityKind,
    pub name: Option<String>,
    pub artists: Vec<EntityRef>,
    /// Parent album / show.
    pub album: Option<EntityRef>,
    pub covers: Vec<CoverImage>,
    pub duration_ms: Option<u64>,
}

impl Track {
    /// Track name, falling back to the URI when metadata is missing.
    pub fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.uri)
    }

    /// Comma-separated artist names (empty when unknown).
    pub fn artist_line(&self) -> String {
        self.artists
            .iter()
            .filter_map(|a| a.name.as_deref())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Cover of the requested size, or the closest available one.
    pub fn cover(&self, size: CoverSize) -> Option<&CoverImage> {
        self.covers
            .iter()
            .find(|c| c.size == size)
            .or_else(|| self.covers.last())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct QueueItem {
    pub uid: String,
    /// Where the entry came from, e.g. `context`, `queue`, `autoplay`.
    pub source: String,
    pub track: Track,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Queue {
    pub previous: Vec<QueueItem>,
    pub upcoming: Vec<QueueItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PlaybackOptions {
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub playback_speed: f64,
}

impl Default for PlaybackOptions {
    fn default() -> Self {
        Self {
            shuffle: false,
            repeat: RepeatMode::Off,
            playback_speed: 1.0,
        }
    }
}

/// Which controls the engine currently allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AvailableActions {
    pub pause: bool,
    pub seek: bool,
    pub skip_next: bool,
    pub skip_prev: bool,
    pub add_to_queue: bool,
    pub set_repeat: bool,
    pub shuffle: bool,
    /// Step the engine uses for relative seeks, when offered.
    pub seek_forward_step_ms: Option<u32>,
    pub seek_backward_step_ms: Option<u32>,
}

/// Full playback snapshot.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Playback {
    pub status: PlaybackStatus,
    pub track: Option<Track>,
    /// URI of the playing context (album, playlist, ...), if any.
    pub context_uri: Option<String>,
    pub audio_quality: Option<AudioQuality>,
    pub anchor: Option<PositionAnchor>,
    /// Volume `0..=100`.
    pub volume: Option<u8>,
    pub options: PlaybackOptions,
    pub actions: AvailableActions,
}

impl Playback {
    pub fn duration_ms(&self) -> Option<u64> {
        self.track.as_ref().and_then(|t| t.duration_ms)
    }

    /// Interpolated position at `now_ms` (Unix epoch ms). The position only
    /// advances while the status is `Playing`.
    pub fn position_ms(&self, now_ms: u64) -> u64 {
        let Some(anchor) = self.anchor else { return 0 };
        let duration = self.duration_ms();
        if self.status == PlaybackStatus::Playing {
            anchor.estimate_ms(now_ms, duration)
        } else {
            anchor.estimate_ms(anchor.timestamp_ms, duration)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anchor(position_ms: u64, timestamp_ms: u64, speed: f64) -> PositionAnchor {
        PositionAnchor {
            position_ms,
            timestamp_ms,
            speed,
        }
    }

    #[test]
    fn estimate_advances_with_speed() {
        assert_eq!(anchor(1_000, 10_000, 1.0).estimate_ms(12_500, None), 3_500);
        assert_eq!(anchor(1_000, 10_000, 2.0).estimate_ms(12_500, None), 6_000);
        assert_eq!(anchor(1_000, 10_000, 0.0).estimate_ms(99_000, None), 1_000);
    }

    #[test]
    fn estimate_clamps() {
        // Clock skew: "now" before the anchor never rewinds.
        assert_eq!(
            anchor(5_000, 10_000, 1.0).estimate_ms(9_000, Some(60_000)),
            5_000
        );
        // Never runs past the track end.
        assert_eq!(
            anchor(59_000, 10_000, 1.0).estimate_ms(20_000, Some(60_000)),
            60_000
        );
        // Garbage speeds are neutralised.
        assert_eq!(anchor(5_000, 0, -3.0).estimate_ms(1_000, None), 5_000);
        assert_eq!(anchor(5_000, 0, f64::NAN).estimate_ms(1_000, None), 5_000);
        assert_eq!(
            anchor(5_000, 0, f64::INFINITY).estimate_ms(1_000, None),
            5_000
        );
    }

    #[test]
    fn playback_position_frozen_unless_playing() {
        let mut playback = Playback {
            status: PlaybackStatus::Paused,
            anchor: Some(anchor(4_000, 1_000, 1.0)),
            ..Default::default()
        };
        assert_eq!(playback.position_ms(9_000), 4_000);
        playback.status = PlaybackStatus::Buffering;
        assert_eq!(playback.position_ms(9_000), 4_000);
        playback.status = PlaybackStatus::Playing;
        assert_eq!(playback.position_ms(9_000), 12_000);
        playback.anchor = None;
        assert_eq!(playback.position_ms(9_000), 0);
    }

    #[test]
    fn unknown_enum_values_do_not_fail() {
        assert_eq!(
            serde_json::from_str::<AudioQualityTier>("\"hi_res_9000\"").unwrap(),
            AudioQualityTier::Unknown
        );
        assert_eq!(
            serde_json::from_str::<AudioQualityTier>("\"very_high\"").unwrap(),
            AudioQualityTier::VeryHigh
        );
        assert_eq!(
            serde_json::from_str::<PlaybackStatus>("\"buffering\"").unwrap(),
            PlaybackStatus::Buffering
        );
        assert_eq!(
            serde_json::from_str::<PlaybackStatus>("\"idle\"").unwrap(),
            PlaybackStatus::Stopped
        );
        assert_eq!(
            serde_json::from_str::<PlaybackStatus>("\"rewinding\"").unwrap(),
            PlaybackStatus::Unknown
        );
        assert_eq!(
            serde_json::from_str::<EntityKind>("\"chapter\"").unwrap(),
            EntityKind::Unknown
        );
        assert_eq!(
            serde_json::from_str::<CoverSize>("\"xlarge\"").unwrap(),
            CoverSize::XLarge
        );
        assert_eq!(
            serde_json::from_str::<CoverSize>("\"gigantic\"").unwrap(),
            CoverSize::Unknown
        );
    }

    #[test]
    fn quality_badge() {
        let lossless = AudioQuality {
            tier: AudioQualityTier::Lossless,
            source_bit_depth: Some(24),
        };
        assert_eq!(lossless.badge(), "Lossless 24-bit");
        let high = AudioQuality {
            tier: AudioQualityTier::VeryHigh,
            source_bit_depth: None,
        };
        assert_eq!(high.badge(), "Very High");
    }

    #[test]
    fn repeat_mode_parse_and_cycle() {
        assert_eq!(
            "Context".parse::<RepeatMode>().unwrap(),
            RepeatMode::Context
        );
        assert!("sometimes".parse::<RepeatMode>().is_err());
        assert_eq!(RepeatMode::Off.cycle().cycle().cycle(), RepeatMode::Off);
    }

    #[test]
    fn track_display_helpers() {
        let bare = Track {
            uri: "spotify:track:abc".into(),
            kind: EntityKind::Track,
            ..Default::default()
        };
        assert_eq!(bare.display_name(), "spotify:track:abc");
        assert_eq!(bare.artist_line(), "");
        assert!(bare.cover(CoverSize::Large).is_none());

        let full = Track {
            name: Some("Song".into()),
            artists: vec![
                EntityRef {
                    uri: "spotify:artist:1".into(),
                    name: Some("A".into()),
                },
                EntityRef {
                    uri: "spotify:artist:2".into(),
                    name: None,
                },
                EntityRef {
                    uri: "spotify:artist:3".into(),
                    name: Some("B".into()),
                },
            ],
            covers: vec![CoverImage {
                url: "u".into(),
                size: CoverSize::Small,
            }],
            ..bare
        };
        assert_eq!(full.display_name(), "Song");
        assert_eq!(full.artist_line(), "A, B");
        assert_eq!(
            full.cover(CoverSize::Large).map(|c| c.size),
            Some(CoverSize::Small)
        );
    }
}
