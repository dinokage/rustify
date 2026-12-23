//! Serves the core's [`ApiRequest`]s: runs each one as its own task against
//! the [`ApiClient`] and answers with flattened `sp-core` models, so the core
//! and the frontends never see Web API JSON shapes or [`ApiError`].

use sp_core::{
    ApiData, ApiFailure, ApiRequest, ApiRequestKind, ApiResponse, AuthState, Collection,
    ConnectDevice, EntityKind, LIKED_SONGS_URI, MediaItem, SearchResults, SpotifyUri,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::client::ApiClient;
use crate::error::ApiError;
use crate::models::{Album, Artist, Page, PlayableItem, Playlist, PlaylistEntry, Track};
use crate::token::{TokenError, TokenSource};

const BUFFER: usize = 32;
const TRANSFER_SETTLE: std::time::Duration = std::time::Duration::from_millis(700);
const PAGE: u32 = 50;
/// Upper bound on the playlists fetched for the sidebar (4 requests).
const MAX_PLAYLISTS: usize = 200;
const SEARCH_KINDS: [EntityKind; 4] = [
    EntityKind::Track,
    EntityKind::Album,
    EntityKind::Artist,
    EntityKind::Playlist,
];

/// Channel ends to hand to `CoreActor::with_api`. Dropping the request sender
/// stops the backend.
#[derive(Debug)]
pub struct ApiBackend {
    pub requests: mpsc::Sender<ApiRequest>,
    pub responses: mpsc::Receiver<ApiResponse>,
    pub task: JoinHandle<()>,
}

/// Starts the backend on the current Tokio runtime.
pub fn spawn<T: TokenSource + 'static>(client: ApiClient<T>) -> ApiBackend {
    let (requests, mut inbox) = mpsc::channel::<ApiRequest>(BUFFER);
    let (outbox, responses) = mpsc::channel(BUFFER);
    let task = tokio::spawn(async move {
        while let Some(request) = inbox.recv().await {
            let client = client.clone();
            let outbox = outbox.clone();
            tokio::spawn(async move {
                let result = serve(&client, request.kind).await;
                let _ = outbox
                    .send(ApiResponse {
                        id: request.id,
                        result,
                    })
                    .await;
            });
        }
    });
    ApiBackend {
        requests,
        responses,
        task,
    }
}

/// Answers one request. Public so that a frontend's wiring can put a cache or
/// another data source in front of the Web API.
pub async fn serve<T: TokenSource>(
    client: &ApiClient<T>,
    kind: ApiRequestKind,
) -> Result<ApiData, ApiFailure> {
    fetch(client, kind).await.map_err(|error| {
        tracing::debug!(%error, "web api request failed");
        failure(&error)
    })
}

async fn fetch<T: TokenSource>(
    client: &ApiClient<T>,
    kind: ApiRequestKind,
) -> Result<ApiData, ApiError> {
    match kind {
        ApiRequestKind::Search { query } => {
            let found = client
                .search(&query, &SEARCH_KINDS, crate::SEARCH_MAX_LIMIT, 0)
                .await?;
            Ok(ApiData::Search(SearchResults {
                tracks: items(found.tracks, track_item),
                albums: items(found.albums, album_item),
                artists: items(found.artists, artist_item),
                playlists: items(found.playlists, playlist_item),
            }))
        }
        ApiRequestKind::Playlists => {
            let mut playlists = Vec::new();
            let mut offset = Some(0);
            while let Some(at) = offset
                && playlists.len() < MAX_PLAYLISTS
            {
                let page = client.my_playlists(PAGE, at).await?;
                offset = page.next_offset();
                playlists.extend(page.items.iter().filter_map(playlist_item));
            }
            Ok(ApiData::Playlists(playlists))
        }
        ApiRequestKind::SavedAlbums => {
            let mut albums = Vec::new();
            let mut offset = Some(0);
            while let Some(at) = offset
                && albums.len() < MAX_PLAYLISTS
            {
                let page = client.saved_albums(PAGE, at).await?;
                offset = page.next_offset();
                albums.extend(
                    page.items
                        .iter()
                        .filter_map(|saved| album_item(saved.album.as_ref()?)),
                );
            }
            Ok(ApiData::SavedAlbums(albums))
        }
        ApiRequestKind::FollowedArtists => {
            let mut artists = Vec::new();
            let mut after: Option<String> = None;
            loop {
                let page = client.followed_artists(PAGE, after.as_deref()).await?;
                artists.extend(page.items.iter().filter_map(artist_item));
                after = page.after().map(str::to_owned);
                if after.is_none() || artists.len() >= MAX_PLAYLISTS {
                    break;
                }
            }
            Ok(ApiData::FollowedArtists(artists))
        }
        ApiRequestKind::LikedSongs { offset } => {
            let page = client.saved_tracks(PAGE, offset).await?;
            Ok(ApiData::Collection(Collection {
                uri: LIKED_SONGS_URI.to_string(),
                kind: EntityKind::Playlist,
                name: "Liked Songs".to_string(),
                total: page.total,
                next_offset: page.next_offset(),
                items: page
                    .items
                    .iter()
                    .filter_map(|saved| track_item(saved.track.as_ref()?))
                    .collect(),
                ..Collection::default()
            }))
        }
        ApiRequestKind::Lyrics { .. } => Err(ApiError::InvalidRequest(
            "lyrics do not come from the Web API".into(),
        )),
        ApiRequestKind::Devices => devices(client).await,
        ApiRequestKind::Transfer { device_id, play } => {
            client.transfer_playback(&device_id, play).await?;
            // Spotify needs a moment before the device list shows the move.
            tokio::time::sleep(TRANSFER_SETTLE).await;
            devices(client).await
        }
        ApiRequestKind::Collection { uri, offset } => collection(client, &uri, offset)
            .await
            .map(ApiData::Collection),
    }
}

async fn devices<T: TokenSource>(client: &ApiClient<T>) -> Result<ApiData, ApiError> {
    let devices = client.devices().await?;
    Ok(ApiData::Devices(
        devices
            .into_iter()
            .map(|device| ConnectDevice {
                id: device.id,
                name: device.name,
                kind: format!("{:?}", device.device_type),
                is_active: device.is_active == Some(true),
                volume: device.volume_percent.and_then(|v| u8::try_from(v).ok()),
            })
            .collect(),
    ))
}

async fn collection<T: TokenSource>(
    client: &ApiClient<T>,
    uri: &str,
    offset: u32,
) -> Result<Collection, ApiError> {
    let kind = uri
        .parse::<SpotifyUri>()
        .map(|parsed| parsed.kind())
        .map_err(|error| ApiError::InvalidRequest(error.to_string()))?;
    let mut out = Collection {
        uri: uri.to_string(),
        kind,
        ..Collection::default()
    };
    match kind {
        EntityKind::Playlist => {
            let mut page = None;
            if offset == 0 {
                let playlist = client.playlist(uri).await?;
                out.name = playlist.name.clone();
                out.detail = owner_name(&playlist);
                // The playlist object embeds its first page; use it when it
                // is really there.
                page = playlist
                    .items
                    .filter(|p| !p.items.is_empty() || p.total == Some(0));
            }
            let page = match page {
                Some(page) => page,
                None => client.playlist_items(uri, PAGE, offset).await?,
            };
            out.total = page.total;
            out.next_offset = page.next_offset();
            out.items = page.items.iter().filter_map(entry_item).collect();
        }
        EntityKind::Album => {
            let album = client.album(uri).await?;
            out.name = album.name.clone();
            out.detail = album_detail(&album);
            if let Some(tracks) = &album.tracks {
                out.total = tracks.total.or(album.total_tracks);
                out.items = tracks.items.iter().filter_map(track_item).collect();
            }
        }
        EntityKind::Artist => {
            if offset == 0 {
                out.name = client.artist(uri).await?.name;
            }
            let albums = client.artist_albums(uri, &[], PAGE, offset).await?;
            out.total = albums.total;
            out.next_offset = albums.next_offset();
            out.items = albums.items.iter().filter_map(album_item).collect();
        }
        other => {
            return Err(ApiError::InvalidRequest(format!(
                "a {} has no contents to list",
                other.as_str()
            )));
        }
    }
    Ok(out)
}

fn items<T>(page: Option<Page<T>>, convert: fn(&T) -> Option<MediaItem>) -> Vec<MediaItem> {
    page.map(|p| p.items.iter().filter_map(convert).collect())
        .unwrap_or_default()
}

fn names(artists: &[Artist]) -> String {
    artists
        .iter()
        .map(|a| a.name.as_str())
        .filter(|n| !n.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

fn track_item(track: &Track) -> Option<MediaItem> {
    Some(MediaItem {
        uri: track.uri.clone()?,
        kind: EntityKind::Track,
        name: track.name.clone(),
        detail: track.artist_line(),
        album: track
            .album
            .as_ref()
            .map(|a| a.name.clone())
            .filter(|n| !n.is_empty()),
        duration_ms: track.duration_ms,
    })
}

/// Artists, then the release year when it is known.
fn album_detail(album: &Album) -> String {
    let artists = names(&album.artists);
    match album.release_date.as_deref().and_then(|d| d.get(..4)) {
        Some(year) if artists.is_empty() => year.to_string(),
        Some(year) => format!("{artists} · {year}"),
        None => artists,
    }
}

fn album_item(album: &Album) -> Option<MediaItem> {
    Some(MediaItem {
        uri: album.uri.clone()?,
        kind: EntityKind::Album,
        name: album.name.clone(),
        detail: album_detail(album),
        album: None,
        duration_ms: None,
    })
}

fn artist_item(artist: &Artist) -> Option<MediaItem> {
    Some(MediaItem {
        uri: artist.uri.clone()?,
        kind: EntityKind::Artist,
        name: artist.name.clone(),
        detail: String::new(),
        album: None,
        duration_ms: None,
    })
}

fn owner_name(playlist: &Playlist) -> String {
    playlist
        .owner
        .as_ref()
        .and_then(|owner| owner.display_name.clone())
        .unwrap_or_default()
}

fn playlist_item(playlist: &Playlist) -> Option<MediaItem> {
    Some(MediaItem {
        uri: playlist.uri.clone()?,
        kind: EntityKind::Playlist,
        name: playlist.name.clone(),
        detail: owner_name(playlist),
        album: None,
        duration_ms: None,
    })
}

fn entry_item(entry: &PlaylistEntry) -> Option<MediaItem> {
    match entry.item.as_ref()? {
        PlayableItem::Track(track) => track_item(track),
        PlayableItem::Episode(episode) => Some(MediaItem {
            uri: episode.uri.clone()?,
            kind: EntityKind::Episode,
            name: episode.name.clone(),
            detail: episode
                .show
                .as_ref()
                .map(|show| show.name.clone())
                .unwrap_or_default(),
            album: None,
            duration_ms: episode.duration_ms,
        }),
        PlayableItem::Unknown { .. } => None,
    }
}

/// Words an error for the user and extracts what it says about the session
/// and the quota.
fn failure(error: &ApiError) -> ApiFailure {
    let mut out = ApiFailure::default();
    out.message = match error {
        ApiError::Auth(TokenError::NotLoggedIn) => {
            out.auth = Some(AuthState::LoggedOut);
            "not logged in to the Web API — run `sp-cli login`".to_string()
        }
        ApiError::Auth(TokenError::NeedsReauth) => {
            out.auth = Some(AuthState::NeedsReauth);
            "the Spotify session expired — run `sp-cli login` again".to_string()
        }
        ApiError::QuotaExceeded { retry_after_secs } => {
            out.quota_retry_after_secs = Some(*retry_after_secs);
            format!(
                "Spotify API quota exceeded; retry in {retry_after_secs}s (playback is unaffected)"
            )
        }
        ApiError::RateLimited { retry_after_secs } => {
            format!("rate limited by Spotify; retry in {retry_after_secs}s")
        }
        other => other.to_string(),
    };
    out
}
