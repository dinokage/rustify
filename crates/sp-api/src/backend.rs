//! Serves the core's [`ApiRequest`]s: runs each one as its own task against
//! the [`ApiClient`] and answers with flattened `sp-core` models, so the core
//! and the frontends never see Web API JSON shapes or [`ApiError`].

use sp_core::{
    ApiData, ApiFailure, ApiRequest, ApiRequestKind, ApiResponse, AuthState, Collection,
    ConnectDevice, EntityKind, Home, LIKED_SONGS_URI, MediaItem, SearchResults, SpotifyUri,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::client::ApiClient;
use crate::client::{NewPlaylist, PlaylistDetails, TimeRange};
use crate::error::ApiError;
use crate::models::{
    Album, Artist, Audiobook, Episode, Image, Page, PlayableItem, Playlist, PlaylistEntry, Show,
    Track,
};
use crate::token::{TokenError, TokenSource};

const BUFFER: usize = 32;
const TRANSFER_SETTLE: std::time::Duration = std::time::Duration::from_millis(700);
const PAGE: u32 = 50;
/// Upper bound on the playlists fetched for the sidebar (4 requests).
const MAX_PLAYLISTS: usize = 200;
const SEARCH_KINDS: [EntityKind; 7] = [
    EntityKind::Track,
    EntityKind::Album,
    EntityKind::Artist,
    EntityKind::Playlist,
    EntityKind::Show,
    EntityKind::Episode,
    EntityKind::Audiobook,
];
/// Entries per list of the home screen.
const HOME_ITEMS: u32 = 20;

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
                shows: items(found.shows, show_item),
                episodes: items(found.episodes, episode_item),
                audiobooks: items(found.audiobooks, audiobook_item),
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
                    .filter_map(|saved| {
                        let mut item = track_item(saved.track.as_ref()?)?;
                        item.added_at = saved.added_at.clone();
                        Some(item)
                    })
                    .collect(),
                ..Collection::default()
            }))
        }
        ApiRequestKind::Home => {
            let recent = client.recently_played(HOME_ITEMS).await?;
            let mut seen = std::collections::HashSet::new();
            let recent = recent
                .items
                .iter()
                .filter_map(|played| track_item(played.track.as_ref()?))
                .filter(|item| seen.insert(item.uri.clone()))
                .collect();
            let top_tracks = client
                .top_tracks(TimeRange::ShortTerm, HOME_ITEMS, 0)
                .await?;
            let top_artists = client
                .top_artists(TimeRange::ShortTerm, HOME_ITEMS, 0)
                .await?;
            Ok(ApiData::Home(Home {
                recent,
                top_tracks: top_tracks.items.iter().filter_map(track_item).collect(),
                top_artists: top_artists.items.iter().filter_map(artist_item).collect(),
            }))
        }
        ApiRequestKind::Save { uri } => {
            client.library_save(&[parse(&uri)?]).await?;
            Ok(ApiData::Saved(vec![(uri, true)]))
        }
        ApiRequestKind::Unsave { uri } => {
            client.library_remove(&[parse(&uri)?]).await?;
            Ok(ApiData::Saved(vec![(uri, false)]))
        }
        ApiRequestKind::Contains { uris } => {
            let parsed = uris
                .iter()
                .map(|uri| parse(uri))
                .collect::<Result<Vec<_>, _>>()?;
            let flags = client.library_contains(&parsed).await?;
            Ok(ApiData::Saved(uris.into_iter().zip(flags).collect()))
        }
        ApiRequestKind::CreatePlaylist { name } => {
            let mut playlist = NewPlaylist::new(name);
            playlist.public = Some(false);
            client.create_playlist(&playlist).await?;
            Ok(ApiData::Changed {
                playlist: None,
                playlists: true,
            })
        }
        ApiRequestKind::RenamePlaylist { uri, name } => {
            client
                .update_playlist_details(&uri, &PlaylistDetails::rename(name))
                .await?;
            Ok(ApiData::Changed {
                playlist: Some(uri),
                playlists: true,
            })
        }
        ApiRequestKind::AddToPlaylist { playlist, uris } => {
            let parsed = uris
                .iter()
                .map(|uri| parse(uri))
                .collect::<Result<Vec<_>, _>>()?;
            client.add_playlist_items(&playlist, &parsed, None).await?;
            Ok(ApiData::Changed {
                playlist: Some(playlist),
                playlists: false,
            })
        }
        ApiRequestKind::RemoveFromPlaylist { playlist, uris } => {
            let parsed = uris
                .iter()
                .map(|uri| parse(uri))
                .collect::<Result<Vec<_>, _>>()?;
            client
                .remove_playlist_items(&playlist, &parsed, None)
                .await?;
            Ok(ApiData::Changed {
                playlist: Some(playlist),
                playlists: false,
            })
        }
        ApiRequestKind::MovePlaylistItem { playlist, from, to } => {
            // The API inserts before an index counted with the entry still
            // in place, so moving down lands one further on.
            let insert_before = if to > from { to + 1 } else { to };
            client
                .reorder_playlist_items(&playlist, from, insert_before, None, None)
                .await?;
            Ok(ApiData::Changed {
                playlist: Some(playlist),
                playlists: false,
            })
        }
        ApiRequestKind::DeletePlaylist { uri } => {
            client.library_remove(&[parse(&uri)?]).await?;
            Ok(ApiData::Changed {
                playlist: None,
                playlists: true,
            })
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
                out.image = image(&playlist.images);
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
            out.image = image(&album.images);
            if let Some(tracks) = &album.tracks {
                out.total = tracks.total.or(album.total_tracks);
                out.items = tracks.items.iter().filter_map(track_item).collect();
            }
        }
        EntityKind::Artist => {
            if offset == 0 {
                let artist = client.artist(uri).await?;
                out.image = image(&artist.images);
                out.name = artist.name;
            }
            let albums = client.artist_albums(uri, &[], PAGE, offset).await?;
            out.total = albums.total;
            out.next_offset = albums.next_offset();
            out.items = albums.items.iter().filter_map(album_item).collect();
        }
        EntityKind::Audiobook => {
            let page = client.audiobook(uri).await?;
            let book = &page.book;
            out.name = book.name.clone();
            out.detail = book
                .authors
                .iter()
                .map(|author| author.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            out.image = image(&book.images);
            if let Some(chapters) = &page.chapters {
                out.total = chapters.total.or(book.total_chapters);
                out.next_offset = None;
                out.items = chapters
                    .items
                    .iter()
                    .filter_map(|chapter| {
                        Some(MediaItem {
                            uri: chapter.uri.clone()?,
                            // A chapter plays as an episode.
                            kind: EntityKind::Episode,
                            name: chapter.name.clone(),
                            duration_ms: chapter.duration_ms,
                            ..MediaItem::default()
                        })
                    })
                    .collect();
            }
        }
        EntityKind::Show => {
            let page = client.show(uri).await?;
            let show = &page.show;
            out.name = show.name.clone();
            out.detail = show.publisher.clone().unwrap_or_default();
            out.image = image(&show.images);
            if let Some(episodes) = &page.episodes {
                out.total = episodes.total.or(show.total_episodes);
                out.items = episodes
                    .items
                    .iter()
                    .filter_map(|episode| {
                        let mut item = episode_item(episode)?;
                        // Inside the show's own page the show name is noise.
                        if item.detail.is_empty() {
                            item.detail = episode.release_date.clone().unwrap_or_default();
                        }
                        Some(item)
                    })
                    .collect();
            }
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
        image: track.album.as_ref().and_then(|a| image(&a.images)),
        added_at: None,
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
        image: image(&album.images),
        ..MediaItem::default()
    })
}

fn artist_item(artist: &Artist) -> Option<MediaItem> {
    Some(MediaItem {
        uri: artist.uri.clone()?,
        kind: EntityKind::Artist,
        name: artist.name.clone(),
        image: image(&artist.images),
        ..MediaItem::default()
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
        image: image(&playlist.images),
        ..MediaItem::default()
    })
}

fn show_item(show: &Show) -> Option<MediaItem> {
    Some(MediaItem {
        uri: show.uri.clone()?,
        kind: EntityKind::Show,
        name: show.name.clone(),
        detail: show.publisher.clone().unwrap_or_default(),
        image: image(&show.images),
        ..MediaItem::default()
    })
}

fn episode_item(episode: &Episode) -> Option<MediaItem> {
    Some(MediaItem {
        uri: episode.uri.clone()?,
        kind: EntityKind::Episode,
        name: episode.name.clone(),
        detail: episode
            .show
            .as_ref()
            .map(|show| show.name.clone())
            .unwrap_or_default(),
        image: image(&episode.images),
        duration_ms: episode.duration_ms,
        ..MediaItem::default()
    })
}

fn audiobook_item(book: &Audiobook) -> Option<MediaItem> {
    Some(MediaItem {
        uri: book.uri.clone()?,
        kind: EntityKind::Audiobook,
        name: book.name.clone(),
        detail: book
            .authors
            .iter()
            .map(|author| author.name.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        image: image(&book.images),
        ..MediaItem::default()
    })
}

fn entry_item(entry: &PlaylistEntry) -> Option<MediaItem> {
    let mut item = match entry.item.as_ref()? {
        PlayableItem::Track(track) => track_item(track)?,
        PlayableItem::Episode(episode) => episode_item(episode)?,
        PlayableItem::Unknown { .. } => return None,
    };
    item.added_at = entry.added_at.clone();
    Some(item)
}

/// The address of the image nearest to 300 pixels wide: enough for a list
/// row or a card without downloading the largest.
fn image(images: &Option<Vec<Image>>) -> Option<String> {
    images
        .as_ref()?
        .iter()
        .filter(|image| !image.url.is_empty())
        .min_by_key(|image| image.width.unwrap_or(300).abs_diff(300))
        .map(|image| image.url.clone())
}

fn parse(uri: &str) -> Result<SpotifyUri, ApiError> {
    uri.parse()
        .map_err(|error: sp_core::CoreError| ApiError::InvalidRequest(error.to_string()))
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
