//! Catalog and library data that reaches the core from the Web API.
//!
//! These are flattened, backend-agnostic shapes: the Web API's own JSON lives
//! in `sp-api::models` and is converted before it gets here. The core asks for
//! data with an [`ApiRequest`] and receives an [`ApiResponse`]; it never
//! performs the HTTP call itself.

use serde::{Deserialize, Serialize};

use crate::model::EntityKind;
use crate::state::AuthState;

/// `Collection::uri` of the user's liked songs, which have no Spotify URI of
/// their own.
pub const LIKED_SONGS_URI: &str = "spotify:collection:tracks";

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
    /// Address of a cover or portrait image, when the server gave one.
    #[serde(default)]
    pub image: Option<String>,
    /// When the item was added to the playlist or library (RFC 3339).
    #[serde(default)]
    pub added_at: Option<String>,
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

/// One line of lyrics; `time_ms` is when it starts, for synced lyrics.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LyricLine {
    pub time_ms: Option<u64>,
    pub text: String,
}

/// Lyrics of one track. No lines means none were found.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Lyrics {
    pub track_uri: String,
    pub instrumental: bool,
    pub lines: Vec<LyricLine>,
}

impl Lyrics {
    pub fn is_synced(&self) -> bool {
        self.lines.iter().any(|line| line.time_ms.is_some())
    }

    /// Index of the line being sung at `position_ms`, for synced lyrics.
    pub fn current_line(&self, position_ms: u64) -> Option<usize> {
        self.lines
            .iter()
            .rposition(|line| line.time_ms.is_some_and(|at| at <= position_ms))
    }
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
    /// Podcasts.
    #[serde(default)]
    pub shows: Vec<MediaItem>,
    #[serde(default)]
    pub episodes: Vec<MediaItem>,
    #[serde(default)]
    pub audiobooks: Vec<MediaItem>,
}

impl SearchResults {
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
            && self.albums.is_empty()
            && self.artists.is_empty()
            && self.playlists.is_empty()
            && self.shows.is_empty()
            && self.episodes.is_empty()
            && self.audiobooks.is_empty()
    }
}

/// What a home screen can show without recommendations: the user's own
/// recent and most-played music.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Home {
    /// Recently played tracks, newest first, without repeats.
    pub recent: Vec<MediaItem>,
    pub top_tracks: Vec<MediaItem>,
    pub top_artists: Vec<MediaItem>,
}

/// The contents of a playlist, album or show (tracks or episodes), or of an
/// artist (albums).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Collection {
    pub uri: String,
    pub kind: EntityKind,
    pub name: String,
    pub detail: String,
    /// Address of the cover image, when the server gave one.
    #[serde(default)]
    pub image: Option<String>,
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
    /// The user's saved albums.
    pub albums: Load<Vec<MediaItem>>,
    /// The artists the user follows.
    pub artists: Load<Vec<MediaItem>>,
    /// The playlist, album or artist that is open.
    pub collection: Load<Collection>,
    /// The user's recent and most-played music.
    pub home: Load<Home>,
    /// Whether a URI is in the user's library (liked, saved or followed),
    /// for the URIs that have been checked or changed.
    pub saved: std::collections::BTreeMap<String, bool>,
    /// The account's Connect devices.
    pub devices: Load<Vec<ConnectDevice>>,
    /// Lyrics of the playing track, once a frontend has asked for them.
    pub lyrics: Load<Lyrics>,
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
    SavedAlbums,
    FollowedArtists,
    /// One page of the user's liked songs.
    LikedSongs {
        offset: u32,
    },
    /// Canonical URI of a playlist, album or artist. `offset` 0 asks for the
    /// header and the first page, anything else for that page alone.
    Collection {
        uri: String,
        offset: u32,
    },
    Home,
    /// Add URIs to the library (like, save, follow).
    Save {
        uri: String,
    },
    Unsave {
        uri: String,
    },
    /// Which of these URIs are in the library.
    Contains {
        uris: Vec<String>,
    },
    CreatePlaylist {
        name: String,
    },
    RenamePlaylist {
        uri: String,
        name: String,
    },
    AddToPlaylist {
        playlist: String,
        uris: Vec<String>,
    },
    RemoveFromPlaylist {
        playlist: String,
        uris: Vec<String>,
    },
    /// Move the entry at index `from` so that it ends up at index `to`.
    MovePlaylistItem {
        playlist: String,
        from: u32,
        to: u32,
    },
    /// Remove a playlist from the library, which is how one is deleted.
    DeletePlaylist {
        uri: String,
    },
    Devices,
    /// Lyrics of a track, looked up by what it is called.
    Lyrics {
        track_uri: String,
        name: String,
        artist: String,
        album: Option<String>,
        duration_ms: Option<u64>,
    },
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApiData {
    Search(SearchResults),
    Playlists(Vec<MediaItem>),
    SavedAlbums(Vec<MediaItem>),
    FollowedArtists(Vec<MediaItem>),
    /// An answer from a local cache; the fresh one follows under the same
    /// request id.
    Cached(Box<ApiData>),
    /// For a page past the first only `items` and `next_offset` are used.
    Collection(Collection),
    Devices(Vec<ConnectDevice>),
    Lyrics(Lyrics),
    Home(Home),
    /// Library membership of the URIs asked about or just changed.
    Saved(Vec<(String, bool)>),
    /// A playlist edit went through: `playlist` names the one whose contents
    /// changed, `playlists` says the list of playlists itself did.
    Changed {
        playlist: Option<String>,
        playlists: bool,
    },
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
