use serde::{Deserialize, Serialize};

use crate::model::RepeatMode;

/// A user intent emitted by a frontend. Frontends send these over the
/// [`CoreHandle`](crate::CoreHandle) and never talk to backends directly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AppCommand {
    /// Start playback of a Spotify URI or `open.spotify.com` link.
    Play {
        uri: String,
    },
    Resume,
    Pause,
    TogglePlayPause,
    Next,
    Previous,
    /// Absolute seek.
    Seek {
        position_ms: u64,
    },
    /// Seek relative to the current interpolated position.
    SeekRelative {
        delta_ms: i64,
    },
    /// Absolute volume, clamped to `0..=100`.
    SetVolume {
        volume: u8,
    },
    /// Relative volume change, clamped to `0..=100`.
    AdjustVolume {
        delta: i16,
    },
    SetShuffle {
        enabled: bool,
    },
    ToggleShuffle,
    SetRepeat {
        mode: RepeatMode,
    },
    /// off -> context -> track -> off.
    CycleRepeat,
    /// Append a track to the queue (Soloist only accepts track URIs).
    AddToQueue {
        uri: String,
    },
    RefreshQueue,
    RefreshState,
    /// Become the active Spotify Connect device.
    Activate,
    /// Give up active-device status.
    Deactivate,
    /// Search the catalog; an empty query clears the results.
    Search {
        query: String,
    },
    /// Fetch the user's playlists.
    LoadPlaylists,
    /// Open a playlist, album or artist (URI or `open.spotify.com` link).
    OpenCollection {
        uri: String,
    },
    /// Fetch the next page of the open collection, if there is one.
    LoadMoreCollection,
    /// Fetch the user's playlists, saved albums and followed artists.
    LoadLibrary,
    /// Open the user's liked songs as the collection.
    OpenLikedSongs,
    /// Play `uri`, then queue `then` behind it (at most 50 tracks). Soloist
    /// cannot start a playlist at a given track, so this is how a track is
    /// played "from here".
    PlayThenQueue {
        uri: String,
        then: Vec<String>,
    },
    /// Append several tracks to the queue (at most 100).
    QueueAll {
        uris: Vec<String>,
    },
    /// Fetch the user's recently played and most-played music.
    LoadHome,
    /// Put a URI in the library or take it out: like a track, save an album,
    /// follow an artist or a playlist.
    SetSaved {
        uri: String,
        saved: bool,
    },
    /// Find out which of these URIs are in the library; the answers land in
    /// `Library::saved`. URIs already known are not asked about again.
    CheckSaved {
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
        playlist_uri: String,
        uris: Vec<String>,
    },
    RemoveFromPlaylist {
        playlist_uri: String,
        uris: Vec<String>,
    },
    /// Move the entry at index `from` of a playlist to index `to`.
    MovePlaylistItem {
        playlist_uri: String,
        from: u32,
        to: u32,
    },
    /// Remove a playlist from the library (Spotify's "delete").
    DeletePlaylist {
        uri: String,
    },
    /// Fetch lyrics for the playing track, and keep doing so as the track
    /// changes. The track's title and artist are sent to the lyrics service.
    LoadLyrics,
    /// Fetch the account's Connect devices.
    LoadDevices,
    /// Move playback to the device with this id, keeping the play state.
    TransferPlayback {
        device_id: String,
    },
    /// Dismiss `AppState::last_error`.
    ClearError,
    /// Stop the core actor.
    Shutdown,
}

/// A fully-resolved instruction for the playback backend.
///
/// The [`CoreActor`](crate::CoreActor) turns relative / toggling [`AppCommand`]s
/// into these concrete commands using the current state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PlayerCommand {
    /// `uri` is already validated and canonical (`spotify:<kind>:<id>`).
    Play {
        uri: String,
    },
    Resume,
    Pause,
    SkipNext,
    SkipPrev,
    Seek {
        position_ms: u64,
    },
    SetVolume {
        volume: u8,
    },
    SetShuffle {
        enabled: bool,
    },
    SetRepeat {
        mode: RepeatMode,
    },
    AddToQueue {
        uri: String,
    },
    /// `limit: 0` requests the whole queue.
    GetQueue {
        limit: u32,
    },
    GetState,
    Activate,
    Deactivate,
}
