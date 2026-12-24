# Web API fixtures — SYNTHETIC

**Every JSON file in this directory is synthetic.** No logged-in session was
available when `sp-api` was written, so these samples were written by hand to
follow the December 2026 Personal-tier schema rules from `docs/ARCHITECTURE.md`
§3.3 (playlist collections use `items`, playlist entries use `item`, unified
`/me/library`, ...). All ids, names, hosts and ISRC/UPC codes are obviously fake
(`FAKEtrack1`, `fake_user_1`, `images.example.invalid`).

They exist so the DTO tests in `crates/sp-api/tests/fixtures.rs` are
deterministic and offline. They are **not** evidence of what Spotify returns.

## Replace them with real captures

Record real responses with the debug CLI and overwrite the matching file:

```bash
cargo run -p dino-spotify-cli -- raw /me                          > fixtures/web-api/me.json
cargo run -p dino-spotify-cli -- raw "/me/playlists?limit=5"      > fixtures/web-api/my_playlists.json
cargo run -p dino-spotify-cli -- raw "/search?q=test&type=track&limit=2&best_match=true" > fixtures/web-api/search.json
```

Then re-run `cargo test -p dino-spotify-api` and adjust the DTOs / assertions to what the
real payloads contain (in particular the shape of `best_match` in search
results, which is kept as raw JSON until a capture pins it down).

## Sanitize before committing

Real captures **must** be scrubbed first:

- no e-mail addresses (drop the `email` field entirely);
- no real user ids, display names or profile URLs (`id`, `uri`, `href`,
  `external_urls`, `owner`, `added_by`) — replace with `fake_user_N`;
- no access/refresh tokens, `Authorization` headers, client ids or Soloist API keys;
- no device ids (`/me/player/devices`) — replace with `FAKEdevice...`;
- no private playlist names/descriptions you would not publish.

## Files

| File | Endpoint | Notes |
| :--- | :--- | :--- |
| `me.json`, `me_minimal.json` | `GET /me` | minimal: null `display_name` / `images` |
| `search.json`, `search_tracks_only.json` | `GET /search` | null entries in `playlists` / `episodes`; `best_match` shape is a guess |
| `playlist.json`, `playlist_minimal.json` | `GET /playlists/{id}` | entries: track, episode, `null` item, unknown item type, local file |
| `playlist_items.json` | `GET /playlists/{id}/items` | paged |
| `my_playlists.json` | `GET /me/playlists` | `items` is the `{href,total}` stub; null entry; null `images` |
| `snapshot.json` | playlist mutations | |
| `album.json`, `album_minimal.json` | `GET /albums/{id}` | minimal: unknown `album_type` / precision, null `artists` |
| `artist.json`, `artist_minimal.json` | `GET /artists/{id}` | |
| `artist_albums.json` | `GET /artists/{id}/albums` | includes an unknown `album_group` |
| `track.json`, `track_minimal.json` | `GET /tracks/{id}` | |
| `recently_played.json` | `GET /me/player/recently-played` | null and unknown-type `context` |
| `top_tracks.json`, `top_artists.json` | `GET /me/top/{type}` | |
| `followed_artists.json`, `followed_artists_last.json` | `GET /me/following?type=artist` | cursor paging |
| `devices.json` | `GET /me/player/devices` | unknown device type, null id, null entry |
| `library_contains.json` | `GET /me/library/contains` | |
| `error_*.json` | error bodies | `429` quota (two nestings) vs plain rate limit |
