//! Deserialization of every DTO from the (synthetic) fixtures in
//! `fixtures/web-api/`, including missing-optional and unknown-enum variants.

mod support;

use serde::de::DeserializeOwned;
use sp_api::{
    Album, AlbumGroup, AlbumType, Artist, CursorPage, DatePrecision, DeviceType, DevicesResponse,
    FollowedArtistsResponse, Page, PlayHistory, PlayableItem, Playlist, PlaylistEntry,
    SearchResults, SnapshotResponse, Track, User,
};
use sp_core::EntityKind;
use support::fixture;

fn load<T: DeserializeOwned>(name: &str) -> T {
    serde_json::from_str(&fixture(name))
        .unwrap_or_else(|e| panic!("{name} failed to deserialize: {e}"))
}

#[test]
fn every_fixture_is_valid_json_and_free_of_secrets() {
    let mut count = 0;
    for entry in std::fs::read_dir(support::FIXTURE_DIR).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        count += 1;
        let text = std::fs::read_to_string(&path).unwrap();
        serde_json::from_str::<serde_json::Value>(&text)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let lower = text.to_ascii_lowercase();
        for banned in [
            "\"email\"",
            "access_token",
            "refresh_token",
            "bearer ",
            "@gmail",
            "client_secret",
        ] {
            assert!(
                !lower.contains(banned),
                "{} contains {banned:?}",
                path.display()
            );
        }
    }
    assert!(count >= 25, "expected the full fixture set, found {count}");
    assert!(
        std::path::Path::new(support::FIXTURE_DIR)
            .join("README.md")
            .exists()
    );
}

#[test]
fn me() {
    let me: User = load("me.json");
    assert_eq!(me.id.as_deref(), Some("fake_user_1"));
    assert_eq!(me.display_name.as_deref(), Some("Fake User 1"));
    assert_eq!(me.product.as_deref(), Some("premium"));
    assert_eq!(me.country.as_deref(), Some("ZZ"));
    assert_eq!(me.kind, EntityKind::User);
    assert_eq!(me.followers.as_ref().unwrap().total, Some(3));
    assert_eq!(me.images.as_ref().unwrap().len(), 2);
    assert_eq!(me.spotify_uri().unwrap().kind(), EntityKind::User);

    let minimal: User = load("me_minimal.json");
    assert_eq!(minimal.id.as_deref(), Some("fake_user_2"));
    assert_eq!(minimal.display_name, None);
    assert_eq!(minimal.images, None);
    assert_eq!(minimal.product, None);
    assert_eq!(minimal.followers, None);
}

#[test]
fn search() {
    let results: SearchResults = load("search.json");

    let tracks = results.tracks.unwrap();
    assert_eq!(tracks.items.len(), 2);
    assert_eq!(tracks.total, Some(42));
    assert_eq!(tracks.limit, Some(2));
    assert_eq!(tracks.offset, Some(0));
    assert!(tracks.next.is_some());
    assert_eq!(tracks.next_offset(), Some(2));
    let track = &tracks.items[0];
    assert_eq!(track.name, "Synthetic Track 1");
    assert_eq!(
        track.artist_line(),
        "Synthetic Artist 1, Synthetic Artist 2"
    );
    assert_eq!(track.album.as_ref().unwrap().name, "Synthetic Album 1");
    assert_eq!(
        track.spotify_uri().unwrap().to_string(),
        "spotify:track:FAKEtrack1"
    );

    let albums = results.albums.unwrap();
    assert_eq!(albums.items[1].album_type, Some(AlbumType::Single));
    assert_eq!(albums.next_offset(), None);

    assert_eq!(results.artists.unwrap().items[0].popularity, Some(41));

    // Null entries in a page are dropped, not fatal.
    let playlists = results.playlists.unwrap();
    assert_eq!(playlists.items.len(), 2);
    assert_eq!(playlists.items[0].total_items(), Some(3));
    assert!(playlists.items[0].items.as_ref().unwrap().items.is_empty());
    assert_eq!(playlists.items[1].images, None);
    assert_eq!(playlists.items[1].description, None);

    assert_eq!(
        results.shows.unwrap().items[0].publisher.as_deref(),
        Some("Fixture Publishing")
    );
    assert_eq!(results.episodes.unwrap().items.len(), 1);
    let audiobooks = results.audiobooks.unwrap();
    assert_eq!(audiobooks.items[0].authors[0].name, "Fake Author");
    assert_eq!(audiobooks.items[0].kind, EntityKind::Audiobook);
    assert!(results.best_match.is_some());

    // Only the requested types are present.
    let partial: SearchResults = load("search_tracks_only.json");
    assert_eq!(partial.tracks.unwrap().items.len(), 1);
    assert!(partial.albums.is_none() && partial.artists.is_none() && partial.playlists.is_none());
    assert!(partial.shows.is_none() && partial.episodes.is_none() && partial.audiobooks.is_none());
    assert!(partial.best_match.is_none());
}

fn assert_playlist_entries(entries: &[PlaylistEntry]) {
    // track, episode, null item, unknown item type, local file
    assert_eq!(entries.len(), 5);

    let track = entries[0]
        .item
        .as_ref()
        .unwrap()
        .as_track()
        .expect("first entry is a track");
    assert_eq!(track.id.as_deref(), Some("FAKEtrack1"));
    assert_eq!(
        entries[0].added_by.as_ref().unwrap().id.as_deref(),
        Some("fake_user_1")
    );
    assert_eq!(entries[0].added_at.as_deref(), Some("2026-05-01T10:00:00Z"));

    let episode = entries[1]
        .item
        .as_ref()
        .unwrap()
        .as_episode()
        .expect("second entry is an episode");
    assert_eq!(episode.show.as_ref().unwrap().name, "Synthetic Show 1");
    assert_eq!(
        entries[1]
            .item
            .as_ref()
            .unwrap()
            .spotify_uri()
            .unwrap()
            .kind(),
        EntityKind::Episode
    );

    assert!(entries[2].item.is_none(), "null item is tolerated");

    assert_eq!(
        entries[3].item,
        Some(PlayableItem::Unknown {
            kind: Some("hologram".into())
        })
    );
    assert_eq!(entries[3].item.as_ref().unwrap().name(), None);

    let local = entries[4].item.as_ref().unwrap();
    let local_track = local.as_track().unwrap();
    assert_eq!(local_track.id, None);
    assert_eq!(local_track.is_local, Some(true));
    assert_eq!(local_track.artists[0].id, None);
    assert_eq!(local_track.album.as_ref().unwrap().album_type, None);
    assert!(local.uri().unwrap().starts_with("spotify:local:"));
    assert_eq!(
        local.spotify_uri(),
        None,
        "local files are not catalog URIs"
    );
    assert_eq!(entries[4].added_by, None);
}

#[test]
fn playlist_uses_items_and_item() {
    let raw: serde_json::Value = serde_json::from_str(&fixture("playlist.json")).unwrap();
    assert!(
        raw.get("tracks").is_none(),
        "2026 schema: the collection is called items"
    );
    assert!(
        raw["items"]["items"][0].get("track").is_none(),
        "2026 schema: the entry payload is called item"
    );
    assert!(raw["items"]["items"][0].get("item").is_some());

    let playlist: Playlist = load("playlist.json");
    assert_eq!(playlist.id.as_deref(), Some("FAKEplaylist1"));
    assert_eq!(playlist.name, "Synthetic Playlist 1");
    assert_eq!(playlist.snapshot_id.as_deref(), Some("FAKEsnapshot1"));
    assert_eq!(
        playlist.owner.as_ref().unwrap().display_name.as_deref(),
        Some("Fake User 1")
    );
    assert_eq!(playlist.public, Some(false));
    assert_eq!(playlist.kind, EntityKind::Playlist);
    assert_eq!(playlist.total_items(), Some(5));
    assert_playlist_entries(&playlist.items.as_ref().unwrap().items);

    let minimal: Playlist = load("playlist_minimal.json");
    assert_eq!(minimal.name, "Bare Playlist");
    assert_eq!(minimal.snapshot_id.as_deref(), Some("FAKEsnapshot9"));
    assert_eq!(minimal.items, None);
    assert_eq!(minimal.owner, None);
    assert_eq!(minimal.images, None);
    assert_eq!(minimal.uri, None);
    assert_eq!(minimal.kind, EntityKind::Unknown);
    assert_eq!(minimal.total_items(), None);
}

#[test]
fn a_legacy_tracks_collection_is_not_mistaken_for_items() {
    // The pre-2026 shape must not silently populate the new fields.
    let legacy = r#"{"id":"FAKEplaylist1","name":"Old","tracks":{"total":1,"items":[{"track":{"type":"track","id":"FAKEtrack1"}}]}}"#;
    let playlist: Playlist = serde_json::from_str(legacy).unwrap();
    assert_eq!(playlist.items, None);
    let entry: PlaylistEntry =
        serde_json::from_str(r#"{"track":{"type":"track","id":"FAKEtrack1"}}"#).unwrap();
    assert_eq!(entry.item, None);
}

#[test]
fn playlist_items_page() {
    let page: Page<PlaylistEntry> = load("playlist_items.json");
    assert_eq!(page.total, Some(12));
    assert_eq!(page.limit, Some(5));
    assert_eq!(page.next_offset(), Some(5));
    assert_playlist_entries(&page.items);
}

#[test]
fn my_playlists() {
    let page: Page<Playlist> = load("my_playlists.json");
    assert_eq!(page.items.len(), 2, "null entry dropped");
    assert_eq!(page.total, Some(2));
    assert_eq!(page.items[0].total_items(), Some(3));
    assert_eq!(page.items[0].snapshot_id.as_deref(), Some("FAKEsnapshot1"));
    assert_eq!(page.items[1].public, None);
    assert_eq!(page.items[1].images, None);
    assert_eq!(page.items[1].spotify_uri().unwrap().id(), "FAKEplaylist2");
}

#[test]
fn snapshot() {
    let snapshot: SnapshotResponse = load("snapshot.json");
    assert_eq!(snapshot.snapshot_id.as_deref(), Some("FAKEsnapshot2"));
    assert_eq!(
        serde_json::from_str::<SnapshotResponse>("{}").unwrap(),
        SnapshotResponse::default()
    );
}

#[test]
fn album() {
    let album: Album = load("album.json");
    assert_eq!(album.id.as_deref(), Some("FAKEalbum1"));
    assert_eq!(album.album_type, Some(AlbumType::Compilation));
    assert_eq!(album.album_group, None);
    assert_eq!(album.label.as_deref(), Some("Fixture Records"));
    assert_eq!(
        album.external_ids.as_ref().unwrap().upc.as_deref(),
        Some("000000000001")
    );
    assert_eq!(
        album.available_markets.as_deref(),
        Some(&["ZZ".to_string(), "XX".to_string()][..])
    );
    assert_eq!(
        album.restrictions.as_ref().unwrap().reason.as_deref(),
        Some("market")
    );
    assert_eq!(album.release_date_precision, Some(DatePrecision::Day));
    assert_eq!(album.popularity, Some(33));
    assert_eq!(
        album.copyrights.as_ref().unwrap()[0].kind.as_deref(),
        Some("C")
    );
    assert_eq!(album.images.as_ref().unwrap()[0].width, Some(640));
    let tracks = album.tracks.as_ref().unwrap();
    assert_eq!(tracks.items.len(), 2, "null track dropped");
    assert_eq!(tracks.items[1].track_number, Some(2));
    assert_eq!(
        tracks.items[0].album, None,
        "simplified tracks carry no album"
    );

    let minimal: Album = load("album_minimal.json");
    assert_eq!(minimal.name, "Bare Album");
    assert_eq!(minimal.album_type, Some(AlbumType::Unknown));
    assert_eq!(minimal.release_date_precision, Some(DatePrecision::Unknown));
    assert!(minimal.artists.is_empty());
    assert_eq!(minimal.available_markets, None);
    assert_eq!(minimal.label, None);
    assert_eq!(minimal.external_ids, None);
    assert_eq!(minimal.restrictions, None);
    assert_eq!(minimal.images, None);
    assert_eq!(minimal.popularity, None);
    assert_eq!(minimal.tracks, None);
}

#[test]
fn artist() {
    let artist: Artist = load("artist.json");
    assert_eq!(artist.name, "Synthetic Artist 1");
    assert_eq!(artist.genres.as_ref().unwrap().len(), 2);
    assert_eq!(artist.followers.as_ref().unwrap().total, Some(1001));
    assert_eq!(artist.popularity, Some(41));
    assert_eq!(artist.spotify_uri().unwrap().kind(), EntityKind::Artist);

    let minimal: Artist = load("artist_minimal.json");
    assert_eq!(minimal.name, "Bare Artist");
    assert_eq!(minimal.images, None);
    assert_eq!(minimal.genres, None);
    assert_eq!(minimal.popularity, None);
    assert_eq!(minimal.followers, None);
}

#[test]
fn artist_albums_carry_album_group() {
    let page: Page<Album> = load("artist_albums.json");
    let groups: Vec<Option<AlbumGroup>> = page.items.iter().map(|a| a.album_group).collect();
    assert_eq!(
        groups,
        vec![
            Some(AlbumGroup::Album),
            Some(AlbumGroup::Single),
            Some(AlbumGroup::AppearsOn),
            Some(AlbumGroup::Unknown)
        ]
    );
    assert_eq!(page.items[3].album_type, Some(AlbumType::Unknown));
    assert_eq!(page.total, Some(4));
}

#[test]
fn track() {
    let track: Track = load("track.json");
    assert_eq!(track.id.as_deref(), Some("FAKEtrack1"));
    assert_eq!(track.duration_ms, Some(201_000));
    assert_eq!(
        track.external_ids.as_ref().unwrap().isrc.as_deref(),
        Some("ZZFAK2600001")
    );
    assert_eq!(track.available_markets.as_ref().unwrap().len(), 1);
    assert_eq!(
        track.restrictions.as_ref().unwrap().reason.as_deref(),
        Some("explicit")
    );
    assert_eq!(track.popularity, Some(51));
    assert_eq!(track.is_playable, Some(true));
    assert_eq!(track.kind, EntityKind::Track);

    let minimal: Track = load("track_minimal.json");
    assert_eq!(minimal.name, "Bare Track");
    assert!(minimal.artists.is_empty());
    assert_eq!(minimal.album, None);
    assert_eq!(minimal.duration_ms, None);
    assert_eq!(minimal.available_markets, None);
    assert_eq!(minimal.external_ids, None);
    assert_eq!(minimal.restrictions, None);
    assert_eq!(minimal.popularity, None);
    assert_eq!(minimal.kind, EntityKind::Unknown);
    assert_eq!(minimal.artist_line(), "");

    // Entirely empty objects and explicit nulls are survivable too.
    let empty: Track = serde_json::from_str("{}").unwrap();
    assert_eq!(empty, Track::default());
    let nulls: Track = serde_json::from_str(r#"{"id":null,"name":null,"type":null,"artists":null,"available_markets":null,"album":null}"#).unwrap();
    assert_eq!(nulls, Track::default());
}

#[test]
fn recently_played() {
    let page: CursorPage<PlayHistory> = load("recently_played.json");
    assert_eq!(page.items.len(), 3);
    assert_eq!(page.limit, Some(2));
    assert_eq!(page.after(), Some("1767000300000"));
    assert_eq!(
        page.cursors.as_ref().unwrap().before.as_deref(),
        Some("1767000000000")
    );
    assert_eq!(
        page.items[0].played_at.as_deref(),
        Some("2026-12-20T09:05:00.000Z")
    );
    assert_eq!(
        page.items[0].track.as_ref().unwrap().name,
        "Synthetic Track 1"
    );
    let context = page.items[0].context.as_ref().unwrap();
    assert_eq!(context.kind, EntityKind::Playlist);
    assert_eq!(context.spotify_uri().unwrap().id(), "FAKEplaylist1");
    assert_eq!(page.items[1].context, None);
    // Unknown context type and a non-catalog URI.
    let odd = page.items[2].context.as_ref().unwrap();
    assert_eq!(odd.kind, EntityKind::Unknown);
    assert_eq!(odd.spotify_uri(), None);
}

#[test]
fn top_items() {
    let tracks: Page<Track> = load("top_tracks.json");
    assert_eq!(tracks.items.len(), 2);
    assert_eq!(tracks.total, Some(50));
    assert_eq!(tracks.next_offset(), Some(2));
    let artists: Page<Artist> = load("top_artists.json");
    assert_eq!(artists.items[1].name, "Synthetic Artist 2");
    assert_eq!(artists.next_offset(), None);
}

#[test]
fn followed_artists_cursor_paging() {
    let first: FollowedArtistsResponse = load("followed_artists.json");
    assert_eq!(first.artists.items.len(), 2);
    assert_eq!(first.artists.total, Some(5));
    assert_eq!(first.artists.after(), Some("FAKEartist2"));
    let last: FollowedArtistsResponse = load("followed_artists_last.json");
    assert_eq!(last.artists.items.len(), 1);
    assert_eq!(last.artists.after(), None);
    let empty: FollowedArtistsResponse = serde_json::from_str(r#"{"artists":null}"#).unwrap();
    assert!(empty.artists.items.is_empty());
}

#[test]
fn devices() {
    let response: DevicesResponse = load("devices.json");
    assert_eq!(response.devices.len(), 3, "null entry dropped");
    assert_eq!(response.devices[0].device_type, DeviceType::Computer);
    assert_eq!(response.devices[0].is_active, Some(true));
    assert_eq!(response.devices[0].volume_percent, Some(80));
    assert_eq!(response.devices[1].device_type, DeviceType::Speaker);
    let odd = &response.devices[2];
    assert_eq!(odd.device_type, DeviceType::Unknown);
    assert_eq!(odd.id, None);
    assert_eq!(odd.volume_percent, None);
    assert_eq!(odd.supports_volume, None);
    assert_eq!(
        serde_json::from_str::<DeviceType>("\"TV\"").unwrap(),
        DeviceType::Tv
    );
}

#[test]
fn library_contains() {
    let flags: Vec<bool> = load("library_contains.json");
    assert_eq!(flags, vec![true, false, true]);
}

#[test]
fn dtos_round_trip_through_serialize() {
    let playlist: Playlist = load("playlist.json");
    let again: Playlist = serde_json::from_value(serde_json::to_value(&playlist).unwrap()).unwrap();
    assert_eq!(again, playlist);
    let results: SearchResults = load("search.json");
    let again: SearchResults =
        serde_json::from_value(serde_json::to_value(&results).unwrap()).unwrap();
    assert_eq!(again, results);
}
