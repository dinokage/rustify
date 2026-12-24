//! The HTTP client: URL building, bearer injection, the single 401 retry,
//! 429 classification and the quota cooldown.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use reqwest::{Method, StatusCode, header};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sp_core::{EntityKind, SpotifyUri};
use tracing::{debug, warn};
use url::Url;

use crate::error::{
    ApiError, DEFAULT_QUOTA_RETRY_SECS, DEFAULT_RATE_LIMIT_RETRY_SECS, error_message,
    is_quota_exceeded, parse_retry_after,
};
use crate::library::{LIBRARY_MAX_URIS, chunk_uris};
use crate::models::{
    Album, AlbumGroup, Artist, AudiobookPage, CursorPage, Device, DevicesResponse,
    FollowedArtistsResponse, Page, PlayHistory, Playlist, PlaylistEntry, SavedAlbum, SavedTrack,
    SearchResults, ShowPage, SnapshotResponse, Track, User,
};
use crate::token::TokenSource;

/// Production base URL of the Web API.
pub const DEFAULT_BASE_URL: &str = "https://api.spotify.com/v1";
/// Largest `limit` the 2026 search endpoint accepts; larger values are clamped.
pub const SEARCH_MAX_LIMIT: u32 = 10;
/// Maximum number of URIs per playlist add / remove request.
pub const PLAYLIST_ITEMS_MAX_URIS: usize = 100;

const PAGE_MAX_LIMIT: u32 = 50;
const USER_AGENT: &str = concat!("spotify-rust/", env!("CARGO_PKG_VERSION"));
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;
type Query<'a> = &'a [(&'a str, String)];

/// Time window for the `/me/top/{type}` endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TimeRange {
    /// Roughly the last 4 weeks.
    ShortTerm,
    /// Roughly the last 6 months.
    #[default]
    MediumTerm,
    /// Roughly the last year.
    LongTerm,
}

impl TimeRange {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ShortTerm => "short_term",
            Self::MediumTerm => "medium_term",
            Self::LongTerm => "long_term",
        }
    }
}

/// Body of `POST /me/playlists`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct NewPlaylist {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collaborative: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl NewPlaylist {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }
}

/// Body of `PUT /playlists/{id}`; only the `Some` fields are changed.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct PlaylistDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collaborative: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl PlaylistDetails {
    /// Details that only rename the playlist.
    pub fn rename(name: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
            ..Self::default()
        }
    }

    fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.public.is_none()
            && self.collaborative.is_none()
            && self.description.is_none()
    }
}

/// Typed Personal-tier Web API client. Cheap to clone; clones share the
/// connection pool, the token source and the quota cooldown.
pub struct ApiClient<T: TokenSource> {
    http: reqwest::Client,
    base: Url,
    tokens: Arc<T>,
    clock: Clock,
    /// Deadline of the active quota cooldown, if any.
    cooldown: Arc<Mutex<Option<Instant>>>,
    /// Cooldown deadline shared with other processes, if configured.
    shared: Option<Arc<SharedCooldown>>,
}

/// A file holding the quota cooldown deadline (Unix ms) so every process
/// using the same developer app backs off together.
struct SharedCooldown {
    path: std::path::PathBuf,
    /// When the file was last consulted (throttles reads).
    last_read: Mutex<Option<Instant>>,
}

/// Minimum interval between reads of the shared cooldown file.
const SHARED_COOLDOWN_POLL: Duration = Duration::from_secs(5);

impl<T: TokenSource> Clone for ApiClient<T> {
    fn clone(&self) -> Self {
        Self {
            http: self.http.clone(),
            base: self.base.clone(),
            tokens: Arc::clone(&self.tokens),
            clock: Arc::clone(&self.clock),
            cooldown: Arc::clone(&self.cooldown),
            shared: self.shared.clone(),
        }
    }
}

impl<T: TokenSource> std::fmt::Debug for ApiClient<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiClient")
            .field("base", &self.base.as_str())
            .field("quota_cooldown_remaining", &self.quota_cooldown_remaining())
            .finish_non_exhaustive()
    }
}

impl<T: TokenSource> ApiClient<T> {
    /// Creates a client for [`DEFAULT_BASE_URL`] with its own connection pool.
    pub fn new(token_source: T) -> Result<Self, ApiError> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            // Never follow redirects with a bearer token attached.
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Self::with_http_client(token_source, http)
    }

    /// Creates a client on top of an existing `reqwest::Client` (shared pool).
    /// The caller is responsible for timeouts and for disabling redirects.
    pub fn with_http_client(token_source: T, http: reqwest::Client) -> Result<Self, ApiError> {
        Ok(Self {
            http,
            base: parse_base_url(DEFAULT_BASE_URL)?,
            tokens: Arc::new(token_source),
            clock: Arc::new(Instant::now),
            cooldown: Arc::new(Mutex::new(None)),
            shared: None,
        })
    }

    /// Shares the quota cooldown with other processes through `path` (a tiny
    /// file holding the deadline as Unix milliseconds). A lockout one process
    /// runs into then stops the others within a few seconds, instead of each
    /// spending a request to rediscover it. The file is read at most every
    /// 5 s and written only when a lockout starts or is cleared.
    pub fn with_cooldown_file(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.shared = Some(Arc::new(SharedCooldown {
            path: path.into(),
            last_read: Mutex::new(None),
        }));
        self
    }

    /// Overrides the base URL (tests, proxies). Must be `https`, or `http` on a
    /// loopback host, and must not carry credentials, a query or a fragment.
    pub fn with_base_url(mut self, base_url: &str) -> Result<Self, ApiError> {
        self.base = parse_base_url(base_url)?;
        Ok(self)
    }

    /// Replaces the monotonic clock used for the quota cooldown (tests).
    pub fn with_clock(mut self, clock: impl Fn() -> Instant + Send + Sync + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    pub fn base_url(&self) -> &str {
        self.base.as_str()
    }

    /// Time left until requests are attempted again after a
    /// [`ApiError::QuotaExceeded`]; `None` when no cooldown is active.
    pub fn quota_cooldown_remaining(&self) -> Option<Duration> {
        self.import_shared_cooldown();
        let mut cooldown = self.lock_cooldown();
        let deadline = (*cooldown)?;
        let remaining = deadline.saturating_duration_since((self.clock)());
        if remaining.is_zero() {
            *cooldown = None;
            None
        } else {
            Some(remaining)
        }
    }

    /// Ends an active quota cooldown early (e.g. on an explicit user retry).
    pub fn clear_quota_cooldown(&self) {
        *self.lock_cooldown() = None;
        if let Some(shared) = &self.shared
            && let Err(error) = std::fs::remove_file(&shared.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            warn!(%error, "could not remove the shared quota cooldown file");
        }
    }

    // ----------------------------------------------------------------- search

    /// `GET /search`. `types` must be a non-empty subset of track, album,
    /// artist, playlist, show, episode and audiobook. `limit` is clamped to
    /// `1..=SEARCH_MAX_LIMIT`; `best_match=true` is always sent.
    pub async fn search(
        &self,
        query: &str,
        types: &[EntityKind],
        limit: u32,
        offset: u32,
    ) -> Result<SearchResults, ApiError> {
        let query = query.trim();
        if query.is_empty() {
            return Err(ApiError::InvalidRequest("search query is empty".into()));
        }
        let mut kinds: Vec<&'static str> = Vec::with_capacity(types.len());
        for kind in types {
            if matches!(kind, EntityKind::User | EntityKind::Unknown) {
                return Err(ApiError::InvalidRequest(format!(
                    "cannot search for entity type {kind}"
                )));
            }
            if !kinds.contains(&kind.as_str()) {
                kinds.push(kind.as_str());
            }
        }
        if kinds.is_empty() {
            return Err(ApiError::InvalidRequest(
                "at least one search type is required".into(),
            ));
        }
        let params = [
            ("q", query.to_owned()),
            ("type", kinds.join(",")),
            ("limit", limit.clamp(1, SEARCH_MAX_LIMIT).to_string()),
            ("offset", offset.to_string()),
            ("best_match", "true".to_owned()),
        ];
        self.get_json("/search", &params).await
    }

    // ------------------------------------------------------------------- user

    /// `GET /me`.
    pub async fn me(&self) -> Result<User, ApiError> {
        self.get_json("/me", &[]).await
    }

    // -------------------------------------------------------------- playlists

    /// `GET /playlists/{id}` (embeds the first page of `items`).
    pub async fn playlist(&self, playlist: &str) -> Result<Playlist, ApiError> {
        let id = entity_id(EntityKind::Playlist, playlist)?;
        self.get_json(&format!("/playlists/{id}"), &[]).await
    }

    /// `GET /playlists/{id}/items`.
    pub async fn playlist_items(
        &self,
        playlist: &str,
        limit: u32,
        offset: u32,
    ) -> Result<Page<PlaylistEntry>, ApiError> {
        let id = entity_id(EntityKind::Playlist, playlist)?;
        self.get_json(
            &format!("/playlists/{id}/items"),
            &page_params(limit, offset),
        )
        .await
    }

    /// `GET /me/playlists`.
    pub async fn my_playlists(&self, limit: u32, offset: u32) -> Result<Page<Playlist>, ApiError> {
        self.get_json("/me/playlists", &page_params(limit, offset))
            .await
    }

    /// `POST /me/playlists`.
    pub async fn create_playlist(&self, playlist: &NewPlaylist) -> Result<Playlist, ApiError> {
        if playlist.name.trim().is_empty() {
            return Err(ApiError::InvalidRequest("playlist name is empty".into()));
        }
        let body = to_body(playlist)?;
        let bytes = self
            .execute(Method::POST, "/me/playlists", &[], Some(&body))
            .await?;
        decode("POST /me/playlists", &bytes)
    }

    /// `PUT /playlists/{id}`: rename / edit description and visibility.
    pub async fn update_playlist_details(
        &self,
        playlist: &str,
        details: &PlaylistDetails,
    ) -> Result<(), ApiError> {
        let id = entity_id(EntityKind::Playlist, playlist)?;
        if details.is_empty() {
            return Err(ApiError::InvalidRequest(
                "no playlist details to update".into(),
            ));
        }
        let body = to_body(details)?;
        self.execute(Method::PUT, &format!("/playlists/{id}"), &[], Some(&body))
            .await?;
        Ok(())
    }

    /// `POST /playlists/{id}/items`. More than [`PLAYLIST_ITEMS_MAX_URIS`] URIs
    /// are sent as several requests (insert positions advance accordingly).
    /// Returns the snapshot of the last request; an empty slice sends nothing.
    pub async fn add_playlist_items(
        &self,
        playlist: &str,
        uris: &[SpotifyUri],
        position: Option<u32>,
    ) -> Result<SnapshotResponse, ApiError> {
        let id = entity_id(EntityKind::Playlist, playlist)?;
        let path = format!("/playlists/{id}/items");
        let mut snapshot = SnapshotResponse::default();
        let mut position = position;
        for chunk in chunk_uris(uris, PLAYLIST_ITEMS_MAX_URIS) {
            let mut body = json!({ "uris": uri_strings(chunk) });
            if let Some(at) = position {
                body["position"] = json!(at);
                position = Some(at.saturating_add(u32::try_from(chunk.len()).unwrap_or(u32::MAX)));
            }
            let bytes = self.execute(Method::POST, &path, &[], Some(&body)).await?;
            snapshot = decode_snapshot("POST /playlists/{id}/items", &bytes)?;
        }
        Ok(snapshot)
    }

    /// `DELETE /playlists/{id}/items`: removes every occurrence of the URIs.
    /// `snapshot_id` pins the first request to a known playlist version; later
    /// chunks use the snapshot returned by the previous one.
    pub async fn remove_playlist_items(
        &self,
        playlist: &str,
        uris: &[SpotifyUri],
        snapshot_id: Option<&str>,
    ) -> Result<SnapshotResponse, ApiError> {
        let id = entity_id(EntityKind::Playlist, playlist)?;
        let path = format!("/playlists/{id}/items");
        let mut snapshot = SnapshotResponse {
            snapshot_id: snapshot_id.map(str::to_owned),
        };
        for chunk in chunk_uris(uris, PLAYLIST_ITEMS_MAX_URIS) {
            let items: Vec<Value> = chunk
                .iter()
                .map(|uri| json!({ "uri": uri.to_string() }))
                .collect();
            let mut body = json!({ "items": items });
            if let Some(pinned) = &snapshot.snapshot_id {
                body["snapshot_id"] = json!(pinned);
            }
            let bytes = self
                .execute(Method::DELETE, &path, &[], Some(&body))
                .await?;
            snapshot = decode_snapshot("DELETE /playlists/{id}/items", &bytes)?;
        }
        Ok(snapshot)
    }

    /// `PUT /playlists/{id}/items`: moves `range_length` entries (default 1)
    /// starting at `range_start` so they sit before index `insert_before`.
    pub async fn reorder_playlist_items(
        &self,
        playlist: &str,
        range_start: u32,
        insert_before: u32,
        range_length: Option<u32>,
        snapshot_id: Option<&str>,
    ) -> Result<SnapshotResponse, ApiError> {
        let id = entity_id(EntityKind::Playlist, playlist)?;
        let mut body = json!({ "range_start": range_start, "insert_before": insert_before });
        if let Some(length) = range_length {
            if length == 0 {
                return Err(ApiError::InvalidRequest(
                    "range_length must be at least 1".into(),
                ));
            }
            body["range_length"] = json!(length);
        }
        if let Some(pinned) = snapshot_id {
            body["snapshot_id"] = json!(pinned);
        }
        let bytes = self
            .execute(
                Method::PUT,
                &format!("/playlists/{id}/items"),
                &[],
                Some(&body),
            )
            .await?;
        decode_snapshot("PUT /playlists/{id}/items", &bytes)
    }

    // ---------------------------------------------------------------- library

    /// `PUT /me/library`: saves the URIs, [`LIBRARY_MAX_URIS`] per request.
    /// A failure mid-way leaves earlier chunks saved.
    pub async fn library_save(&self, uris: &[SpotifyUri]) -> Result<(), ApiError> {
        self.library_mutation(Method::PUT, uris).await
    }

    /// `DELETE /me/library`: removes the URIs, [`LIBRARY_MAX_URIS`] per request.
    pub async fn library_remove(&self, uris: &[SpotifyUri]) -> Result<(), ApiError> {
        self.library_mutation(Method::DELETE, uris).await
    }

    /// `GET /me/tracks`: the user's liked songs, newest first. (Reading is
    /// still per type; only saving, removing and `contains` moved to
    /// `/me/library`. Verified live 2026-12-23.)
    pub async fn saved_tracks(
        &self,
        limit: u32,
        offset: u32,
    ) -> Result<Page<SavedTrack>, ApiError> {
        self.get_json("/me/tracks", &page_params(limit, offset))
            .await
    }

    /// `GET /me/albums`: the user's saved albums, newest first.
    pub async fn saved_albums(
        &self,
        limit: u32,
        offset: u32,
    ) -> Result<Page<SavedAlbum>, ApiError> {
        self.get_json("/me/albums", &page_params(limit, offset))
            .await
    }

    /// `GET /me/library/contains`: one flag per input URI, in input order.
    pub async fn library_contains(&self, uris: &[SpotifyUri]) -> Result<Vec<bool>, ApiError> {
        let mut saved = Vec::with_capacity(uris.len());
        for chunk in chunk_uris(uris, LIBRARY_MAX_URIS) {
            let flags: Vec<bool> = self
                .get_json("/me/library/contains", &[("uris", joined_uris(chunk))])
                .await?;
            if flags.len() != chunk.len() {
                return Err(ApiError::UnexpectedResponse(format!(
                    "library contains returned {} flags for {} URIs",
                    flags.len(),
                    chunk.len()
                )));
            }
            saved.extend(flags);
        }
        Ok(saved)
    }

    async fn library_mutation(&self, method: Method, uris: &[SpotifyUri]) -> Result<(), ApiError> {
        for chunk in chunk_uris(uris, LIBRARY_MAX_URIS) {
            self.execute(
                method.clone(),
                "/me/library",
                &[("uris", joined_uris(chunk))],
                None,
            )
            .await?;
        }
        Ok(())
    }

    // ---------------------------------------------------------------- catalog

    /// `GET /albums/{id}`.
    pub async fn album(&self, album: &str) -> Result<Album, ApiError> {
        let id = entity_id(EntityKind::Album, album)?;
        self.get_json(&format!("/albums/{id}"), &[]).await
    }

    /// `GET /artists/{id}`.
    pub async fn artist(&self, artist: &str) -> Result<Artist, ApiError> {
        let id = entity_id(EntityKind::Artist, artist)?;
        self.get_json(&format!("/artists/{id}"), &[]).await
    }

    /// `GET /artists/{id}/albums`. An empty `include_groups` returns every
    /// group; each result carries its `album_group`.
    pub async fn artist_albums(
        &self,
        artist: &str,
        include_groups: &[AlbumGroup],
        limit: u32,
        offset: u32,
    ) -> Result<Page<Album>, ApiError> {
        let id = entity_id(EntityKind::Artist, artist)?;
        let mut params = page_params(limit, offset).to_vec();
        let mut groups: Vec<&'static str> = Vec::new();
        for group in include_groups {
            let name = group.as_str().ok_or_else(|| {
                ApiError::InvalidRequest("cannot filter by an unknown album group".into())
            })?;
            if !groups.contains(&name) {
                groups.push(name);
            }
        }
        if !groups.is_empty() {
            params.push(("include_groups", groups.join(",")));
        }
        self.get_json(&format!("/artists/{id}/albums"), &params)
            .await
    }

    /// `GET /audiobooks/{id}` (embeds the first page of `chapters`).
    pub async fn audiobook(&self, book: &str) -> Result<AudiobookPage, ApiError> {
        let id = entity_id(EntityKind::Audiobook, book)?;
        self.get_json(&format!("/audiobooks/{id}"), &[]).await
    }

    /// `GET /shows/{id}` (embeds the first page of `episodes`).
    pub async fn show(&self, show: &str) -> Result<ShowPage, ApiError> {
        let id = entity_id(EntityKind::Show, show)?;
        self.get_json(&format!("/shows/{id}"), &[]).await
    }

    /// `GET /tracks/{id}`.
    pub async fn track(&self, track: &str) -> Result<Track, ApiError> {
        let id = entity_id(EntityKind::Track, track)?;
        self.get_json(&format!("/tracks/{id}"), &[]).await
    }

    // ------------------------------------------------------- personalisation

    /// `GET /me/player/recently-played` (most recent first).
    pub async fn recently_played(&self, limit: u32) -> Result<CursorPage<PlayHistory>, ApiError> {
        self.get_json(
            "/me/player/recently-played",
            &[("limit", clamp_limit(limit))],
        )
        .await
    }

    /// `GET /me/top/tracks`.
    pub async fn top_tracks(
        &self,
        time_range: TimeRange,
        limit: u32,
        offset: u32,
    ) -> Result<Page<Track>, ApiError> {
        self.get_json("/me/top/tracks", &top_params(time_range, limit, offset))
            .await
    }

    /// `GET /me/top/artists`.
    pub async fn top_artists(
        &self,
        time_range: TimeRange,
        limit: u32,
        offset: u32,
    ) -> Result<Page<Artist>, ApiError> {
        self.get_json("/me/top/artists", &top_params(time_range, limit, offset))
            .await
    }

    /// `GET /me/following?type=artist`. Pass the previous page's
    /// [`CursorPage::after`] to continue.
    pub async fn followed_artists(
        &self,
        limit: u32,
        after: Option<&str>,
    ) -> Result<CursorPage<Artist>, ApiError> {
        let mut params = vec![("type", "artist".to_owned()), ("limit", clamp_limit(limit))];
        if let Some(cursor) = after {
            params.push(("after", cursor.to_owned()));
        }
        let envelope: FollowedArtistsResponse = self.get_json("/me/following", &params).await?;
        Ok(envelope.artists)
    }

    // ---------------------------------------------------------------- connect

    /// `GET /me/player/devices`: one-shot Spotify Connect device discovery.
    pub async fn devices(&self) -> Result<Vec<Device>, ApiError> {
        let response: DevicesResponse = self.get_json("/me/player/devices", &[]).await?;
        Ok(response.devices)
    }

    /// `PUT /me/player`: transfers playback to `device_id`; `play` starts
    /// playback there even if it was paused.
    pub async fn transfer_playback(&self, device_id: &str, play: bool) -> Result<(), ApiError> {
        let device_id = device_id.trim();
        if device_id.is_empty() {
            return Err(ApiError::InvalidRequest("device id is empty".into()));
        }
        let body = json!({ "device_ids": [device_id], "play": play });
        self.execute(Method::PUT, "/me/player", &[], Some(&body))
            .await?;
        Ok(())
    }

    // -------------------------------------------------------------------- raw

    /// Authenticated `GET` of an arbitrary Web API path, returning raw JSON
    /// (for recording fixtures). Accepts `"/me"` or `"me/playlists?limit=5"`.
    /// Absolute URLs, other hosts and paths escaping the API root are rejected
    /// before any token is fetched, so a token can never be sent elsewhere.
    pub async fn raw_get(&self, path_and_query: &str) -> Result<Value, ApiError> {
        let url = raw_url(&self.base, path_and_query)?;
        let bytes = self.execute_url(Method::GET, url, None).await?;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        decode("raw GET", &bytes)
    }

    // -------------------------------------------------------------- internals

    async fn get_json<D: DeserializeOwned>(
        &self,
        path: &str,
        query: Query<'_>,
    ) -> Result<D, ApiError> {
        let bytes = self.execute(Method::GET, path, query, None).await?;
        decode(&format!("GET {path}"), &bytes)
    }

    async fn execute(
        &self,
        method: Method,
        path: &str,
        query: Query<'_>,
        body: Option<&Value>,
    ) -> Result<Vec<u8>, ApiError> {
        let url = endpoint_url(&self.base, path, query);
        self.execute_url(method, url, body).await
    }

    /// Sends one request: cooldown gate, bearer injection, one retry after a
    /// forced refresh on `401`, then status mapping.
    async fn execute_url(
        &self,
        method: Method,
        url: Url,
        body: Option<&Value>,
    ) -> Result<Vec<u8>, ApiError> {
        if let Some(remaining) = self.quota_cooldown_remaining() {
            debug!(path = url.path(), "request skipped: quota cooldown active");
            return Err(ApiError::QuotaExceeded {
                retry_after_secs: ceil_secs(remaining),
            });
        }

        let token = self.tokens.access_token().await?;
        let mut response = self.send(&method, &url, body, &token).await?;
        if response.status() == StatusCode::UNAUTHORIZED {
            debug!(
                path = url.path(),
                "401 from the Web API; forcing a token refresh and retrying once"
            );
            let token = self.tokens.force_refresh().await?;
            response = self.send(&method, &url, body, &token).await?;
        }

        let status = response.status();
        debug!(method = %method, path = url.path(), status = status.as_u16(), "web api response");
        if status.is_success() {
            return Ok(response.bytes().await?.to_vec());
        }

        let retry_after = parse_retry_after(
            response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok()),
        );
        // Response headers carry no credentials except cookies, which are skipped.
        let headers: Vec<String> = response
            .headers()
            .iter()
            .filter(|(name, _)| *name != header::SET_COOKIE)
            .map(|(name, value)| format!("{name}: {}", value.to_str().unwrap_or("<binary>")))
            .collect();
        // The status alone is enough to classify; a broken error body is not fatal.
        let body = response
            .bytes()
            .await
            .map(|bytes| bytes.to_vec())
            .unwrap_or_default();
        debug!(
            status = status.as_u16(),
            headers = ?headers,
            body = %String::from_utf8_lossy(&body[..body.len().min(2048)]),
            "web api error response"
        );
        Err(match status.as_u16() {
            429 if is_quota_exceeded(&body) => {
                let retry_after_secs = retry_after.unwrap_or(DEFAULT_QUOTA_RETRY_SECS);
                warn!(
                    retry_after_secs,
                    "Spotify API quota exceeded; pausing Web API requests"
                );
                self.trip_cooldown(retry_after_secs);
                ApiError::QuotaExceeded { retry_after_secs }
            }
            429 => ApiError::RateLimited {
                retry_after_secs: retry_after.unwrap_or(DEFAULT_RATE_LIMIT_RETRY_SECS),
            },
            401 => ApiError::Unauthorized,
            403 => ApiError::Forbidden {
                message: error_message(&body),
            },
            404 => ApiError::NotFound,
            code => ApiError::Status {
                status: code,
                message: error_message(&body),
            },
        })
    }

    async fn send(
        &self,
        method: &Method,
        url: &Url,
        body: Option<&Value>,
        token: &str,
    ) -> Result<reqwest::Response, ApiError> {
        let mut request = self
            .http
            .request(method.clone(), url.clone())
            .bearer_auth(token)
            .header(header::USER_AGENT, USER_AGENT)
            .header(header::ACCEPT, "application/json");
        request = match body {
            Some(json) => request.json(json),
            // Bodiless PUT / POST / DELETE must still declare `Content-Length: 0`.
            None if *method != Method::GET => request.header(header::CONTENT_LENGTH, "0"),
            None => request,
        };
        Ok(request.send().await?)
    }

    fn trip_cooldown(&self, retry_after_secs: u64) {
        let now = (self.clock)();
        let deadline = now
            .checked_add(Duration::from_secs(retry_after_secs))
            .unwrap_or(now);
        let mut cooldown = self.lock_cooldown();
        // Never shorten a cooldown that is already running.
        if cooldown.is_none_or(|current| deadline > current) {
            *cooldown = Some(deadline);
        }
        drop(cooldown);
        if let Some(shared) = &self.shared {
            let deadline_ms =
                sp_core::now_unix_ms().saturating_add(retry_after_secs.saturating_mul(1000));
            let written = shared
                .path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&shared.path, deadline_ms.to_string()));
            if let Err(error) = written {
                warn!(%error, "could not write the shared quota cooldown file");
            }
        }
    }

    /// Adopts a cooldown another process recorded, if it ends later than ours.
    fn import_shared_cooldown(&self) {
        let Some(shared) = &self.shared else {
            return;
        };
        let now = (self.clock)();
        {
            let mut last_read = shared
                .last_read
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if last_read.is_some_and(|at| now.saturating_duration_since(at) < SHARED_COOLDOWN_POLL)
            {
                return;
            }
            *last_read = Some(now);
        }
        let Some(deadline_ms) = std::fs::read_to_string(&shared.path)
            .ok()
            .and_then(|text| text.trim().parse::<u64>().ok())
        else {
            return;
        };
        let remaining_ms = deadline_ms.saturating_sub(sp_core::now_unix_ms());
        if remaining_ms == 0 {
            return;
        }
        let Some(deadline) = now.checked_add(Duration::from_millis(remaining_ms)) else {
            return;
        };
        let mut cooldown = self.lock_cooldown();
        if cooldown.is_none_or(|current| deadline > current) {
            debug!(
                remaining_ms,
                "adopting a quota cooldown recorded by another process"
            );
            *cooldown = Some(deadline);
        }
    }

    fn lock_cooldown(&self) -> MutexGuard<'_, Option<Instant>> {
        // The guarded value is a plain `Option<Instant>`; a poisoned lock is still usable.
        self.cooldown
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

fn parse_base_url(input: &str) -> Result<Url, ApiError> {
    let invalid = |why: &str| ApiError::InvalidRequest(format!("invalid base URL: {why}"));
    let mut url = Url::parse(input.trim()).map_err(|e| invalid(&e.to_string()))?;
    let loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        None => return Err(invalid("missing host")),
    };
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        "http" => return Err(invalid("plain http is only allowed for loopback hosts")),
        _ => return Err(invalid("scheme must be https")),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("credentials are not allowed"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid("query and fragment are not allowed"));
    }
    let trimmed = url.path().trim_end_matches('/').to_owned();
    url.set_path(&trimmed);
    Ok(url)
}

/// `base` + `path` (+ form-encoded query). Only called with paths built from
/// constants and validated ids.
fn endpoint_url(base: &Url, path: &str, query: Query<'_>) -> Url {
    let mut url = base.clone();
    url.set_path(&format!(
        "{}/{}",
        base.path().trim_end_matches('/'),
        path.trim_start_matches('/')
    ));
    if !query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in query {
            pairs.append_pair(key, value);
        }
    }
    url
}

/// Resolves user input for [`ApiClient::raw_get`] against the base URL,
/// rejecting anything that is not a plain relative API path.
fn raw_url(base: &Url, input: &str) -> Result<Url, ApiError> {
    let reject = |why: &str| ApiError::InvalidRequest(format!("raw path rejected: {why}"));
    let input = input.trim();
    if input.is_empty() {
        return Err(reject("empty path"));
    }
    if input
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return Err(reject(
            "whitespace, control characters and backslashes are not allowed",
        ));
    }
    if input.contains('#') {
        return Err(reject("fragments are not allowed"));
    }
    let (path, query) = match input.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (input, None),
    };
    if path.starts_with("//") || path.contains("://") || path.contains(':') || path.contains('@') {
        return Err(reject(
            "absolute URLs and other hosts are not allowed; pass a path such as /me/playlists",
        ));
    }
    let path = path.trim_start_matches('/');
    if path.is_empty() {
        return Err(reject("empty path"));
    }
    if path.split('/').any(|segment| {
        let decoded = segment.to_ascii_lowercase().replace("%2e", ".");
        decoded == "." || decoded == ".."
    }) {
        return Err(reject("dot segments are not allowed"));
    }

    let prefix = format!("{}/", base.path().trim_end_matches('/'));
    let mut url = base.clone();
    url.set_path(&format!("{prefix}{path}"));
    url.set_query(query.filter(|q| !q.is_empty()));
    // Belt and braces: whatever the parser normalised, the target must still
    // be the configured origin and live under the API root.
    if url.origin() != base.origin()
        || !url.path().starts_with(&prefix)
        || url.path().len() <= prefix.len()
    {
        return Err(reject("path escapes the API root"));
    }
    Ok(url)
}

/// Accepts a bare id, a `spotify:<kind>:<id>` URI or an open.spotify.com link
/// and returns the validated id, which is safe to place in a URL path.
fn entity_id(kind: EntityKind, input: &str) -> Result<String, ApiError> {
    let input = input.trim();
    let parsed = if input.contains(':') || input.contains('/') {
        input.parse::<SpotifyUri>()
    } else {
        SpotifyUri::new(kind, input)
    };
    let uri = parsed.map_err(|e| ApiError::InvalidRequest(e.to_string()))?;
    if uri.kind() != kind {
        return Err(ApiError::InvalidRequest(format!(
            "expected a {kind} id or URI, got a {} URI",
            uri.kind()
        )));
    }
    if uri.id().bytes().all(|b| b == b'.') {
        return Err(ApiError::InvalidRequest(format!("invalid {kind} id")));
    }
    Ok(uri.id().to_owned())
}

fn clamp_limit(limit: u32) -> String {
    limit.clamp(1, PAGE_MAX_LIMIT).to_string()
}

fn page_params(limit: u32, offset: u32) -> [(&'static str, String); 2] {
    [
        ("limit", clamp_limit(limit)),
        ("offset", offset.to_string()),
    ]
}

fn top_params(time_range: TimeRange, limit: u32, offset: u32) -> [(&'static str, String); 3] {
    [
        ("time_range", time_range.as_str().to_owned()),
        ("limit", clamp_limit(limit)),
        ("offset", offset.to_string()),
    ]
}

fn uri_strings(uris: &[SpotifyUri]) -> Vec<String> {
    uris.iter().map(SpotifyUri::to_string).collect()
}

fn joined_uris(uris: &[SpotifyUri]) -> String {
    uri_strings(uris).join(",")
}

fn ceil_secs(duration: Duration) -> u64 {
    let secs = duration.as_secs();
    if duration.subsec_nanos() > 0 {
        secs.saturating_add(1)
    } else {
        secs.max(1)
    }
}

fn to_body<S: Serialize>(value: &S) -> Result<Value, ApiError> {
    serde_json::to_value(value)
        .map_err(|e| ApiError::InvalidRequest(format!("request body could not be encoded: {e}")))
}

fn decode<D: DeserializeOwned>(context: &str, bytes: &[u8]) -> Result<D, ApiError> {
    serde_json::from_slice(bytes).map_err(|source| ApiError::Decode {
        context: context.to_owned(),
        source,
    })
}

/// Playlist mutations normally answer `{"snapshot_id": ".."}`; an empty body
/// is tolerated and yields no snapshot.
fn decode_snapshot(context: &str, bytes: &[u8]) -> Result<SnapshotResponse, ApiError> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(SnapshotResponse::default());
    }
    decode(context, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        parse_base_url(DEFAULT_BASE_URL).unwrap()
    }

    #[test]
    fn default_base_is_the_spotify_api() {
        assert_eq!(base().as_str(), "https://api.spotify.com/v1");
    }

    #[test]
    fn base_url_validation() {
        assert_eq!(
            parse_base_url("https://api.spotify.com/v1/")
                .unwrap()
                .as_str(),
            "https://api.spotify.com/v1"
        );
        assert_eq!(
            parse_base_url("http://127.0.0.1:4010").unwrap().as_str(),
            "http://127.0.0.1:4010/"
        );
        assert!(parse_base_url("http://[::1]:4010/v1").is_ok());
        assert!(parse_base_url("http://localhost:4010").is_ok());
        for bad in [
            "http://api.spotify.com/v1",
            "ftp://127.0.0.1/",
            "https://user:pw@api.spotify.com/v1",
            "https://api.spotify.com/v1?x=1",
            "https://api.spotify.com/v1#frag",
            "not a url",
            "/v1",
        ] {
            assert!(
                matches!(parse_base_url(bad), Err(ApiError::InvalidRequest(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn endpoint_urls_are_joined_and_encoded() {
        let url = endpoint_url(
            &base(),
            "/search",
            &[
                ("q", "daft punk & co".into()),
                ("type", "track,album".into()),
            ],
        );
        assert_eq!(
            url.as_str(),
            "https://api.spotify.com/v1/search?q=daft+punk+%26+co&type=track%2Calbum"
        );
        assert_eq!(
            endpoint_url(&base(), "me", &[]).as_str(),
            "https://api.spotify.com/v1/me"
        );
        let local = parse_base_url("http://127.0.0.1:9").unwrap();
        assert_eq!(
            endpoint_url(&local, "/me/playlists", &[]).as_str(),
            "http://127.0.0.1:9/me/playlists"
        );
    }

    #[test]
    fn raw_url_accepts_relative_paths() {
        assert_eq!(
            raw_url(&base(), "/me").unwrap().as_str(),
            "https://api.spotify.com/v1/me"
        );
        assert_eq!(
            raw_url(&base(), "me/playlists?limit=5").unwrap().as_str(),
            "https://api.spotify.com/v1/me/playlists?limit=5"
        );
        assert_eq!(
            raw_url(&base(), " /search?q=a%20b&type=track ")
                .unwrap()
                .as_str(),
            "https://api.spotify.com/v1/search?q=a%20b&type=track"
        );
        // A URL inside the query string is data, not a destination.
        let url = raw_url(&base(), "/search?q=https://evil.example/&type=track").unwrap();
        assert_eq!(url.host_str(), Some("api.spotify.com"));
        assert_eq!(url.path(), "/v1/search");
    }

    #[test]
    fn raw_url_rejects_absolute_urls_and_escapes() {
        for bad in [
            "https://api.spotify.com/v1/me",
            "http://evil.example/v1/me",
            "HTTPS://EVIL.EXAMPLE/me",
            "//evil.example/me",
            "///evil.example/me",
            "evil.example:443/me",
            "user@evil.example/me",
            "/me@evil.example",
            "\\\\evil.example\\me",
            "/\\evil.example/me",
            "/../../etc/passwd",
            "/me/../../v2/secret",
            "/%2e%2e/%2E%2E/token",
            "/./me",
            "/me#fragment",
            "/me playlists",
            "/me\n/playlists",
            "",
            "   ",
            "/",
            "?limit=5",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ] {
            assert!(
                matches!(raw_url(&base(), bad), Err(ApiError::InvalidRequest(_))),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn entity_ids_accept_ids_uris_and_links() {
        assert_eq!(entity_id(EntityKind::Track, "abc123").unwrap(), "abc123");
        assert_eq!(
            entity_id(EntityKind::Track, " spotify:track:abc123 ").unwrap(),
            "abc123"
        );
        assert_eq!(
            entity_id(
                EntityKind::Album,
                "https://open.spotify.com/album/xyz789?si=1"
            )
            .unwrap(),
            "xyz789"
        );
        for (kind, bad) in [
            (EntityKind::Track, "spotify:album:abc123"),
            (EntityKind::Track, ""),
            (EntityKind::Track, ".."),
            (EntityKind::Track, "."),
            (EntityKind::Track, "abc/def"),
            (EntityKind::Track, "abc?x=1"),
            (EntityKind::Playlist, "a b"),
            (EntityKind::Playlist, "https://evil.example/playlist/abc"),
        ] {
            assert!(
                matches!(entity_id(kind, bad), Err(ApiError::InvalidRequest(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn limits_and_durations() {
        assert_eq!(clamp_limit(0), "1");
        assert_eq!(clamp_limit(20), "20");
        assert_eq!(clamp_limit(500), "50");
        assert_eq!(ceil_secs(Duration::from_millis(1)), 1);
        assert_eq!(ceil_secs(Duration::from_secs(30)), 30);
        assert_eq!(ceil_secs(Duration::from_millis(30_001)), 31);
    }

    #[test]
    fn snapshot_decoding_tolerates_empty_bodies() {
        assert_eq!(
            decode_snapshot("x", b"").unwrap(),
            SnapshotResponse::default()
        );
        assert_eq!(
            decode_snapshot("x", b" \n").unwrap(),
            SnapshotResponse::default()
        );
        assert_eq!(
            decode_snapshot("x", br#"{"snapshot_id":"snap-1"}"#)
                .unwrap()
                .snapshot_id
                .as_deref(),
            Some("snap-1")
        );
        assert!(matches!(
            decode_snapshot("x", b"<html>"),
            Err(ApiError::Decode { .. })
        ));
    }

    #[test]
    fn request_bodies_skip_unset_fields() {
        assert_eq!(
            to_body(&NewPlaylist::new("Mix")).unwrap(),
            json!({ "name": "Mix" })
        );
        assert_eq!(
            to_body(&PlaylistDetails::rename("New")).unwrap(),
            json!({ "name": "New" })
        );
        let details = PlaylistDetails {
            public: Some(false),
            description: Some("d".into()),
            ..Default::default()
        };
        assert_eq!(
            to_body(&details).unwrap(),
            json!({ "public": false, "description": "d" })
        );
        assert!(PlaylistDetails::default().is_empty());
    }
}
