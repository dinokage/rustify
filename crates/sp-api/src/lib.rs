//! Typed client for the Spotify Web API (Personal tier, December 2026 schema).
//!
//! * [`ApiClient`] wraps one pooled `reqwest::Client` (rustls), injects a bearer
//!   token from a [`TokenSource`] per request and retries exactly once after a
//!   `401` with a forced token refresh.
//! * Playlists use the `items` / `item` schema, playlists are created through
//!   `POST /me/playlists`, library operations go through the unified
//!   `/me/library` endpoints (chunked to [`LIBRARY_MAX_URIS`] URIs) and search
//!   always sends `best_match=true`.
//! * HTTP `429` is split into [`ApiError::QuotaExceeded`] (trips a client-side
//!   cooldown, see [`ApiClient::quota_cooldown_remaining`]) and the transient
//!   [`ApiError::RateLimited`]. The client never sleeps or retries on `429`
//!   itself; callers decide what to do with `retry_after_secs`.
//!
//! Playback position is never polled from the Web API: there is deliberately no
//! helper for reading the player state here, the playback engine pushes it.

#[cfg(feature = "sp-auth")]
mod auth_bridge;
pub mod backend;
mod client;
mod error;
mod library;
pub mod models;
mod token;

pub use backend::ApiBackend;
pub use client::{
    ApiClient, DEFAULT_BASE_URL, NewPlaylist, PLAYLIST_ITEMS_MAX_URIS, PlaylistDetails,
    SEARCH_MAX_LIMIT, TimeRange,
};
pub use error::ApiError;
pub use library::{LIBRARY_MAX_URIS, chunk_uris};
pub use models::*;
pub use token::{TokenError, TokenSource};
