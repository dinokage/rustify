//! Behavioural tests of `ApiClient` against the in-process mock server.
//! Everything here is offline: only 127.0.0.1 sockets are used.

mod support;

use std::sync::Mutex;
use std::time::Duration;

use serde_json::json;
use sp_api::{
    AlbumGroup, ApiClient, ApiError, DEFAULT_BASE_URL, LIBRARY_MAX_URIS, NewPlaylist,
    PlaylistDetails, SEARCH_MAX_LIMIT, TimeRange, TokenError,
};
use sp_core::EntityKind;
use support::{
    FakeClock, MockResponse, MockServer, Recorded, client_at, client_for, fixture, uris,
};

const QUOTA_BODY: &str = "error_429_quota.json";

// ------------------------------------------------------------------ basics

#[tokio::test]
async fn sends_bearer_token_and_json_accept_header() {
    let server = MockServer::always(MockResponse::fixture("me.json")).await;
    let (client, tokens) = client_for(&server);

    let me = client.me().await.unwrap();
    assert_eq!(me.id.as_deref(), Some("fake_user_1"));

    let request = server.single();
    assert_eq!(request.line(), "GET /me");
    assert_eq!(request.header("authorization"), Some("Bearer token-0"));
    assert_eq!(request.header("accept"), Some("application/json"));
    assert!(request.header("user-agent").is_some());
    assert_eq!(tokens.accesses(), 1);
    assert_eq!(tokens.refreshes(), 0);
}

#[tokio::test]
async fn default_base_url_is_production() {
    let (client, _) = client_at(DEFAULT_BASE_URL);
    assert_eq!(client.base_url(), "https://api.spotify.com/v1");
    let default_client = ApiClient::new(support::TestTokens::default()).unwrap();
    assert_eq!(default_client.base_url(), "https://api.spotify.com/v1");
    assert!(
        default_client
            .clone()
            .with_base_url("http://example.com/v1")
            .is_err(),
        "plain http to a remote host is refused"
    );
    assert!(
        default_client
            .with_base_url("https://user:pw@example.com")
            .is_err()
    );
}

#[tokio::test]
async fn base_url_path_prefix_is_kept() {
    let server = MockServer::always(MockResponse::fixture("me.json")).await;
    let (client, _) = client_at(&format!("{}/v1/", server.base_url()));
    client.me().await.unwrap();
    assert_eq!(server.single().target, "/v1/me");
}

// ------------------------------------------------------------------ search

#[tokio::test]
async fn search_always_sends_best_match() {
    let server = MockServer::always(MockResponse::fixture("search.json")).await;
    let (client, _) = client_for(&server);

    let results = client
        .search(
            " daft punk & friends ",
            &[EntityKind::Track, EntityKind::Album, EntityKind::Track],
            5,
            10,
        )
        .await
        .unwrap();
    assert_eq!(results.tracks.unwrap().items.len(), 2);

    let request = server.single();
    assert_eq!(request.line(), "GET /search");
    assert_eq!(
        request.query(),
        vec![
            ("q".to_string(), "daft punk & friends".to_string()),
            ("type".to_string(), "track,album".to_string()),
            ("limit".to_string(), "5".to_string()),
            ("offset".to_string(), "10".to_string()),
            ("best_match".to_string(), "true".to_string()),
        ]
    );
}

#[tokio::test]
async fn search_supports_every_catalog_type_and_clamps_limit() {
    let server = MockServer::always(MockResponse::fixture("search.json")).await;
    let (client, _) = client_for(&server);
    let all = [
        EntityKind::Track,
        EntityKind::Album,
        EntityKind::Artist,
        EntityKind::Show,
        EntityKind::Episode,
        EntityKind::Audiobook,
        EntityKind::Playlist,
    ];
    client.search("x", &all, 500, 0).await.unwrap();
    client
        .search("x", &[EntityKind::Artist], 0, 0)
        .await
        .unwrap();

    let requests = server.requests();
    assert_eq!(
        requests[0].query_value("type").as_deref(),
        Some("track,album,artist,show,episode,audiobook,playlist")
    );
    assert_eq!(
        requests[0].query_value("limit"),
        Some(SEARCH_MAX_LIMIT.to_string())
    );
    assert_eq!(requests[1].query_value("limit").as_deref(), Some("1"));
    assert!(
        requests
            .iter()
            .all(|r| r.query_value("best_match").as_deref() == Some("true"))
    );
}

#[tokio::test]
async fn search_rejects_bad_input_locally() {
    let server = MockServer::always(MockResponse::fixture("search.json")).await;
    let (client, tokens) = client_for(&server);
    assert!(matches!(
        client.search("   ", &[EntityKind::Track], 5, 0).await,
        Err(ApiError::InvalidRequest(_))
    ));
    assert!(matches!(
        client.search("x", &[], 5, 0).await,
        Err(ApiError::InvalidRequest(_))
    ));
    assert!(matches!(
        client.search("x", &[EntityKind::User], 5, 0).await,
        Err(ApiError::InvalidRequest(_))
    ));
    assert!(matches!(
        client.search("x", &[EntityKind::Unknown], 5, 0).await,
        Err(ApiError::InvalidRequest(_))
    ));
    assert_eq!(server.hits(), 0);
    assert_eq!(tokens.accesses(), 0);
}

// --------------------------------------------------------------- playlists

#[tokio::test]
async fn create_playlist_posts_to_me_playlists() {
    let server = MockServer::always(MockResponse::new(201, fixture("playlist_minimal.json"))).await;
    let (client, _) = client_for(&server);

    let new = NewPlaylist {
        description: Some("made by a test".into()),
        public: Some(false),
        ..NewPlaylist::new("Road Trip")
    };
    let playlist = client.create_playlist(&new).await.unwrap();
    assert_eq!(playlist.id.as_deref(), Some("FAKEplaylist9"));
    assert_eq!(playlist.snapshot_id.as_deref(), Some("FAKEsnapshot9"));

    let request = server.single();
    assert_eq!(request.method, "POST");
    assert_eq!(request.target, "/me/playlists");
    assert_eq!(request.header("content-type"), Some("application/json"));
    assert_eq!(
        request.json(),
        json!({ "name": "Road Trip", "public": false, "description": "made by a test" })
    );

    assert!(matches!(
        client.create_playlist(&NewPlaylist::new("  ")).await,
        Err(ApiError::InvalidRequest(_))
    ));
    assert_eq!(server.hits(), 1);
}

#[tokio::test]
async fn playlist_reads_use_the_items_schema() {
    let server = MockServer::start(|request: &Recorded| match request.path() {
        "/playlists/FAKEplaylist1" => MockResponse::fixture("playlist.json"),
        "/playlists/FAKEplaylist1/items" => MockResponse::fixture("playlist_items.json"),
        "/me/playlists" => MockResponse::fixture("my_playlists.json"),
        other => MockResponse::new(
            404,
            format!("{{\"error\":{{\"status\":404,\"message\":\"no route {other}\"}}}}"),
        ),
    })
    .await;
    let (client, _) = client_for(&server);

    let playlist = client
        .playlist("spotify:playlist:FAKEplaylist1")
        .await
        .unwrap();
    assert_eq!(playlist.snapshot_id.as_deref(), Some("FAKEsnapshot1"));
    assert_eq!(playlist.items.as_ref().unwrap().items.len(), 5);

    let items = client
        .playlist_items("https://open.spotify.com/playlist/FAKEplaylist1?si=x", 5, 0)
        .await
        .unwrap();
    assert_eq!(items.total, Some(12));
    assert!(items.items[0].item.as_ref().unwrap().as_track().is_some());

    let mine = client.my_playlists(20, 40).await.unwrap();
    assert_eq!(mine.items.len(), 2);

    let requests = server.requests();
    assert_eq!(requests[0].target, "/playlists/FAKEplaylist1");
    assert_eq!(
        requests[1].target,
        "/playlists/FAKEplaylist1/items?limit=5&offset=0"
    );
    assert_eq!(requests[2].target, "/me/playlists?limit=20&offset=40");
    assert!(requests.iter().all(|r| r.method == "GET"));

    // Wrong entity kinds and unsafe ids never reach the network.
    for bad in ["spotify:album:FAKEalbum1", "../me", "a/b", ""] {
        assert!(
            matches!(client.playlist(bad).await, Err(ApiError::InvalidRequest(_))),
            "{bad:?}"
        );
    }
    assert_eq!(server.hits(), 3);
}

#[tokio::test]
async fn update_playlist_details_puts_only_set_fields() {
    let server = MockServer::always(MockResponse::empty(200)).await;
    let (client, _) = client_for(&server);

    client
        .update_playlist_details("FAKEplaylist1", &PlaylistDetails::rename("Renamed"))
        .await
        .unwrap();
    let request = server.single();
    assert_eq!(request.line(), "PUT /playlists/FAKEplaylist1");
    assert_eq!(request.json(), json!({ "name": "Renamed" }));

    assert!(matches!(
        client
            .update_playlist_details("FAKEplaylist1", &PlaylistDetails::default())
            .await,
        Err(ApiError::InvalidRequest(_))
    ));
    assert_eq!(server.hits(), 1);
}

#[tokio::test]
async fn add_remove_reorder_playlist_items() {
    let counter = Mutex::new(0u32);
    let server = MockServer::start(move |_| {
        let mut n = counter.lock().unwrap();
        *n += 1;
        MockResponse::new(
            if *n == 1 { 201 } else { 200 },
            format!("{{\"snapshot_id\":\"snap-{n}\"}}"),
        )
    })
    .await;
    let (client, _) = client_for(&server);
    let tracks = uris("track", 3);

    let added = client
        .add_playlist_items("FAKEplaylist1", &tracks, Some(7))
        .await
        .unwrap();
    assert_eq!(added.snapshot_id.as_deref(), Some("snap-1"));

    let removed = client
        .remove_playlist_items("FAKEplaylist1", &tracks[..2], added.snapshot_id.as_deref())
        .await
        .unwrap();
    assert_eq!(removed.snapshot_id.as_deref(), Some("snap-2"));

    let reordered = client
        .reorder_playlist_items("FAKEplaylist1", 4, 0, Some(2), Some("snap-2"))
        .await
        .unwrap();
    assert_eq!(reordered.snapshot_id.as_deref(), Some("snap-3"));
    client
        .reorder_playlist_items("FAKEplaylist1", 1, 3, None, None)
        .await
        .unwrap();

    let requests = server.requests();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0].line(), "POST /playlists/FAKEplaylist1/items");
    assert_eq!(
        requests[0].json(),
        json!({ "uris": ["spotify:track:FAKE0000", "spotify:track:FAKE0001", "spotify:track:FAKE0002"], "position": 7 })
    );
    assert_eq!(requests[1].line(), "DELETE /playlists/FAKEplaylist1/items");
    assert_eq!(
        requests[1].json(),
        json!({ "items": [{ "uri": "spotify:track:FAKE0000" }, { "uri": "spotify:track:FAKE0001" }], "snapshot_id": "snap-1" })
    );
    assert_eq!(requests[2].line(), "PUT /playlists/FAKEplaylist1/items");
    assert_eq!(
        requests[2].json(),
        json!({ "range_start": 4, "insert_before": 0, "range_length": 2, "snapshot_id": "snap-2" })
    );
    assert_eq!(
        requests[3].json(),
        json!({ "range_start": 1, "insert_before": 3 })
    );

    assert!(matches!(
        client
            .reorder_playlist_items("FAKEplaylist1", 0, 1, Some(0), None)
            .await,
        Err(ApiError::InvalidRequest(_))
    ));
    // Nothing to add => nothing sent.
    assert_eq!(
        client
            .add_playlist_items("FAKEplaylist1", &[], None)
            .await
            .unwrap()
            .snapshot_id,
        None
    );
    assert_eq!(server.hits(), 4);
}

#[tokio::test]
async fn large_playlist_edits_are_split_and_chain_positions_and_snapshots() {
    let counter = Mutex::new(0u32);
    let server = MockServer::start(move |_| {
        let mut n = counter.lock().unwrap();
        *n += 1;
        MockResponse::json(format!("{{\"snapshot_id\":\"snap-{n}\"}}"))
    })
    .await;
    let (client, _) = client_for(&server);
    let tracks = uris("track", 230);

    client
        .add_playlist_items("FAKEplaylist1", &tracks, Some(5))
        .await
        .unwrap();
    let removed = client
        .remove_playlist_items("FAKEplaylist1", &tracks, None)
        .await
        .unwrap();
    assert_eq!(removed.snapshot_id.as_deref(), Some("snap-6"));

    let requests = server.requests();
    let sizes: Vec<usize> = requests[..3]
        .iter()
        .map(|r| r.json()["uris"].as_array().unwrap().len())
        .collect();
    assert_eq!(sizes, vec![100, 100, 30]);
    let positions: Vec<u64> = requests[..3]
        .iter()
        .map(|r| r.json()["position"].as_u64().unwrap())
        .collect();
    assert_eq!(positions, vec![5, 105, 205]);

    let removals: Vec<serde_json::Value> = requests[3..].iter().map(Recorded::json).collect();
    assert_eq!(
        removals
            .iter()
            .map(|b| b["items"].as_array().unwrap().len())
            .collect::<Vec<_>>(),
        vec![100, 100, 30]
    );
    assert!(removals[0].get("snapshot_id").is_none());
    assert_eq!(removals[1]["snapshot_id"], "snap-4");
    assert_eq!(removals[2]["snapshot_id"], "snap-5");
}

// ----------------------------------------------------------------- library

fn uris_param(request: &Recorded) -> Vec<String> {
    request
        .query_value("uris")
        .unwrap()
        .split(',')
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn library_save_and_remove_chunk_95_uris_into_40_40_15() {
    let server = MockServer::always(MockResponse::empty(200)).await;
    let (client, _) = client_for(&server);
    let tracks = uris("track", 95);
    let expected: Vec<String> = tracks.iter().map(ToString::to_string).collect();

    client.library_save(&tracks).await.unwrap();
    client.library_remove(&tracks).await.unwrap();

    let requests = server.requests();
    assert_eq!(requests.len(), 6);
    for (method, batch) in [("PUT", &requests[..3]), ("DELETE", &requests[3..])] {
        assert!(
            batch
                .iter()
                .all(|r| r.method == method && r.path() == "/me/library"),
            "{method}"
        );
        let chunks: Vec<Vec<String>> = batch.iter().map(uris_param).collect();
        assert_eq!(
            chunks.iter().map(Vec::len).collect::<Vec<_>>(),
            vec![40, 40, 15]
        );
        assert!(chunks.iter().all(|c| c.len() <= LIBRARY_MAX_URIS));
        assert_eq!(
            chunks.concat(),
            expected,
            "{method}: every URI exactly once, in order"
        );
        // Bodiless mutations still declare an empty body.
        assert!(
            batch
                .iter()
                .all(|r| r.body.is_empty() && r.header("content-length") == Some("0"))
        );
    }
}

#[tokio::test]
async fn library_contains_chunks_and_preserves_input_order() {
    // The mock derives each flag from the URI itself (index divisible by 3),
    // so any reordering or misaligned chunk would show up in the result.
    let server = MockServer::start(|request: &Recorded| {
        let flags: Vec<bool> = uris_param(request)
            .iter()
            .map(|uri| uri.rsplit("FAKE").next().unwrap().parse::<usize>().unwrap() % 3 == 0)
            .collect();
        MockResponse::json(serde_json::to_string(&flags).unwrap())
    })
    .await;
    let (client, _) = client_for(&server);
    let mixed: Vec<sp_core::SpotifyUri> = uris("track", 95);

    let saved = client.library_contains(&mixed).await.unwrap();
    assert_eq!(saved.len(), 95);
    assert_eq!(saved, (0..95).map(|i| i % 3 == 0).collect::<Vec<_>>());

    let requests = server.requests();
    assert!(
        requests
            .iter()
            .all(|r| r.line() == "GET /me/library/contains")
    );
    assert_eq!(
        requests
            .iter()
            .map(|r| uris_param(r).len())
            .collect::<Vec<_>>(),
        vec![40, 40, 15]
    );
    assert_eq!(uris_param(&requests[1])[0], "spotify:track:FAKE0040");
    assert_eq!(uris_param(&requests[2])[14], "spotify:track:FAKE0094");
}

#[tokio::test]
async fn library_edge_cases() {
    let server = MockServer::always(MockResponse::fixture("library_contains.json")).await;
    let (client, tokens) = client_for(&server);

    // Empty input: no request at all.
    client.library_save(&[]).await.unwrap();
    client.library_remove(&[]).await.unwrap();
    assert!(client.library_contains(&[]).await.unwrap().is_empty());
    assert_eq!((server.hits(), tokens.accesses()), (0, 0));

    // Mixed entity kinds go through the same unified endpoint.
    let mixed = vec![
        "spotify:track:FAKEtrack1".parse().unwrap(),
        "spotify:album:FAKEalbum1".parse().unwrap(),
        "https://open.spotify.com/show/FAKEshow1".parse().unwrap(),
    ];
    assert_eq!(
        client.library_contains(&mixed).await.unwrap(),
        vec![true, false, true]
    );
    assert_eq!(
        uris_param(&server.single()),
        vec![
            "spotify:track:FAKEtrack1",
            "spotify:album:FAKEalbum1",
            "spotify:show:FAKEshow1"
        ]
    );

    // A response with the wrong number of flags is an error, not silent misalignment.
    let error = client.library_contains(&mixed[..2]).await.unwrap_err();
    assert!(
        matches!(error, ApiError::UnexpectedResponse(_)),
        "{error:?}"
    );
}

// ----------------------------------------------------------------- catalog

#[tokio::test]
async fn catalog_and_personal_endpoints_hit_the_documented_paths() {
    let server = MockServer::start(|request: &Recorded| {
        let name = match request.path() {
            "/albums/FAKEalbum1" => "album.json",
            "/artists/FAKEartist1" => "artist.json",
            "/artists/FAKEartist1/albums" => "artist_albums.json",
            "/tracks/FAKEtrack1" => "track.json",
            "/me/player/recently-played" => "recently_played.json",
            "/me/top/tracks" => "top_tracks.json",
            "/me/top/artists" => "top_artists.json",
            "/me/following" => "followed_artists.json",
            "/me/player/devices" => "devices.json",
            _ => return MockResponse::new(404, fixture("error_404.json")),
        };
        MockResponse::fixture(name)
    })
    .await;
    let (client, _) = client_for(&server);

    assert_eq!(
        client.album("FAKEalbum1").await.unwrap().label.as_deref(),
        Some("Fixture Records")
    );
    assert_eq!(
        client
            .artist("spotify:artist:FAKEartist1")
            .await
            .unwrap()
            .name,
        "Synthetic Artist 1"
    );
    let albums = client
        .artist_albums(
            "FAKEartist1",
            &[AlbumGroup::Album, AlbumGroup::Single, AlbumGroup::AppearsOn],
            20,
            0,
        )
        .await
        .unwrap();
    assert_eq!(albums.items[2].album_group, Some(AlbumGroup::AppearsOn));
    client
        .artist_albums("FAKEartist1", &[], 20, 0)
        .await
        .unwrap();
    assert_eq!(
        client.track("FAKEtrack1").await.unwrap().duration_ms,
        Some(201_000)
    );
    assert_eq!(client.recently_played(2).await.unwrap().items.len(), 3);
    assert_eq!(
        client
            .top_tracks(TimeRange::MediumTerm, 2, 0)
            .await
            .unwrap()
            .items
            .len(),
        2
    );
    assert_eq!(
        client
            .top_artists(TimeRange::ShortTerm, 500, 4)
            .await
            .unwrap()
            .items
            .len(),
        2
    );
    let followed = client.followed_artists(2, None).await.unwrap();
    assert_eq!(followed.after(), Some("FAKEartist2"));
    client.followed_artists(2, followed.after()).await.unwrap();
    let devices = client.devices().await.unwrap();
    assert_eq!(devices.len(), 3);

    let targets: Vec<String> = server
        .requests()
        .iter()
        .map(|r| format!("{} {}", r.method, r.target))
        .collect();
    assert_eq!(
        targets,
        vec![
            "GET /albums/FAKEalbum1",
            "GET /artists/FAKEartist1",
            "GET /artists/FAKEartist1/albums?limit=20&offset=0&include_groups=album%2Csingle%2Cappears_on",
            "GET /artists/FAKEartist1/albums?limit=20&offset=0",
            "GET /tracks/FAKEtrack1",
            "GET /me/player/recently-played?limit=2",
            "GET /me/top/tracks?time_range=medium_term&limit=2&offset=0",
            "GET /me/top/artists?time_range=short_term&limit=50&offset=4",
            "GET /me/following?type=artist&limit=2",
            "GET /me/following?type=artist&limit=2&after=FAKEartist2",
            "GET /me/player/devices",
        ]
    );

    assert!(matches!(
        client
            .artist_albums("FAKEartist1", &[AlbumGroup::Unknown], 20, 0)
            .await,
        Err(ApiError::InvalidRequest(_))
    ));
    assert!(matches!(
        client.track("spotify:album:FAKEalbum1").await,
        Err(ApiError::InvalidRequest(_))
    ));
}

#[tokio::test]
async fn transfer_playback_puts_device_ids() {
    let server = MockServer::always(MockResponse::empty(204)).await;
    let (client, _) = client_for(&server);

    client.transfer_playback("FAKEdevice1", true).await.unwrap();
    let request = server.single();
    assert_eq!(request.line(), "PUT /me/player");
    assert_eq!(
        request.json(),
        json!({ "device_ids": ["FAKEdevice1"], "play": true })
    );

    assert!(matches!(
        client.transfer_playback("  ", false).await,
        Err(ApiError::InvalidRequest(_))
    ));
    assert_eq!(server.hits(), 1);
}

// --------------------------------------------------------------------- 401

#[tokio::test]
async fn a_401_triggers_exactly_one_refresh_and_one_retry() {
    let server = MockServer::sequence(vec![
        MockResponse::new(401, fixture("error_401.json")),
        MockResponse::fixture("me.json"),
    ])
    .await;
    let (client, tokens) = client_for(&server);

    let me = client.me().await.unwrap();
    assert_eq!(me.id.as_deref(), Some("fake_user_1"));

    assert_eq!(tokens.accesses(), 1);
    assert_eq!(tokens.refreshes(), 1, "exactly one forced refresh");
    let requests = server.requests();
    assert_eq!(requests.len(), 2, "original request plus exactly one retry");
    assert_eq!(requests[0].header("authorization"), Some("Bearer token-0"));
    assert_eq!(
        requests[1].header("authorization"),
        Some("Bearer token-1"),
        "the retry carries the refreshed token"
    );
    assert_eq!(requests[0].target, requests[1].target);
}

#[tokio::test]
async fn a_401_retry_resends_method_and_body() {
    let server = MockServer::sequence(vec![
        MockResponse::new(401, fixture("error_401.json")),
        MockResponse::new(201, fixture("playlist_minimal.json")),
    ])
    .await;
    let (client, tokens) = client_for(&server);

    client
        .create_playlist(&NewPlaylist::new("Retry Me"))
        .await
        .unwrap();
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|r| r.line() == "POST /me/playlists" && r.json() == json!({ "name": "Retry Me" }))
    );
    assert_eq!(tokens.refreshes(), 1);
}

#[tokio::test]
async fn a_persistent_401_is_unauthorized_without_further_retries() {
    let server = MockServer::always(MockResponse::new(401, fixture("error_401.json"))).await;
    let (client, tokens) = client_for(&server);

    assert!(matches!(client.me().await, Err(ApiError::Unauthorized)));
    assert_eq!(server.hits(), 2);
    assert_eq!(tokens.refreshes(), 1);
}

#[tokio::test]
async fn token_source_failures_surface_as_auth_errors_without_network() {
    let server = MockServer::always(MockResponse::fixture("me.json")).await;
    let (client, tokens) = client_for(&server);

    *tokens.fail_with.lock().unwrap() = Some(TokenError::NotLoggedIn);
    assert!(matches!(
        client.me().await,
        Err(ApiError::Auth(TokenError::NotLoggedIn))
    ));
    *tokens.fail_with.lock().unwrap() = Some(TokenError::NeedsReauth);
    assert!(matches!(
        client.raw_get("/me").await,
        Err(ApiError::Auth(TokenError::NeedsReauth))
    ));
    assert_eq!(server.hits(), 0);
}

#[tokio::test]
async fn a_failed_forced_refresh_is_reported_and_not_retried() {
    let server = MockServer::start(|_| MockResponse::new(401, "")).await;
    let tokens = std::sync::Arc::new(RefreshFails);
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let client = ApiClient::with_http_client(std::sync::Arc::clone(&tokens), http)
        .unwrap()
        .with_base_url(&server.base_url())
        .unwrap();

    assert!(matches!(
        client.me().await,
        Err(ApiError::Auth(TokenError::NeedsReauth))
    ));
    assert_eq!(server.hits(), 1, "no retry without a fresh token");
}

struct RefreshFails;

impl sp_api::TokenSource for RefreshFails {
    async fn access_token(&self) -> Result<String, TokenError> {
        Ok("stale".into())
    }

    async fn force_refresh(&self) -> Result<String, TokenError> {
        Err(TokenError::NeedsReauth)
    }
}

// --------------------------------------------------------- status mapping

#[tokio::test]
async fn status_codes_map_to_typed_errors() {
    let server = MockServer::sequence(vec![
        MockResponse::new(403, fixture("error_403.json")),
        MockResponse::new(404, fixture("error_404.json")),
        MockResponse::new(502, "<html>Bad Gateway</html>"),
        MockResponse::new(400, r#"{"error":{"status":400,"message":"Invalid limit"}}"#),
        MockResponse::new(302, "").header("location", "http://127.0.0.1:1/elsewhere"),
        MockResponse::json("{ not json"),
    ])
    .await;
    let (client, tokens) = client_for(&server);

    match client.me().await {
        Err(ApiError::Forbidden { message }) => assert_eq!(message, "Insufficient client scope"),
        other => panic!("expected Forbidden, got {other:?}"),
    }
    assert!(matches!(client.me().await, Err(ApiError::NotFound)));
    match client.me().await {
        Err(ApiError::Status {
            status: 502,
            message,
        }) => assert!(message.contains("Bad Gateway")),
        other => panic!("expected Status 502, got {other:?}"),
    }
    match client.me().await {
        Err(ApiError::Status {
            status: 400,
            message,
        }) => assert_eq!(message, "Invalid limit"),
        other => panic!("expected Status 400, got {other:?}"),
    }
    // Redirects are never followed (a bearer token is attached).
    assert!(matches!(
        client.me().await,
        Err(ApiError::Status { status: 302, .. })
    ));
    match client.me().await {
        Err(ApiError::Decode { context, .. }) => assert_eq!(context, "GET /me"),
        other => panic!("expected Decode, got {other:?}"),
    }
    assert_eq!(server.hits(), 6);
    assert_eq!(tokens.refreshes(), 0);
    assert_eq!(
        client.quota_cooldown_remaining(),
        None,
        "only quota errors trip the cooldown"
    );
}

#[tokio::test]
async fn connection_failures_are_http_errors() {
    // Bind then drop to get a loopback port with nothing listening.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let (client, _) = client_at(&dead);
    assert!(matches!(client.me().await, Err(ApiError::Http(_))));
}

// --------------------------------------------------------------------- 429

#[tokio::test]
async fn plain_429_is_rate_limited_with_retry_after() {
    let server = MockServer::sequence(vec![
        MockResponse::new(429, fixture("error_429_rate_limit.json")).header("Retry-After", "7"),
        MockResponse::new(429, fixture("error_429_rate_limit.json")),
        MockResponse::new(429, "").header("Retry-After", "soon"),
        MockResponse::new(429, "Too Many Requests").header("retry-after", " 2.5 "),
        MockResponse::fixture("me.json"),
    ])
    .await;
    let (client, tokens) = client_for(&server);

    assert!(matches!(
        client.me().await,
        Err(ApiError::RateLimited {
            retry_after_secs: 7
        })
    ));
    // Missing or garbled header => default.
    assert!(matches!(
        client.me().await,
        Err(ApiError::RateLimited {
            retry_after_secs: 5
        })
    ));
    assert!(matches!(
        client.me().await,
        Err(ApiError::RateLimited {
            retry_after_secs: 5
        })
    ));
    assert!(matches!(
        client.me().await,
        Err(ApiError::RateLimited {
            retry_after_secs: 3
        })
    ));

    // A plain rate limit does not trip the cooldown, is not retried by the
    // client, and the next call goes straight to the network.
    assert_eq!(client.quota_cooldown_remaining(), None);
    assert_eq!(server.hits(), 4);
    client.me().await.unwrap();
    assert_eq!(server.hits(), 5);
    assert_eq!(tokens.refreshes(), 0);
}

#[tokio::test]
async fn quota_exceeded_429_is_distinguished_in_every_body_variant() {
    for (body, header, expected) in [
        (fixture(QUOTA_BODY), Some("120"), 120),
        (fixture("error_429_quota_nested.json"), Some("60"), 60),
        (r#"{"reason":"QUOTA_EXCEEDED"}"#.to_string(), None, 300),
        (
            r#"{"error":{"reason":"quota_exceeded"}}"#.to_string(),
            Some("garbage"),
            300,
        ),
    ] {
        let mut response = MockResponse::new(429, body.clone());
        if let Some(value) = header {
            response = response.header("Retry-After", value);
        }
        let server = MockServer::always(response).await;
        let (client, _) = client_for(&server);
        match client.me().await {
            Err(ApiError::QuotaExceeded { retry_after_secs }) => {
                assert_eq!(retry_after_secs, expected, "{body}")
            }
            other => panic!("expected QuotaExceeded for {body}, got {other:?}"),
        }
        assert_eq!(server.hits(), 1, "a 429 is never retried by the client");
        assert!(client.quota_cooldown_remaining().is_some());
    }
}

#[tokio::test]
async fn quota_cooldown_short_circuits_without_network_and_expires() {
    let server = MockServer::sequence(vec![
        MockResponse::new(429, fixture(QUOTA_BODY)).header("Retry-After", "120"),
        MockResponse::fixture("me.json"),
        MockResponse::fixture("me.json"),
    ])
    .await;
    let clock = FakeClock::new();
    let (client, tokens) = client_for(&server);
    let client = client.with_clock({
        let clock = clock.clone();
        move || clock.now()
    });
    assert_eq!(client.quota_cooldown_remaining(), None);

    assert!(matches!(
        client.me().await,
        Err(ApiError::QuotaExceeded {
            retry_after_secs: 120
        })
    ));
    assert_eq!(server.hits(), 1);
    assert_eq!(
        client.quota_cooldown_remaining(),
        Some(Duration::from_secs(120))
    );

    // While cooling down: every kind of request fails fast, no socket, no token fetch.
    let accesses = tokens.accesses();
    clock.advance(Duration::from_millis(30_500));
    assert!(matches!(
        client.me().await,
        Err(ApiError::QuotaExceeded {
            retry_after_secs: 90
        })
    ));
    assert!(matches!(
        client.raw_get("/me").await,
        Err(ApiError::QuotaExceeded { .. })
    ));
    assert!(matches!(
        client.library_save(&uris("track", 3)).await,
        Err(ApiError::QuotaExceeded { .. })
    ));
    assert!(
        matches!(
            client.clone().search("x", &[EntityKind::Track], 5, 0).await,
            Err(ApiError::QuotaExceeded { .. })
        ),
        "clones share the cooldown"
    );
    assert_eq!(server.hits(), 1, "no network hit during the cooldown");
    assert_eq!(
        tokens.accesses(),
        accesses,
        "no token fetched during the cooldown"
    );
    assert_eq!(
        client.quota_cooldown_remaining(),
        Some(Duration::from_millis(89_500))
    );

    // Just before the deadline it still holds ...
    clock.advance(Duration::from_millis(89_499));
    assert!(matches!(
        client.me().await,
        Err(ApiError::QuotaExceeded {
            retry_after_secs: 1
        })
    ));
    assert_eq!(server.hits(), 1);

    // ... and at the deadline requests flow again.
    clock.advance(Duration::from_millis(1));
    assert_eq!(client.quota_cooldown_remaining(), None);
    client.me().await.unwrap();
    assert_eq!(server.hits(), 2);
    client.me().await.unwrap();
    assert_eq!(server.hits(), 3);
}

#[tokio::test]
async fn quota_cooldown_can_be_cleared_and_stops_chunked_operations() {
    let server = MockServer::sequence(vec![
        MockResponse::empty(200),
        MockResponse::new(429, fixture(QUOTA_BODY)).header("Retry-After", "30"),
        MockResponse::fixture("me.json"),
    ])
    .await;
    let (client, _) = client_for(&server);

    // Second of three chunks hits the quota: the third is never sent.
    assert!(matches!(
        client.library_save(&uris("track", 95)).await,
        Err(ApiError::QuotaExceeded {
            retry_after_secs: 30
        })
    ));
    assert_eq!(server.hits(), 2);
    assert!(
        client
            .quota_cooldown_remaining()
            .is_some_and(|left| left <= Duration::from_secs(30))
    );

    client.clear_quota_cooldown();
    assert_eq!(client.quota_cooldown_remaining(), None);
    client.me().await.unwrap();
    assert_eq!(server.hits(), 3);
}

// ----------------------------------------------------------------- raw_get

#[tokio::test]
async fn raw_get_fetches_relative_paths() {
    let server = MockServer::sequence(vec![
        MockResponse::fixture("me.json"),
        MockResponse::fixture("my_playlists.json"),
        MockResponse::empty(204),
    ])
    .await;
    let (client, _) = client_for(&server);

    let me = client.raw_get("/me").await.unwrap();
    assert_eq!(me["id"], "fake_user_1");
    let playlists = client.raw_get("me/playlists?limit=5").await.unwrap();
    assert_eq!(playlists["total"], 2);
    assert_eq!(
        client.raw_get("/me/player/devices").await.unwrap(),
        serde_json::Value::Null
    );

    let requests = server.requests();
    assert_eq!(requests[0].target, "/me");
    assert_eq!(requests[1].target, "/me/playlists?limit=5");
    assert!(
        requests
            .iter()
            .all(|r| r.method == "GET" && r.header("authorization") == Some("Bearer token-0"))
    );
}

#[tokio::test]
async fn raw_get_rejects_absolute_urls_before_touching_token_or_network() {
    // A second server plays the "other host" a token must never reach.
    let api = MockServer::always(MockResponse::fixture("me.json")).await;
    let other = MockServer::always(MockResponse::fixture("me.json")).await;
    let (client, tokens) = client_for(&api);
    let other_host = other.base_url();
    let other_authority = other_host.trim_start_matches("http://").to_owned();

    for bad in [
        format!("{other_host}/me"),
        format!("//{other_authority}/me"),
        format!("{other_authority}/me"),
        format!("token@{other_authority}/me"),
        format!("\\\\{other_authority}\\me"),
        "https://api.spotify.com/v1/me".to_string(),
        "http://evil.example/me".to_string(),
        "/../admin".to_string(),
        "/%2e%2e/admin".to_string(),
        "/me#x".to_string(),
        "/me /playlists".to_string(),
        String::new(),
    ] {
        let result = client.raw_get(&bad).await;
        assert!(
            matches!(result, Err(ApiError::InvalidRequest(_))),
            "{bad:?} must be rejected, got {result:?}"
        );
    }
    assert_eq!(api.hits(), 0);
    assert_eq!(other.hits(), 0, "nothing may ever reach another host");
    assert_eq!(
        tokens.accesses(),
        0,
        "rejected before a token is even fetched"
    );
}

#[tokio::test]
async fn quota_cooldown_is_shared_between_clients_through_a_file() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("sp-api-cooldown-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let file = dir.join("quota_cooldown");

    let server = MockServer::sequence(vec![
        MockResponse::new(429, fixture(QUOTA_BODY)).header("Retry-After", "120"),
        MockResponse::fixture("me.json"),
    ])
    .await;
    // Two clients standing in for two frontend processes.
    let (first, _) = client_for(&server);
    let first = first.with_cooldown_file(&file);
    let (second, second_tokens) = client_for(&server);
    let second = second.with_cooldown_file(&file);

    assert!(matches!(
        first.me().await,
        Err(ApiError::QuotaExceeded {
            retry_after_secs: 120
        })
    ));
    assert_eq!(server.hits(), 1);

    // The second one backs off without spending a request or a token.
    let remaining = second.quota_cooldown_remaining().expect("shared cooldown");
    assert!(remaining > Duration::from_secs(110) && remaining <= Duration::from_secs(120));
    assert!(matches!(
        second.me().await,
        Err(ApiError::QuotaExceeded { .. })
    ));
    assert_eq!(server.hits(), 1);
    assert_eq!(second_tokens.accesses(), 0);

    // Clearing removes the file, so a client started later is not held back.
    first.clear_quota_cooldown();
    assert!(!file.exists());
    let (third, _) = client_for(&server);
    let third = third.with_cooldown_file(&file);
    assert_eq!(third.quota_cooldown_remaining(), None);
    assert!(third.me().await.is_ok());
    assert_eq!(server.hits(), 2);
    std::fs::remove_dir_all(&dir).unwrap();
}
