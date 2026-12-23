//! Shared domain layer for `spotify-rust`.
//!
//! This crate holds the pure domain models, the typed [`AppCommand`] intents
//! frontends emit, the immutable [`AppState`] snapshots they render, and the
//! [`CoreActor`] that reduces backend events into state.
//!
//! It performs **no network, WebSocket, database or UI I/O**. The actor talks to
//! the playback backend (`sp-soloist`) purely through channels carrying the
//! domain-level [`PlayerCommand`] / [`PlayerEvent`] types defined here, so the
//! crate DAG stays `sp-core <- sp-soloist`.

pub mod actor;
pub mod command;
pub mod config;
pub mod error;
pub mod event;
pub mod library;
pub mod model;
pub mod state;
pub mod uri;

pub use actor::{CoreActor, CoreHandle};
pub use command::{AppCommand, PlayerCommand};
pub use config::{APP_NAME, Config, now_unix_ms};
pub use error::CoreError;
pub use event::PlayerEvent;
pub use library::{
    ApiData, ApiFailure, ApiRequest, ApiRequestKind, ApiResponse, Collection, ConnectDevice, Home,
    LIKED_SONGS_URI, Library, Load, LyricLine, Lyrics, MediaItem, SearchResults,
};
pub use model::{
    AudioQuality, AudioQualityTier, AvailableActions, CoverImage, CoverSize, EntityKind, EntityRef,
    Playback, PlaybackOptions, PlaybackStatus, PositionAnchor, Queue, QueueItem, RepeatMode, Track,
};
pub use state::{AppState, AuthState, DeviceInfo, SoloistStatus};
pub use uri::SpotifyUri;
