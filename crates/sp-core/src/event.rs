use crate::model::{Playback, PlaybackOptions, PlaybackStatus, PositionAnchor, Queue, Track};
use crate::state::{DeviceInfo, SoloistStatus};

/// Domain-level events a playback backend feeds into the [`CoreActor`](crate::CoreActor).
///
/// `sp-soloist` maps Soloist's WebSocket frames (and its own supervisor
/// lifecycle) onto these; the core never sees wire JSON.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerEvent {
    /// Backend connection / process lifecycle changed.
    Status(SoloistStatus),
    /// Login + Connect device presence (`auth_state`).
    Device(DeviceInfo),
    /// Connect presence changed without a login change (`device_changed`).
    DeviceChanged {
        is_active: bool,
        device_name: Option<String>,
    },
    /// Full playback snapshot (`playback_state`); replaces everything.
    PlaybackSnapshot(Box<Playback>),
    /// Only the status flipped (`playback_changed`).
    PlaybackChanged {
        status: PlaybackStatus,
    },
    /// A new item started (`track_changed`).
    TrackChanged(Box<Track>),
    QueueChanged(Queue),
    VolumeChanged {
        volume: u8,
    },
    PositionSync(PositionAnchor),
    OptionsChanged(PlaybackOptions),
    ContextChanged {
        uri: Option<String>,
    },
    /// The backend saw a change it could not fully describe; the core should
    /// re-request a full snapshot.
    StateInvalidated,
    /// The backend accepted a command (`command_result`).
    /// When the Soloist build stops working (builds expire 90 days after
    /// they were made), as Unix epoch milliseconds.
    BuildExpiry {
        expires_at_ms: u64,
    },
    CommandResult {
        command: String,
    },
    /// The backend rejected a command or failed (`error`).
    Error {
        message: String,
    },
}
