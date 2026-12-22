//! Soloist's loopback WebSocket JSON protocol: inbound DTOs, outbound command
//! encoding and the conversion to `sp-core` domain types.
//!
//! The DTOs are deliberately forgiving: every field is optional and a field of
//! an unexpected type degrades to "absent" instead of failing the whole frame.
//! Only a frame that is not a JSON object with a string `"type"` is an error.

use std::collections::HashMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use sp_core::{
    AudioQuality, AudioQualityTier, AvailableActions, CoverImage, CoverSize, DeviceInfo,
    EntityKind, EntityRef, Playback, PlaybackOptions, PlaybackStatus, PlayerCommand, PlayerEvent,
    PositionAnchor, Queue, QueueItem, RepeatMode, Track,
};

use crate::error::SoloistError;

/// `Option<T>` that treats `null`, a missing key and a value of the wrong
/// shape all as `None`.
fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = Value::deserialize(deserializer)?;
    if value.is_null() {
        return Ok(None);
    }
    match serde_json::from_value(value) {
        Ok(parsed) => Ok(Some(parsed)),
        Err(error) => {
            tracing::debug!(%error, "ignoring soloist field with an unexpected shape");
            Ok(None)
        }
    }
}

/// `Vec<T>` that skips elements of the wrong shape and treats a non-array as empty.
fn lenient_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    match Value::deserialize(deserializer)? {
        Value::Array(items) => Ok(items
            .into_iter()
            .filter_map(|item| serde_json::from_value(item).ok())
            .collect()),
        _ => Ok(Vec::new()),
    }
}

/// One inbound WebSocket text frame, tagged by `"type"`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InboundFrame {
    AuthState(AuthStateFrame),
    PlaybackState(Box<PlaybackStateFrame>),
    PlaybackChanged(PlaybackChangedFrame),
    TrackChanged(Box<TrackChangedFrame>),
    QueueChanged(QueueFrame),
    VolumeChanged(VolumeChangedFrame),
    PositionSync(PositionSyncFrame),
    CommandResult(CommandResultFrame),
    Error(ErrorFrame),
    /// `{"options": {...}}` — same shape as `playback_state.options`.
    OptionsChanged(OptionsChangedFrame),
    /// `{"context": <entity>}`.
    ContextChanged(ContextChangedFrame),
    /// `{"is_active": bool, "device_name": string}`.
    DeviceChanged(DeviceChangedFrame),
    /// Any event type this client does not know about.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct AuthStateFrame {
    #[serde(default, deserialize_with = "lenient")]
    pub logged_in: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    pub is_active: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    pub device_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct PlaybackStateFrame {
    /// `playing` | `paused` | `buffering`
    #[serde(default, deserialize_with = "lenient")]
    pub status: Option<PlaybackStatus>,
    #[serde(default, deserialize_with = "lenient")]
    pub item: Option<Entity>,
    #[serde(default, deserialize_with = "lenient")]
    pub audio_quality: Option<AudioQualityDto>,
    #[serde(default, deserialize_with = "lenient")]
    pub context: Option<Entity>,
    #[serde(default, deserialize_with = "lenient")]
    pub position: Option<PositionDto>,
    #[serde(default, deserialize_with = "lenient")]
    pub volume: Option<f64>,
    /// Whether this device is the active Spotify Connect device.
    #[serde(default, deserialize_with = "lenient")]
    pub is_active: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    pub options: Option<OptionsDto>,
    /// Keys are presence flags (`{}`), except `seek_forward` / `seek_backward`
    /// which carry `{"step_ms": N}`.
    #[serde(default, deserialize_with = "lenient")]
    pub available_actions: Option<HashMap<String, Value>>,
}

/// Soloist's generic entity object: `{uri, entity_type, decorations}`.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Entity {
    #[serde(default, deserialize_with = "lenient")]
    pub uri: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub entity_type: Option<EntityKind>,
    /// Absent on queue entries beyond the engine's metadata window.
    #[serde(default, deserialize_with = "lenient")]
    pub decorations: Option<Decorations>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Decorations {
    #[serde(default, deserialize_with = "lenient")]
    pub identity: Option<Identity>,
    #[serde(default, deserialize_with = "lenient")]
    pub visual_identity: Option<VisualIdentity>,
    /// Album / show.
    #[serde(default, deserialize_with = "lenient")]
    pub parent: Option<EntityLink>,
    /// Artists.
    #[serde(default, deserialize_with = "lenient_vec")]
    pub creators: Vec<EntityLink>,
    #[serde(default, deserialize_with = "lenient")]
    pub playback: Option<PlaybackDecoration>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Identity {
    #[serde(default, deserialize_with = "lenient")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct VisualIdentity {
    #[serde(default, deserialize_with = "lenient_vec")]
    pub cover: Vec<CoverDto>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct CoverDto {
    #[serde(default, deserialize_with = "lenient")]
    pub url: Option<String>,
    /// `small` | `default` | `large` | `xlarge`
    #[serde(default, deserialize_with = "lenient")]
    pub size: Option<CoverSize>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct EntityLink {
    #[serde(default, deserialize_with = "lenient")]
    pub entity: Option<Box<Entity>>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct PlaybackDecoration {
    #[serde(default, deserialize_with = "lenient")]
    pub duration_ms: Option<f64>,
    /// Shape unknown (only `[]` has been observed).
    #[serde(default, deserialize_with = "lenient_vec")]
    pub content_ratings: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct AudioQualityDto {
    /// `high` | `very_high` | `lossless` | ...
    #[serde(default, deserialize_with = "lenient")]
    pub tier: Option<AudioQualityTier>,
    /// A number (16 / 24) for lossless streams, otherwise `null`.
    #[serde(default, deserialize_with = "lenient")]
    pub source_bit_depth: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct PositionDto {
    #[serde(default, deserialize_with = "lenient")]
    pub position_ms: Option<f64>,
    /// Unix epoch milliseconds.
    #[serde(default, deserialize_with = "lenient")]
    pub timestamp_ms: Option<f64>,
    /// `0` while paused, `1` while playing.
    #[serde(default, deserialize_with = "lenient")]
    pub speed: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct OptionsDto {
    #[serde(default, deserialize_with = "lenient")]
    pub shuffle: Option<bool>,
    /// `off` | `context` | `track`
    #[serde(default, deserialize_with = "lenient")]
    pub repeat: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub playback_speed: Option<f64>,
    /// e.g. `{"context_enhancement": "NONE"}`; not interpreted.
    #[serde(default, deserialize_with = "lenient")]
    pub modes: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct PlaybackChangedFrame {
    #[serde(default, deserialize_with = "lenient")]
    pub status: Option<PlaybackStatus>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct TrackChangedFrame {
    #[serde(default, deserialize_with = "lenient")]
    pub item: Option<Entity>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct QueueFrame {
    #[serde(default, deserialize_with = "lenient_vec")]
    pub previous: Vec<QueueEntry>,
    #[serde(default, deserialize_with = "lenient_vec")]
    pub upcoming: Vec<QueueEntry>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct QueueEntry {
    #[serde(default, deserialize_with = "lenient")]
    pub uid: Option<String>,
    /// Free-form origin: `context`, `autoplay`, ...
    #[serde(default, deserialize_with = "lenient")]
    pub source: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub item: Option<Entity>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct VolumeChangedFrame {
    #[serde(default, deserialize_with = "lenient")]
    pub volume: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct PositionSyncFrame {
    #[serde(default, deserialize_with = "lenient")]
    pub position: Option<PositionDto>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct CommandResultFrame {
    #[serde(default, deserialize_with = "lenient")]
    pub command: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct ErrorFrame {
    #[serde(default, deserialize_with = "lenient")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct ContextChangedFrame {
    #[serde(default, deserialize_with = "lenient")]
    pub context: Option<Entity>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct DeviceChangedFrame {
    #[serde(default, deserialize_with = "lenient")]
    pub is_active: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    pub device_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct OptionsChangedFrame {
    #[serde(default, deserialize_with = "lenient")]
    pub options: Option<Value>,
}

// ---------------------------------------------------------------------------
// Conversions to sp-core
// ---------------------------------------------------------------------------

/// Non-negative finite JSON number -> `u64` (rounded; saturating).
fn to_u64(value: Option<f64>) -> Option<u64> {
    let value = value?;
    // `as` saturates for out-of-range floats.
    (value.is_finite() && value >= 0.0).then(|| value.round() as u64)
}

fn to_volume(value: Option<f64>) -> Option<u8> {
    let value = value?;
    value
        .is_finite()
        .then(|| value.round().clamp(0.0, 100.0) as u8)
}

impl Entity {
    /// `decorations.identity.name`
    pub fn name(&self) -> Option<&str> {
        self.decorations
            .as_ref()?
            .identity
            .as_ref()?
            .name
            .as_deref()
    }

    /// The entity type, falling back to the `<kind>` segment of the URI.
    pub fn kind(&self) -> EntityKind {
        match self.entity_type {
            Some(kind) if kind != EntityKind::Unknown => kind,
            _ => self
                .uri
                .as_deref()
                .and_then(|uri| uri.strip_prefix("spotify:"))
                .and_then(|rest| rest.split(':').next())
                .and_then(EntityKind::from_segment)
                .unwrap_or(EntityKind::Unknown),
        }
    }

    /// `None` when the entity has no URI.
    pub fn to_entity_ref(&self) -> Option<EntityRef> {
        Some(EntityRef {
            uri: self.uri.clone()?,
            name: self.name().map(str::to_string),
        })
    }

    /// Flattens the decorations into a domain [`Track`]. `None` when the
    /// entity has no URI; all other metadata is optional.
    pub fn to_track(&self) -> Option<Track> {
        let uri = self.uri.clone()?;
        let decorations = self.decorations.as_ref();
        let link_ref = |link: &EntityLink| {
            link.entity
                .as_ref()
                .and_then(|entity| entity.to_entity_ref())
        };
        Some(Track {
            uri,
            kind: self.kind(),
            name: self.name().map(str::to_string),
            artists: decorations
                .map(|d| d.creators.iter().filter_map(link_ref).collect())
                .unwrap_or_default(),
            album: decorations
                .and_then(|d| d.parent.as_ref())
                .and_then(link_ref),
            covers: decorations
                .and_then(|d| d.visual_identity.as_ref())
                .map(|visual| {
                    visual
                        .cover
                        .iter()
                        .filter_map(|cover| {
                            Some(CoverImage {
                                url: cover.url.clone()?,
                                size: cover.size.unwrap_or_default(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default(),
            duration_ms: to_u64(
                decorations
                    .and_then(|d| d.playback.as_ref())
                    .and_then(|p| p.duration_ms),
            ),
        })
    }
}

impl PositionDto {
    /// `None` without a usable `position_ms`. A missing timestamp becomes
    /// `now_ms`; a missing / nonsensical speed becomes `default_speed`.
    pub fn to_anchor(&self, default_speed: f64, now_ms: u64) -> Option<PositionAnchor> {
        Some(PositionAnchor {
            position_ms: to_u64(self.position_ms)?,
            timestamp_ms: to_u64(self.timestamp_ms).unwrap_or(now_ms),
            speed: self
                .speed
                .filter(|speed| speed.is_finite() && *speed >= 0.0)
                .unwrap_or(default_speed),
        })
    }
}

impl OptionsDto {
    fn has_known_field(&self) -> bool {
        self.shuffle.is_some() || self.repeat.is_some() || self.playback_speed.is_some()
    }

    pub fn to_options(&self) -> PlaybackOptions {
        let defaults = PlaybackOptions::default();
        PlaybackOptions {
            shuffle: self.shuffle.unwrap_or(defaults.shuffle),
            repeat: self
                .repeat
                .as_deref()
                .and_then(|repeat| repeat.parse::<RepeatMode>().ok())
                .unwrap_or(defaults.repeat),
            playback_speed: self
                .playback_speed
                .filter(|speed| speed.is_finite() && *speed > 0.0)
                .unwrap_or(defaults.playback_speed),
        }
    }
}

impl AudioQualityDto {
    pub fn to_audio_quality(&self) -> AudioQuality {
        AudioQuality {
            tier: self.tier.unwrap_or_default(),
            source_bit_depth: to_u64(self.source_bit_depth)
                .and_then(|bits| u8::try_from(bits).ok())
                .filter(|b| *b > 0),
        }
    }
}

fn to_actions(actions: &HashMap<String, Value>) -> AvailableActions {
    let has = |key: &str| {
        actions
            .get(key)
            .is_some_and(|value| !value.is_null() && value != &Value::Bool(false))
    };
    let step = |key: &str| {
        to_u64(
            actions
                .get(key)
                .and_then(|value| value.get("step_ms"))
                .and_then(Value::as_f64),
        )
        .and_then(|ms| u32::try_from(ms).ok())
    };
    AvailableActions {
        pause: has("pause"),
        seek: has("seek"),
        skip_next: has("skip_next"),
        skip_prev: has("skip_prev"),
        add_to_queue: has("add_to_queue"),
        set_repeat: has("set_repeat"),
        shuffle: has("shuffle"),
        seek_forward_step_ms: step("seek_forward"),
        seek_backward_step_ms: step("seek_backward"),
    }
}

impl PlaybackStateFrame {
    /// Flattens the snapshot. `now_ms` (Unix epoch ms) is only used when the
    /// frame carries a position without a timestamp.
    pub fn to_playback(&self, now_ms: u64) -> Playback {
        let status = self.status.unwrap_or_default();
        let default_speed = if status == PlaybackStatus::Playing {
            1.0
        } else {
            0.0
        };
        Playback {
            status,
            track: self.item.as_ref().and_then(Entity::to_track),
            context_uri: self
                .context
                .as_ref()
                .and_then(|context| context.uri.clone()),
            audio_quality: self
                .audio_quality
                .as_ref()
                .map(AudioQualityDto::to_audio_quality),
            anchor: self
                .position
                .as_ref()
                .and_then(|position| position.to_anchor(default_speed, now_ms)),
            volume: to_volume(self.volume),
            options: self
                .options
                .as_ref()
                .map(OptionsDto::to_options)
                .unwrap_or_default(),
            actions: self
                .available_actions
                .as_ref()
                .map(to_actions)
                .unwrap_or_default(),
        }
    }
}

impl QueueEntry {
    /// `None` when the entry has no item URI.
    pub fn to_queue_item(&self) -> Option<QueueItem> {
        Some(QueueItem {
            uid: self.uid.clone().unwrap_or_default(),
            source: self.source.clone().unwrap_or_default(),
            track: self.item.as_ref()?.to_track()?,
        })
    }
}

impl QueueFrame {
    pub fn to_queue(&self) -> Queue {
        let convert = |entries: &[QueueEntry]| {
            entries
                .iter()
                .filter_map(QueueEntry::to_queue_item)
                .collect()
        };
        Queue {
            previous: convert(&self.previous),
            upcoming: convert(&self.upcoming),
        }
    }
}

impl InboundFrame {
    /// Parses one text frame.
    pub fn parse(text: &str) -> Result<Self, SoloistError> {
        Ok(serde_json::from_str(text)?)
    }

    /// Maps the frame onto zero or more domain events, using the wall clock
    /// for positions that arrive without a timestamp.
    pub fn into_events(self) -> Vec<PlayerEvent> {
        self.into_events_at(sp_core::now_unix_ms())
    }

    /// [`InboundFrame::into_events`] with an explicit clock (Unix epoch ms).
    pub fn into_events_at(self, now_ms: u64) -> Vec<PlayerEvent> {
        match self {
            Self::AuthState(frame) => vec![PlayerEvent::Device(DeviceInfo {
                logged_in: frame.logged_in.unwrap_or(false),
                is_active: frame.is_active.unwrap_or(false),
                device_name: frame.device_name.unwrap_or_default(),
            })],
            Self::PlaybackState(frame) => vec![PlayerEvent::PlaybackSnapshot(Box::new(
                frame.to_playback(now_ms),
            ))],
            Self::PlaybackChanged(frame) => match frame.status {
                Some(status) => vec![PlayerEvent::PlaybackChanged { status }],
                None => vec![PlayerEvent::StateInvalidated],
            },
            Self::TrackChanged(frame) => match frame.item.as_ref().and_then(Entity::to_track) {
                Some(track) => vec![PlayerEvent::TrackChanged(Box::new(track))],
                // e.g. playback stopped: let the core fetch a full snapshot.
                None => vec![PlayerEvent::StateInvalidated],
            },
            Self::QueueChanged(frame) => vec![PlayerEvent::QueueChanged(frame.to_queue())],
            Self::VolumeChanged(frame) => match to_volume(frame.volume) {
                Some(volume) => vec![PlayerEvent::VolumeChanged { volume }],
                None => vec![PlayerEvent::StateInvalidated],
            },
            Self::PositionSync(frame) => frame
                .position
                .and_then(|position| position.to_anchor(1.0, now_ms))
                .map(PlayerEvent::PositionSync)
                .into_iter()
                .collect(),
            Self::CommandResult(frame) => {
                vec![PlayerEvent::CommandResult {
                    command: frame.command.unwrap_or_default(),
                }]
            }
            Self::Error(frame) => vec![PlayerEvent::Error {
                message: frame
                    .message
                    .unwrap_or_else(|| "soloist reported an unspecified error".to_string()),
            }],
            Self::OptionsChanged(frame) => {
                let options = frame
                    .options
                    .and_then(|value| serde_json::from_value::<OptionsDto>(value).ok())
                    .filter(OptionsDto::has_known_field);
                match options {
                    Some(options) => {
                        vec![
                            PlayerEvent::OptionsChanged(options.to_options()),
                            PlayerEvent::StateInvalidated,
                        ]
                    }
                    None => vec![PlayerEvent::StateInvalidated],
                }
            }
            Self::ContextChanged(frame) => match frame.context {
                // Soloist sends an empty URI when there is no context.
                Some(context) => vec![PlayerEvent::ContextChanged {
                    uri: context.uri.filter(|uri| !uri.is_empty()),
                }],
                None => vec![PlayerEvent::StateInvalidated],
            },
            Self::DeviceChanged(frame) => match frame.is_active {
                Some(is_active) => vec![PlayerEvent::DeviceChanged {
                    is_active,
                    device_name: frame.device_name.filter(|name| !name.is_empty()),
                }],
                None => vec![PlayerEvent::StateInvalidated],
            },
            Self::Unknown => Vec::new(),
        }
    }
}

/// Parses one inbound text frame and maps it to domain events.
///
/// `Err` means the frame should be logged and skipped; it must never end the stream.
pub fn decode_frame(text: &str) -> Result<Vec<PlayerEvent>, SoloistError> {
    let frame = InboundFrame::parse(text)?;
    if frame == InboundFrame::Unknown {
        tracing::debug!(frame = %truncate_for_log(text), "ignoring unknown soloist event type");
    }
    Ok(frame.into_events())
}

/// At most 200 characters of a frame, for log lines.
pub fn truncate_for_log(text: &str) -> String {
    const MAX: usize = 200;
    let mut out: String = text.chars().take(MAX).collect();
    if text.chars().nth(MAX).is_some() {
        out.push('…');
    }
    out
}

// ---------------------------------------------------------------------------
// Outbound
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct OutboundCommand<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    command: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    uri: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    position_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    volume: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit: Option<u32>,
}

impl<'a> OutboundCommand<'a> {
    fn new(command: &'static str) -> Self {
        Self {
            kind: "command",
            command,
            uri: None,
            position_ms: None,
            volume: None,
            enabled: None,
            limit: None,
        }
    }

    fn enabled(command: &'static str, enabled: bool) -> Self {
        Self {
            enabled: Some(enabled),
            ..Self::new(command)
        }
    }

    fn uri(command: &'static str, uri: &'a str) -> Self {
        Self {
            uri: Some(uri),
            ..Self::new(command)
        }
    }
}

/// Encodes a domain command as the JSON text frame(s) Soloist expects, in the
/// order they must be sent.
///
/// Every command is one frame except [`PlayerCommand::SetRepeat`], which is
/// translated the way `soloist ctl repeat` does it:
/// - `Off`: `set_repeat_track false`, then `set_repeat_context false`
/// - `Context`: `set_repeat_track false`, then `set_repeat_context true`
/// - `Track`: `set_repeat_context false`, then `set_repeat_track true`
pub fn encode_command(command: &PlayerCommand) -> Vec<String> {
    const TRACK: &str = "set_repeat_track";
    const CONTEXT: &str = "set_repeat_context";
    let frames = match command {
        PlayerCommand::Play { uri } => vec![OutboundCommand::uri("play", uri)],
        PlayerCommand::Resume => vec![OutboundCommand::new("play")],
        PlayerCommand::Pause => vec![OutboundCommand::new("pause")],
        PlayerCommand::SkipNext => vec![OutboundCommand::new("skip_next")],
        PlayerCommand::SkipPrev => vec![OutboundCommand::new("skip_prev")],
        PlayerCommand::Seek { position_ms } => {
            vec![OutboundCommand {
                position_ms: Some(*position_ms),
                ..OutboundCommand::new("seek")
            }]
        }
        PlayerCommand::SetVolume { volume } => {
            vec![OutboundCommand {
                volume: Some((*volume).min(100)),
                ..OutboundCommand::new("set_volume")
            }]
        }
        PlayerCommand::SetShuffle { enabled } => {
            vec![OutboundCommand::enabled("set_shuffle", *enabled)]
        }
        PlayerCommand::SetRepeat { mode } => match mode {
            RepeatMode::Off => vec![
                OutboundCommand::enabled(TRACK, false),
                OutboundCommand::enabled(CONTEXT, false),
            ],
            RepeatMode::Context => {
                vec![
                    OutboundCommand::enabled(TRACK, false),
                    OutboundCommand::enabled(CONTEXT, true),
                ]
            }
            RepeatMode::Track => vec![
                OutboundCommand::enabled(CONTEXT, false),
                OutboundCommand::enabled(TRACK, true),
            ],
        },
        PlayerCommand::AddToQueue { uri } => vec![OutboundCommand::uri("add_to_queue", uri)],
        PlayerCommand::GetQueue { limit } => {
            vec![OutboundCommand {
                limit: Some(*limit),
                ..OutboundCommand::new("get_queue")
            }]
        }
        PlayerCommand::GetState => vec![OutboundCommand::new("get_state")],
        PlayerCommand::Activate => vec![OutboundCommand::new("activate")],
        PlayerCommand::Deactivate => vec![OutboundCommand::new("deactivate")],
    };
    frames
        .iter()
        .filter_map(|frame| match serde_json::to_string(frame) {
            Ok(json) => Some(json),
            Err(error) => {
                tracing::error!(%error, command = frame.command, "could not encode soloist command");
                None
            }
        })
        .collect()
}

#[cfg(test)]
mod tests;
