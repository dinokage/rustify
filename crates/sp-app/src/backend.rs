//! The data backend a frontend's core talks to: the Web API, with the local
//! cache in front of it and the lyrics service beside it.
//!
//! Slow, rarely-changing answers (the library lists, the first page of a
//! collection) are sent twice: at once from the cache, marked
//! [`ApiData::Cached`], and again when the Web API has answered. Lyrics do not
//! change, so a cached copy is final.

use std::sync::Arc;

use sp_api::ApiClient;
use sp_auth::AuthManager;
use sp_cache::Cache;
use sp_core::{ApiData, ApiFailure, ApiRequest, ApiRequestKind, ApiResponse, now_unix_ms};
use sp_lyrics::{LyricsClient, LyricsQuery};
use tokio::sync::mpsc;

const BUFFER: usize = 32;

pub struct Backend {
    pub requests: mpsc::Sender<ApiRequest>,
    pub responses: mpsc::Receiver<ApiResponse>,
}

struct Sources {
    /// `Err` holds why there is no Web API client (e.g. no client id).
    web_api: Result<ApiClient<AuthManager>, String>,
    cache: Option<Arc<Cache>>,
    lyrics: Option<LyricsClient>,
}

/// Key under which an answer is kept, for the requests worth keeping.
fn cache_key(kind: &ApiRequestKind) -> Option<String> {
    match kind {
        ApiRequestKind::Playlists => Some("playlists".into()),
        ApiRequestKind::SavedAlbums => Some("saved_albums".into()),
        ApiRequestKind::FollowedArtists => Some("followed_artists".into()),
        ApiRequestKind::LikedSongs { offset: 0 } => Some("liked_songs".into()),
        ApiRequestKind::Home => Some("home".into()),
        ApiRequestKind::Collection { uri, offset: 0 } => Some(format!("collection:{uri}")),
        ApiRequestKind::Lyrics { track_uri, .. } => Some(format!("lyrics:{track_uri}")),
        _ => None,
    }
}

async fn cached(cache: &Option<Arc<Cache>>, key: &str) -> Option<ApiData> {
    let cache = Arc::clone(cache.as_ref()?);
    let key = key.to_owned();
    let text = tokio::task::spawn_blocking(move || cache.get(&key))
        .await
        .ok()?
        .map_err(|error| tracing::warn!(%error, "reading the cache failed"))
        .ok()??;
    // A value written by another version that no longer decodes is ignored.
    serde_json::from_str(&text).ok()
}

async fn store(cache: &Option<Arc<Cache>>, key: String, data: &ApiData) {
    let (Some(cache), Ok(text)) = (cache.clone(), serde_json::to_string(data)) else {
        return;
    };
    let stored = tokio::task::spawn_blocking(move || cache.put(&key, &text, now_unix_ms())).await;
    if let Ok(Err(error)) = stored {
        tracing::warn!(%error, "writing the cache failed");
    }
}

async fn serve(sources: &Sources, request: ApiRequest, out: &mpsc::Sender<ApiResponse>) {
    let ApiRequest { id, kind } = request;
    let key = cache_key(&kind);
    let hit = match &key {
        Some(key) => cached(&sources.cache, key).await,
        None => None,
    };
    let result = match kind {
        ApiRequestKind::Lyrics {
            track_uri,
            name,
            artist,
            album,
            duration_ms,
        } => {
            if let Some(lyrics) = hit {
                let _ = out
                    .send(ApiResponse {
                        id,
                        result: Ok(lyrics),
                    })
                    .await;
                return;
            }
            let query = LyricsQuery {
                track_uri,
                name,
                artist,
                album,
                duration_ms,
            };
            match &sources.lyrics {
                Some(client) => client
                    .fetch(&query)
                    .await
                    .map(ApiData::Lyrics)
                    .map_err(|error| ApiFailure {
                        message: error.to_string(),
                        ..ApiFailure::default()
                    }),
                None => Err(ApiFailure {
                    message: "the lyrics service is not available".into(),
                    ..ApiFailure::default()
                }),
            }
        }
        kind => {
            if let Some(data) = hit {
                let stale = ApiResponse {
                    id,
                    result: Ok(ApiData::Cached(Box::new(data))),
                };
                if out.send(stale).await.is_err() {
                    return;
                }
            }
            match &sources.web_api {
                Ok(client) => sp_api::backend::serve(client, kind).await,
                Err(reason) => Err(ApiFailure {
                    message: reason.clone(),
                    ..ApiFailure::default()
                }),
            }
        }
    };
    if let (Some(key), Ok(data)) = (key, &result) {
        store(&sources.cache, key, data).await;
    }
    let _ = out.send(ApiResponse { id, result }).await;
}

/// Starts the backend on the current Tokio runtime. Each request runs as its
/// own task; dropping the request sender stops it.
pub fn spawn(
    web_api: Result<ApiClient<AuthManager>, String>,
    cache: Option<Arc<Cache>>,
    lyrics: Option<LyricsClient>,
) -> Backend {
    let (requests, mut inbox) = mpsc::channel::<ApiRequest>(BUFFER);
    let (outbox, responses) = mpsc::channel(BUFFER);
    let sources = Arc::new(Sources {
        web_api,
        cache,
        lyrics,
    });
    tokio::spawn(async move {
        while let Some(request) = inbox.recv().await {
            let sources = Arc::clone(&sources);
            let outbox = outbox.clone();
            tokio::spawn(async move { serve(&sources, request, &outbox).await });
        }
    });
    Backend {
        requests,
        responses,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use sp_core::{Lyrics, MediaItem};

    use super::*;

    async fn next(backend: &mut Backend) -> ApiResponse {
        tokio::time::timeout(Duration::from_secs(5), backend.responses.recv())
            .await
            .expect("no answer in time")
            .expect("backend stopped")
    }

    #[tokio::test]
    async fn a_cached_list_is_sent_first_and_cached_lyrics_are_final() {
        let cache = Arc::new(Cache::in_memory().unwrap());
        let playlists = ApiData::Playlists(vec![MediaItem {
            uri: "spotify:playlist:p".into(),
            name: "Kept".into(),
            ..Default::default()
        }]);
        let lyrics = ApiData::Lyrics(Lyrics {
            track_uri: "spotify:track:t".into(),
            ..Default::default()
        });
        cache
            .put("playlists", &serde_json::to_string(&playlists).unwrap(), 1)
            .unwrap();
        cache
            .put(
                "lyrics:spotify:track:t",
                &serde_json::to_string(&lyrics).unwrap(),
                1,
            )
            .unwrap();
        cache.put("saved_albums", "not json", 1).unwrap();
        let mut backend = spawn(Err("no client id".into()), Some(cache), None);

        // The cached list arrives marked as such; the fresh attempt follows
        // and fails, because there is no Web API here.
        let send = |id, kind| backend.requests.send(ApiRequest { id, kind });
        send(1, ApiRequestKind::Playlists).await.unwrap();
        let first = next(&mut backend).await;
        assert_eq!(first.result, Ok(ApiData::Cached(Box::new(playlists))));
        let second = next(&mut backend).await;
        assert_eq!(
            (second.id, second.result.unwrap_err().message.as_str()),
            (1, "no client id")
        );

        // Cached lyrics are the whole answer: no lyrics service is needed.
        let ask = ApiRequestKind::Lyrics {
            track_uri: "spotify:track:t".into(),
            name: "x".into(),
            artist: "y".into(),
            album: None,
            duration_ms: None,
        };
        backend
            .requests
            .send(ApiRequest { id: 2, kind: ask })
            .await
            .unwrap();
        assert_eq!(next(&mut backend).await.result, Ok(lyrics));

        // A cache entry that does not decode is skipped, not an error.
        backend
            .requests
            .send(ApiRequest {
                id: 3,
                kind: ApiRequestKind::SavedAlbums,
            })
            .await
            .unwrap();
        assert!(next(&mut backend).await.result.is_err());
        // Requests that are never cached have no key.
        assert_eq!(cache_key(&ApiRequestKind::Devices), None);
        assert_eq!(cache_key(&ApiRequestKind::LikedSongs { offset: 50 }), None);
    }
}
