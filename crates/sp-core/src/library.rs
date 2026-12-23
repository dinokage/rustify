//! Catalog and library data that reaches the core from the Web API.
//!
//! These are flattened, backend-agnostic shapes: the Web API's own JSON lives
//! in `sp-api::models` and is converted before it gets here. The core asks for
//! data with an [`ApiRequest`] and receives an [`ApiResponse`]; it never
//! performs the HTTP call itself.

use serde::{Deserialize, Serialize};

use crate::model::EntityKind;
use crate::state::AuthState;

/// One row a frontend can list: a track, album, artist or playlist.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MediaItem {
    pub uri: String,
    pub kind: EntityKind,
    pub name: String,
    /// Secondary line: artists for a track or album, owner for a playlist.
    pub detail: String,
    /// Album of a track, when known.
    pub album: Option<String>,
    pub duration_ms: Option<u64>,
}

/// A Spotify Connect device playback can be moved to.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ConnectDevice {
    /// `None` for a restricted device, which cannot be targeted.
    pub id: Option<String>,
    pub name: String,
    /// Computer, Speaker, Smartphone, …
    pub kind: String,
    pub is_active: bool,
    pub volume: Option<u8>,
}

/// State of something that is fetched on demand.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "state", content = "value", rename_all = "snake_case")]
pub enum Load<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Self::Ready(value) => Some(value),
            _ => None,
        }
    }

    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SearchResults {
    pub tracks: Vec<MediaItem>,
    pub albums: Vec<MediaItem>,
    pub artists: Vec<MediaItem>,
    pub playlists: Vec<MediaItem>,
}

impl SearchResults {
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
            && self.albums.is_empty()
            && self.artists.is_empty()
            && self.playlists.is_empty()
    }
}

/// The contents of a playlist or album (tracks), or of an artist (albums).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Collection {
    pub uri: String,
    pub kind: EntityKind,
    pub name: String,
    pub detail: String,
    pub items: Vec<MediaItem>,
    /// Number of entries the server holds, when it said.
    pub total: Option<u32>,
    /// Offset of the next page, while there is one.
    pub next_offset: Option<u32>,
    /// A further page has been requested and has not arrived yet.
    pub loading_more: bool,
}

/// Everything the Web API contributed to [`AppState`](crate::AppState).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Library {
    /// The query `search` belongs to.
    pub search_query: String,
    pub search: Load<SearchResults>,
    /// The user's playlists.
    pub playlists: Load<Vec<MediaItem>>,
    /// The playlist, album or artist that is open.
    pub collection: Load<Collection>,
    /// The account's Connect devices.
    pub devices: Load<Vec<ConnectDevice>>,
    /// While the Web API quota is exhausted: when it may be used again (Unix
    /// ms). Playback is unaffected.
    pub quota_until_ms: Option<u64>,
}

/// A request the core hands to the Web API backend. `id` comes back on the
/// response so that an answer to a superseded request can be dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiRequest {
    pub id: u64,
    pub kind: ApiRequestKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiRequestKind {
    Search {
        query: String,
    },
    Playlists,
    /// Canonical URI of a playlist, album or artist. `offset` 0 asks for the
    /// header and the first page, anything else for that page alone.
    Collection {
        uri: String,
        offset: u32,
    },
    Devices,
    /// Move playback to a device; answered with the refreshed device list.
    Transfer {
        device_id: String,
        play: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiResponse {
    pub id: u64,
    pub result: Result<ApiData, ApiFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiData {
    Search(SearchResults),
    Playlists(Vec<MediaItem>),
    /// For a page past the first only `items` and `next_offset` are used.
    Collection(Collection),
    Devices(Vec<ConnectDevice>),
}

/// Why a request failed, already worded for the user.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ApiFailure {
    pub message: String,
    /// Set when the failure says something about the login session.
    pub auth: Option<AuthState>,
    /// Set when the quota is exhausted: seconds until it may be used again.
    pub quota_retry_after_secs: Option<u64>,
}
