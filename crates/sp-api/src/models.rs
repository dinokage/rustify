//! Defensive DTOs for the Personal-tier Web API (December 2026 schema).
//!
//! Rules applied throughout:
//! * every optional / volatile field is `Option<T>` with `#[serde(default)]`;
//! * lists tolerate `null` (treated as empty) and `null` entries (dropped);
//! * enums carry an `Unknown` catch-all so new server values never fail;
//! * `uri` fields stay raw strings because local files (`spotify:local:...`)
//!   are not valid catalog URIs; use the `spotify_uri()` helpers, which parse
//!   through [`sp_core::SpotifyUri`].
//!
//! No DTO carries the account e-mail address.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use sp_core::{EntityKind, SpotifyUri};

/// `null` or missing => `T::default()`.
fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// `null` or missing list => empty; `null` entries are dropped.
fn lenient_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<Option<T>>>::deserialize(deserializer)?
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .collect())
}

/// Like [`lenient_vec`] but keeps "missing / null" distinct from "empty".
fn lenient_opt_vec<'de, D, T>(deserializer: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<Option<T>>>::deserialize(deserializer)?
        .map(|entries| entries.into_iter().flatten().collect()))
}

fn parse_uri(uri: Option<&str>) -> Option<SpotifyUri> {
    uri?.parse().ok()
}

macro_rules! impl_spotify_uri {
    ($($ty:ty),+ $(,)?) => {$(
        impl $ty {
            /// The entity's URI parsed through `sp_core`; `None` when it is
            /// missing or not a catalog URI (e.g. a local file).
            pub fn spotify_uri(&self) -> Option<SpotifyUri> {
                parse_uri(self.uri.as_deref())
            }
        }
    )+};
}

impl_spotify_uri!(
    Artist, Album, Track, Show, Episode, Audiobook, Playlist, User, Context
);

// ---------------------------------------------------------------------------
// Paging
// ---------------------------------------------------------------------------

/// Offset-based page. Also used for the `{ "href", "total" }` stub that
/// simplified playlists carry in `items` (then `items` is empty).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
pub struct Page<T> {
    #[serde(default, deserialize_with = "lenient_vec")]
    pub items: Vec<T>,
    #[serde(default)]
    pub total: Option<u32>,
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub offset: Option<u32>,
    #[serde(default)]
    pub next: Option<String>,
    #[serde(default)]
    pub previous: Option<String>,
    #[serde(default)]
    pub href: Option<String>,
}

impl<T> Default for Page<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            total: None,
            limit: None,
            offset: None,
            next: None,
            previous: None,
            href: None,
        }
    }
}

impl<T> Page<T> {
    /// Offset of the page after this one, when the server reports one.
    pub fn next_offset(&self) -> Option<u32> {
        self.next.as_ref()?;
        let offset = self.offset.unwrap_or(0);
        let step = self
            .limit
            .filter(|l| *l > 0)
            .or(u32::try_from(self.items.len()).ok().filter(|l| *l > 0))?;
        offset.checked_add(step)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Cursors {
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default)]
    pub before: Option<String>,
}

/// Cursor-based page (recently played, followed artists).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
pub struct CursorPage<T> {
    #[serde(default, deserialize_with = "lenient_vec")]
    pub items: Vec<T>,
    #[serde(default)]
    pub total: Option<u32>,
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub next: Option<String>,
    #[serde(default)]
    pub cursors: Option<Cursors>,
    #[serde(default)]
    pub href: Option<String>,
}

impl<T> Default for CursorPage<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            total: None,
            limit: None,
            next: None,
            cursors: None,
            href: None,
        }
    }
}

impl<T> CursorPage<T> {
    /// Cursor to pass as `after` for the next page, if there is one.
    pub fn after(&self) -> Option<&str> {
        self.next.as_ref()?;
        self.cursors.as_ref()?.after.as_deref()
    }
}

// ---------------------------------------------------------------------------
// Shared fragments
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Image {
    #[serde(default, deserialize_with = "null_default")]
    pub url: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ExternalIds {
    #[serde(default)]
    pub isrc: Option<String>,
    #[serde(default)]
    pub ean: Option<String>,
    #[serde(default)]
    pub upc: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Restrictions {
    /// `market`, `product`, `explicit`, ... (free-form; new reasons appear).
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Followers {
    #[serde(default)]
    pub total: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Copyright {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
}

pub type ExternalUrls = BTreeMap<String, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlbumType {
    Album,
    Single,
    Compilation,
    Ep,
    #[default]
    #[serde(other)]
    Unknown,
}

/// Relationship between an artist and an album (`/artists/{id}/albums`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlbumGroup {
    Album,
    Single,
    Compilation,
    AppearsOn,
    #[default]
    #[serde(other)]
    Unknown,
}

impl AlbumGroup {
    /// Wire value; `None` for [`AlbumGroup::Unknown`].
    pub fn as_str(self) -> Option<&'static str> {
        match self {
            Self::Album => Some("album"),
            Self::Single => Some("single"),
            Self::Compilation => Some("compilation"),
            Self::AppearsOn => Some("appears_on"),
            Self::Unknown => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DatePrecision {
    Year,
    Month,
    Day,
    #[default]
    #[serde(other)]
    Unknown,
}

// ---------------------------------------------------------------------------
// Catalog entities
// ---------------------------------------------------------------------------

/// Artist, simplified or full (full-only fields are simply absent otherwise).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Artist {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default, rename = "type", deserialize_with = "null_default")]
    pub kind: EntityKind,
    #[serde(default)]
    pub href: Option<String>,
    #[serde(default, deserialize_with = "lenient_opt_vec")]
    pub genres: Option<Vec<String>>,
    #[serde(default, deserialize_with = "lenient_opt_vec")]
    pub images: Option<Vec<Image>>,
    #[serde(default)]
    pub popularity: Option<u32>,
    #[serde(default)]
    pub followers: Option<Followers>,
    #[serde(default)]
    pub external_urls: Option<ExternalUrls>,
}

/// Album, simplified or full.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Album {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default, rename = "type", deserialize_with = "null_default")]
    pub kind: EntityKind,
    #[serde(default)]
    pub href: Option<String>,
    #[serde(default)]
    pub album_type: Option<AlbumType>,
    /// Only present on `/artists/{id}/albums` results.
    #[serde(default)]
    pub album_group: Option<AlbumGroup>,
    #[serde(default)]
    pub total_tracks: Option<u32>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub release_date_precision: Option<DatePrecision>,
    #[serde(default, deserialize_with = "lenient_vec")]
    pub artists: Vec<Artist>,
    #[serde(default, deserialize_with = "lenient_opt_vec")]
    pub images: Option<Vec<Image>>,
    #[serde(default, deserialize_with = "lenient_opt_vec")]
    pub available_markets: Option<Vec<String>>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub external_ids: Option<ExternalIds>,
    #[serde(default)]
    pub restrictions: Option<Restrictions>,
    #[serde(default)]
    pub popularity: Option<u32>,
    #[serde(default, deserialize_with = "lenient_opt_vec")]
    pub genres: Option<Vec<String>>,
    #[serde(default, deserialize_with = "lenient_opt_vec")]
    pub copyrights: Option<Vec<Copyright>>,
    /// Track listing of a full album (albums keep the `tracks` name; only
    /// playlists moved to `items`).
    #[serde(default)]
    pub tracks: Option<Page<Track>>,
    #[serde(default)]
    pub external_urls: Option<ExternalUrls>,
}

/// Track, simplified or full.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Track {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default, rename = "type", deserialize_with = "null_default")]
    pub kind: EntityKind,
    #[serde(default)]
    pub href: Option<String>,
    #[serde(default, deserialize_with = "lenient_vec")]
    pub artists: Vec<Artist>,
    #[serde(default)]
    pub album: Option<Album>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub explicit: Option<bool>,
    #[serde(default)]
    pub disc_number: Option<u32>,
    #[serde(default)]
    pub track_number: Option<u32>,
    #[serde(default)]
    pub popularity: Option<u32>,
    #[serde(default)]
    pub is_playable: Option<bool>,
    #[serde(default)]
    pub is_local: Option<bool>,
    #[serde(default, deserialize_with = "lenient_opt_vec")]
    pub available_markets: Option<Vec<String>>,
    #[serde(default)]
    pub external_ids: Option<ExternalIds>,
    #[serde(default)]
    pub restrictions: Option<Restrictions>,
    #[serde(default)]
    pub external_urls: Option<ExternalUrls>,
}

impl Track {
    /// Comma-separated artist names.
    pub fn artist_line(&self) -> String {
        self.artists
            .iter()
            .map(|a| a.name.as_str())
            .filter(|n| !n.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Show {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default, rename = "type", deserialize_with = "null_default")]
    pub kind: EntityKind,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "lenient_opt_vec")]
    pub images: Option<Vec<Image>>,
    #[serde(default)]
    pub total_episodes: Option<u32>,
    #[serde(default)]
    pub explicit: Option<bool>,
    #[serde(default)]
    pub media_type: Option<String>,
    #[serde(default, deserialize_with = "lenient_opt_vec")]
    pub available_markets: Option<Vec<String>>,
    #[serde(default)]
    pub external_urls: Option<ExternalUrls>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Episode {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default, rename = "type", deserialize_with = "null_default")]
    pub kind: EntityKind,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub explicit: Option<bool>,
    #[serde(default, deserialize_with = "lenient_opt_vec")]
    pub images: Option<Vec<Image>>,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default)]
    pub release_date_precision: Option<DatePrecision>,
    #[serde(default)]
    pub is_playable: Option<bool>,
    #[serde(default, deserialize_with = "lenient_opt_vec")]
    pub languages: Option<Vec<String>>,
    #[serde(default)]
    pub show: Option<Show>,
    #[serde(default)]
    pub restrictions: Option<Restrictions>,
    #[serde(default)]
    pub external_urls: Option<ExternalUrls>,
}

/// Author / narrator credit of an audiobook.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Credit {
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Audiobook {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default, rename = "type", deserialize_with = "null_default")]
    pub kind: EntityKind,
    #[serde(default, deserialize_with = "lenient_vec")]
    pub authors: Vec<Credit>,
    #[serde(default, deserialize_with = "lenient_vec")]
    pub narrators: Vec<Credit>,
    #[serde(default)]
    pub publisher: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "lenient_opt_vec")]
    pub images: Option<Vec<Image>>,
    #[serde(default)]
    pub total_chapters: Option<u32>,
    #[serde(default)]
    pub explicit: Option<bool>,
    #[serde(default, deserialize_with = "lenient_opt_vec")]
    pub available_markets: Option<Vec<String>>,
    #[serde(default)]
    pub external_urls: Option<ExternalUrls>,
}

// ---------------------------------------------------------------------------
// Users
// ---------------------------------------------------------------------------

/// A user: the current one (`/me`) or a public reference (playlist owner,
/// `added_by`). The e-mail address is intentionally not modelled.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct User {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    /// Stable account identifier (added May 2026); preferred over `id` when
    /// linking accounts.
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default, rename = "type", deserialize_with = "null_default")]
    pub kind: EntityKind,
    #[serde(default, deserialize_with = "lenient_opt_vec")]
    pub images: Option<Vec<Image>>,
    /// Never returned to Personal-tier apps (nor are `country` / `followers`);
    /// kept optional for Business-tier compatibility.
    #[serde(default)]
    pub product: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub followers: Option<Followers>,
    #[serde(default)]
    pub external_urls: Option<ExternalUrls>,
}

// ---------------------------------------------------------------------------
// Playlists (2026 schema: `items` collection, `item` per entry)
// ---------------------------------------------------------------------------

/// The thing a playlist entry points at.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum PlayableItem {
    Track(Box<Track>),
    Episode(Box<Episode>),
    /// An item type this client does not know (yet).
    Unknown {
        #[serde(rename = "type")]
        kind: Option<String>,
    },
}

impl PlayableItem {
    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Track(track) => Some(track.name.as_str()),
            Self::Episode(episode) => Some(episode.name.as_str()),
            Self::Unknown { .. } => None,
        }
    }

    /// Raw URI string (may be a `spotify:local:` URI).
    pub fn uri(&self) -> Option<&str> {
        match self {
            Self::Track(track) => track.uri.as_deref(),
            Self::Episode(episode) => episode.uri.as_deref(),
            Self::Unknown { .. } => None,
        }
    }

    pub fn spotify_uri(&self) -> Option<SpotifyUri> {
        parse_uri(self.uri())
    }

    pub fn as_track(&self) -> Option<&Track> {
        match self {
            Self::Track(track) => Some(track),
            _ => None,
        }
    }

    pub fn as_episode(&self) -> Option<&Episode> {
        match self {
            Self::Episode(episode) => Some(episode),
            _ => None,
        }
    }
}

fn from_value<T: DeserializeOwned, E: serde::de::Error>(value: Value) -> Result<T, E> {
    serde_json::from_value(value).map_err(E::custom)
}

impl<'de> Deserialize<'de> for PlayableItem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let kind = value.get("type").and_then(Value::as_str).map(str::to_owned);
        match kind.as_deref() {
            Some("track") => from_value(value).map(Self::Track),
            Some("episode") => from_value(value).map(Self::Episode),
            // Untyped object: decide by shape.
            None if value.get("album").is_some() || value.get("artists").is_some() => {
                from_value(value).map(Self::Track)
            }
            None if value.get("show").is_some() => from_value(value).map(Self::Episode),
            _ => Ok(Self::Unknown { kind }),
        }
    }
}

/// One entry of a playlist. `item` is `None` when the server sent `null`
/// (removed / unavailable content).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PlaylistEntry {
    #[serde(default)]
    pub added_at: Option<String>,
    #[serde(default)]
    pub added_by: Option<User>,
    #[serde(default)]
    pub is_local: Option<bool>,
    #[serde(default)]
    pub item: Option<PlayableItem>,
}

/// Playlist, simplified or full. In list responses `items` only carries
/// `total`; `GET /playlists/{id}` embeds the first page of entries.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Playlist {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default, rename = "type", deserialize_with = "null_default")]
    pub kind: EntityKind,
    #[serde(default)]
    pub href: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub owner: Option<User>,
    #[serde(default)]
    pub public: Option<bool>,
    #[serde(default)]
    pub collaborative: Option<bool>,
    #[serde(default)]
    pub snapshot_id: Option<String>,
    #[serde(default, deserialize_with = "lenient_opt_vec")]
    pub images: Option<Vec<Image>>,
    #[serde(default)]
    pub items: Option<Page<PlaylistEntry>>,
    #[serde(default)]
    pub followers: Option<Followers>,
    #[serde(default)]
    pub external_urls: Option<ExternalUrls>,
}

impl Playlist {
    /// Number of entries, when the server reported it.
    pub fn total_items(&self) -> Option<u32> {
        self.items.as_ref()?.total
    }
}

/// Result of a playlist mutation.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SnapshotResponse {
    #[serde(default)]
    pub snapshot_id: Option<String>,
}

// ---------------------------------------------------------------------------
// Search
// ---------------------------------------------------------------------------

/// `GET /search` response. Only the requested types are present.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SearchResults {
    #[serde(default)]
    pub tracks: Option<Page<Track>>,
    #[serde(default)]
    pub albums: Option<Page<Album>>,
    #[serde(default)]
    pub artists: Option<Page<Artist>>,
    #[serde(default)]
    pub playlists: Option<Page<Playlist>>,
    #[serde(default)]
    pub shows: Option<Page<Show>>,
    #[serde(default)]
    pub episodes: Option<Page<Episode>>,
    #[serde(default)]
    pub audiobooks: Option<Page<Audiobook>>,
    /// Top hit across all requested types for `best_match=true`: documented as
    /// `{"items": [<at most one object whose "type" names its kind>]}`. Kept as
    /// raw JSON until a real capture confirms the item shape.
    #[serde(default)]
    pub best_match: Option<Value>,
}

// ---------------------------------------------------------------------------
// Player-adjacent (history, devices)
// ---------------------------------------------------------------------------

/// Playback context reference (album, playlist, ...).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Context {
    #[serde(default, rename = "type", deserialize_with = "null_default")]
    pub kind: EntityKind,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default)]
    pub href: Option<String>,
}

/// `GET /shows/{id}`: the show with the first page of its episodes (each
/// without its own `show`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ShowPage {
    #[serde(flatten)]
    pub show: Show,
    #[serde(default)]
    pub episodes: Option<Page<Episode>>,
}

/// One chapter of an audiobook. Its URI is an episode URI.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Chapter {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default)]
    pub chapter_number: Option<u32>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default, deserialize_with = "lenient_opt_vec")]
    pub images: Option<Vec<Image>>,
}

/// `GET /audiobooks/{id}`: the book with the first page of its chapters.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AudiobookPage {
    #[serde(flatten)]
    pub book: Audiobook,
    #[serde(default)]
    pub chapters: Option<Page<Chapter>>,
}

/// One entry of `GET /me/tracks` (the user's liked songs).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SavedTrack {
    /// RFC 3339 timestamp.
    #[serde(default)]
    pub added_at: Option<String>,
    #[serde(default)]
    pub track: Option<Track>,
}

/// One entry of `GET /me/albums`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SavedAlbum {
    #[serde(default)]
    pub added_at: Option<String>,
    #[serde(default)]
    pub album: Option<Album>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PlayHistory {
    #[serde(default)]
    pub track: Option<Track>,
    /// RFC 3339 timestamp.
    #[serde(default)]
    pub played_at: Option<String>,
    #[serde(default)]
    pub context: Option<Context>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum DeviceType {
    Computer,
    Smartphone,
    Tablet,
    Speaker,
    #[serde(rename = "TV")]
    Tv,
    #[serde(rename = "AVR")]
    Avr,
    #[serde(rename = "STB")]
    Stb,
    AudioDongle,
    GameConsole,
    CastVideo,
    CastAudio,
    Automobile,
    #[default]
    #[serde(other)]
    Unknown,
}

/// A Spotify Connect device.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Device {
    /// `None` for restricted devices that cannot be targeted.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, rename = "type", deserialize_with = "null_default")]
    pub device_type: DeviceType,
    #[serde(default)]
    pub is_active: Option<bool>,
    #[serde(default)]
    pub is_private_session: Option<bool>,
    #[serde(default)]
    pub is_restricted: Option<bool>,
    #[serde(default)]
    pub volume_percent: Option<u32>,
    #[serde(default)]
    pub supports_volume: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DevicesResponse {
    #[serde(default, deserialize_with = "lenient_vec")]
    pub devices: Vec<Device>,
}

/// `GET /me/following?type=artist` envelope.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct FollowedArtistsResponse {
    #[serde(default, deserialize_with = "null_default")]
    pub artists: CursorPage<Artist>,
}
