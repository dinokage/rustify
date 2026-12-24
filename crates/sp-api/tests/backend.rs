//! The core-facing backend, against the in-process mock server (offline).

mod support;

use std::time::Duration;

use sp_api::backend;
use sp_core::{ApiData, ApiRequest, ApiRequestKind, ApiResponse, EntityKind};
use support::{MockResponse, MockServer, client_for, fixture};

async fn ask(backend: &mut backend::ApiBackend, id: u64, kind: ApiRequestKind) -> ApiResponse {
    backend
        .requests
        .send(ApiRequest { id, kind })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), backend.responses.recv())
        .await
        .expect("timed out waiting for the backend")
        .expect("backend stopped")
}

#[tokio::test]
async fn search_results_arrive_flattened_under_the_request_id() {
    let server = MockServer::always(MockResponse::fixture("search.json")).await;
    let (client, _) = client_for(&server);
    let mut backend = backend::spawn(client);

    let response = ask(
        &mut backend,
        7,
        ApiRequestKind::Search {
            query: "daft".into(),
        },
    )
    .await;
    assert_eq!(response.id, 7);
    let Ok(ApiData::Search(results)) = response.result else {
        panic!("expected search results, got {:?}", response.result);
    };
    assert_eq!(results.tracks.len(), 2);
    let track = &results.tracks[0];
    assert_eq!(track.kind, EntityKind::Track);
    assert!(track.uri.starts_with("spotify:track:"));
    assert!(!track.name.is_empty());
    assert!(!track.detail.is_empty(), "artists are joined into detail");

    let request = server.single();
    assert_eq!(request.line(), "GET /search");
    assert_eq!(
        request.query_value("type").as_deref(),
        Some("track,album,artist,playlist,show,episode,audiobook")
    );
    assert_eq!(request.query_value("limit").as_deref(), Some("10"));
}

#[tokio::test]
async fn a_playlist_opens_from_its_embedded_first_page() {
    let server = MockServer::always(MockResponse::fixture("playlist.json")).await;
    let (client, _) = client_for(&server);
    let mut backend = backend::spawn(client);

    let uri = "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M";
    let response = ask(
        &mut backend,
        1,
        ApiRequestKind::Collection {
            uri: uri.into(),
            offset: 0,
        },
    )
    .await;
    let Ok(ApiData::Collection(collection)) = response.result else {
        panic!("expected a collection, got {:?}", response.result);
    };
    assert_eq!(collection.uri, uri);
    assert_eq!(collection.kind, EntityKind::Playlist);
    assert!(!collection.name.is_empty());
    assert!(!collection.items.is_empty());
    // One request: the embedded page was used.
    assert_eq!(server.hits(), 1);
    assert_eq!(
        server.single().line(),
        "GET /playlists/37i9dQZF1DXcBWIGoYBM5M"
    );
}

#[tokio::test]
async fn a_later_page_is_fetched_from_the_items_endpoint() {
    let server = MockServer::always(MockResponse::fixture("playlist_items.json")).await;
    let (client, _) = client_for(&server);
    let mut backend = backend::spawn(client);

    let response = ask(
        &mut backend,
        2,
        ApiRequestKind::Collection {
            uri: "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M".into(),
            offset: 50,
        },
    )
    .await;
    assert!(matches!(response.result, Ok(ApiData::Collection(_))));
    let request = server.single();
    assert_eq!(
        request.line(),
        "GET /playlists/37i9dQZF1DXcBWIGoYBM5M/items"
    );
    assert_eq!(request.query_value("offset").as_deref(), Some("50"));
}

#[tokio::test]
async fn an_audiobook_opens_with_its_chapters_as_playable_episodes() {
    let body = r#"{"type":"audiobook","uri":"spotify:audiobook:7iHfbu1YPACw6oZPAFJtqe","name":"A Book",
        "authors":[{"name":"An Author"},{"name":"Another"}],"total_chapters":2,
        "images":[{"url":"https://i.scdn.co/image/abc","width":300,"height":300}],
        "chapters":{"total":2,"items":[
            {"type":"chapter","uri":"spotify:episode:0Q86acNRm6V9GYx55SXKwf","name":"One","chapter_number":0,"duration_ms":1000},
            {"type":"chapter","uri":null,"name":"Unplayable"}]}}"#;
    let server = MockServer::always(MockResponse::json(body)).await;
    let (client, _) = client_for(&server);
    let mut backend = backend::spawn(client);
    let response = ask(
        &mut backend,
        4,
        ApiRequestKind::Collection {
            uri: "spotify:audiobook:7iHfbu1YPACw6oZPAFJtqe".into(),
            offset: 0,
        },
    )
    .await;
    let Ok(ApiData::Collection(book)) = response.result else {
        panic!("expected a collection, got {:?}", response.result);
    };
    assert_eq!(book.kind, EntityKind::Audiobook);
    assert_eq!(
        (book.name.as_str(), book.detail.as_str()),
        ("A Book", "An Author, Another")
    );
    assert_eq!(book.image.as_deref(), Some("https://i.scdn.co/image/abc"));
    // The chapter without a URI is left out.
    assert_eq!(book.items.len(), 1);
    assert_eq!(book.items[0].kind, EntityKind::Episode);
    assert_eq!(book.items[0].duration_ms, Some(1000));
    assert_eq!(
        server.single().line(),
        "GET /audiobooks/7iHfbu1YPACw6oZPAFJtqe"
    );
}

#[tokio::test]
async fn an_exhausted_quota_is_reported_with_its_wait() {
    let server = MockServer::always(
        MockResponse::new(429, fixture("error_429_quota.json")).header("Retry-After", "120"),
    )
    .await;
    let (client, _) = client_for(&server);
    let mut backend = backend::spawn(client);

    let response = ask(&mut backend, 3, ApiRequestKind::Playlists).await;
    let failure = response.result.unwrap_err();
    assert_eq!(failure.quota_retry_after_secs, Some(120));
    assert_eq!(failure.auth, None);
    assert!(failure.message.contains("quota"));
}
