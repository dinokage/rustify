# System Architecture — `spotify-rust`

This document describes what is **built** (Phase 1), what is **planned**, and — in §6 — what is known to be wrong or undecided. Statements about Spotify's platform were checked against Spotify's published documentation on 2026-12-23 (§7) or against the installed `soloist 2.1.1.4`; anything not checked is marked *unverified*.

## 1. Architectural Style

A single Rust virtual workspace (`resolver = "3"`, `edition = "2024"`, MSRV `1.89`) with three kinds of parts:

1. **External playback daemon (`soloist`).** Spotify's official headless engine. It is user-installed, runs as its own process, plays to the OS audio device, and exposes a loopback WebSocket API. It is the single source of truth for playback state.
2. **Headless core (`CoreActor`, in `sp-core`).** One Tokio task that owns the `AppState`. It reduces backend events into state and turns user intents into backend commands. It performs **no I/O itself**: backends run in their own tasks and are reached only through channels carrying domain types.
3. **Dumb frontends (`sp-cli` today; `sp-tui`, `sp-gui` later).** They send typed `AppCommand`s over an `mpsc` channel and render immutable `Arc<AppState>` snapshots from a `watch` channel. They contain no protocol, URI, retry or toggle logic.

```text
        one process per frontend                    shared between processes
┌──────────────────────────────────────┐
│  frontend (sp-cli / sp-tui / sp-gui) │
│        │ AppCommand (mpsc)           │
│        ▼          ▲ Arc<AppState>    │
│  ┌───────────────────────┐ (watch)   │
│  │  CoreActor (sp-core)  │           │
│  └───┬───────────────▲───┘           │
│      │ PlayerCommand │ PlayerEvent   │
│      ▼               │               │          ┌──────────────────────┐
│  ┌───────────────────────┐   loopback WebSocket │   soloist daemon     │
│  │ sp-soloist supervisor ├──────────────────────►  (one per data dir)  │
│  └───────────────────────┘           │          └──────────────────────┘
│  ┌───────────────────────┐   HTTPS   │          ┌──────────────────────┐
│  │   sp-api + sp-auth    ├──────────────────────►   Spotify Web API    │
│  └──────────┬────────────┘           │          └──────────────────────┘
│             │ refresh token          │          ┌──────────────────────┐
│             └───────────────────────────────────►  OS keyring (shared) │
│  ┌───────────────────────┐           │          ├──────────────────────┤
│  │ sp-cache (Phase 2)    ├──────────────────────►  SQLite WAL (shared) │
│  └───────────────────────┘           │          └──────────────────────┘
└──────────────────────────────────────┘
```

### What "two frontends, one session" really means

An earlier revision described a single `CoreActor` shared by the TUI and the GUI. That is only possible inside one process. Run as separate programs, **each frontend embeds its own core**, and what they share is everything on the right of the diagram:

- the **Soloist daemon** — its WebSocket accepts several clients and broadcasts snapshots and updates to all of them, so every core converges on the same playback state;
- the **OS keyring** entry holding the refresh token;
- the **SQLite cache** (WAL mode allows concurrent readers and one writer).

Sharing those across processes creates coordination problems that a single in-process actor would not have (daemon ownership, token refresh races, duplicate history rows). They are listed in §6 and must be solved before the TUI and GUI are run side by side.

### Why the core does not do I/O

The earlier text said one task "owns Soloist WS I/O, Web API HTTP calls, SQLite cache and lyrics fetching". Awaiting an HTTP request inside the actor loop would freeze playback state updates for the duration of the request. The rule is instead: **the actor never awaits anything slower than a channel send.** Long work runs in a spawned task that reports back with an event.

---

## 2. Cargo Workspace & Crate DAG

```text
sp-core  ◄── sp-soloist ◄─┐
   ▲                      ├── sp-cli
   ├──── sp-auth ◄── sp-api ◄┘
```

### Implemented crates

| Crate | Responsibility | Depends on |
| :--- | :--- | :--- |
| `sp-core` | Domain models (`Track`, `Playback`, `AudioQuality`, `RepeatMode`, `PositionAnchor`, `Queue`), `SpotifyUri` parsing, `AppCommand` / `PlayerCommand` / `PlayerEvent`, `AppState` and its pure reducer, `CoreActor` / `CoreHandle`, `Config` and well-known paths | — |
| `sp-soloist` | Binary and data-dir resolution, `ws.addr`/`ws.port` discovery, loopback guard, attach-or-spawn supervisor with backoff, WebSocket client, wire DTOs and their conversion to `sp-core` types | `sp-core` |
| `sp-auth` | PKCE login with a loopback callback listener, keyring-backed secret store, `auth_meta.json`, single-flight refresh (per process, plus a file lock across processes), 180-day expiry tracking | `sp-core` |
| `sp-api` | Typed Personal-tier Web API client: bearer injection, one retry after `401`, `429` classification and quota cooldown, URI batching, defensive DTOs, `raw_get` | `sp-core`, `sp-auth` (optional feature, on by default) |
| `sp-app` | Composition root shared by the frontends: `load_config` (with the `.env` lookup), `auth_manager`, `api_client`, `covers` (cover images from `i.scdn.co` only, kept on disk), and `start`, which wires Soloist and the data backend (Web API behind the cache, lyrics beside it) to a `CoreActor` and returns the `CoreHandle` | `sp-core`, `sp-soloist`, `sp-auth`, `sp-api`, `sp-cache`, `sp-lyrics` |
| `sp-cache` | SQLite store (`rusqlite`, bundled, WAL): one key → text table, used to keep the last answer to slow Web API requests and lyrics. The planned playlist diffing, FTS5 index and play history are not built (§3.7) | — |
| `sp-lyrics` | LRCLIB client (exact lookup, then search) and LRC parser | `sp-core` |
| `sp-os` | Media keys and the system's Now Playing display through `souvlaki` 0.9.3. macOS only; elsewhere `MediaKeys::start` reports `Unsupported` | `sp-core` |
| `sp-cli` | Debug harness: `status`, `watch`, playback commands, `queue`, `login`/`logout`, `search`, `raw`, `check`, `devices`, `transfer`, `daemon` | all of the above |
| `sp-gui` | Desktop UI (`eframe` / `egui` 0.38.1, wgpu). First cut with the same tabs, sidebar and player as the TUI, real cover images, and media keys (§3.9) | `sp-core`, `sp-app`, `sp-os` |
| `sp-tui` | Terminal UI (`ratatui`, `crossterm`): playlists, search, playlist / album / artist contents, queue, player bar. First cut — no cover art, lyrics or media keys yet (§3.6) | `sp-core`, `sp-app` |

**Boundary rules**

- `sp-core` may depend on `tokio` (channels, `select!`), `serde`, `thiserror`, `tracing` and `directories`. It must not depend on `reqwest`, `tokio-tungstenite`, `keyring`, `rusqlite` or any UI crate, and must not open sockets or files. (`directories` only computes paths; `now_unix_ms()` only reads the clock.)
- **Wire formats stay out of `sp-core`.** Soloist's JSON shapes live in `sp-soloist::protocol`, Web API shapes in `sp-api::models`. `sp-core` holds flattened, backend-agnostic models. (The first draft of `sp-core` mixed the two and could not represent real frames.)
- `sp-api` reaches tokens through its own `TokenSource` trait; the `sp_auth::AuthManager` implementation sits behind the `sp-auth` cargo feature so the client can be tested without it.

### Planned crates

| Phase | Crate | Purpose |
| :--- | :--- | :--- |

### Dependencies

In use (versions resolved in `Cargo.lock`):

| Responsibility | Crate | Notes |
| :--- | :--- | :--- |
| Async runtime | `tokio` 1 (`full`) | One multi-threaded runtime per process |
| HTTP | `reqwest` 0.13 (`json`) | rustls; no OpenSSL. `.form()` is feature-gated in 0.13, so form bodies are built with `url::form_urlencoded` |
| WebSocket | `tokio-tungstenite` 0.30 | Plain `ws://` to loopback only; `client_async` over a pre-connected socket so no name resolution can happen |
| Serialization | `serde` 1, `serde_json` 1 | |
| Errors / logs | `thiserror` 2, `tracing` 0.1, `tracing-subscriber` 0.3 | |
| Keyring | `keyring` 4.2 | Default features cover macOS Keychain, Windows Credential Manager and Secret Service (zbus, pure-Rust crypto) |
| PKCE | `sha2` 0.11, `base64` 0.23, `rand` 0.10 | |
| Paths / CLI | `directories` 6, `clap` 4, `webbrowser` 1, `anyhow` 1 (binaries only) | |
| Terminal UI | `ratatui` 0.30.2, `crossterm` 0.29.0 (`event-stream`) | `sp-tui` only. Keys are read through crossterm's async `EventStream` |

Planned pins, **not yet in `Cargo.toml`** and not re-verified — add each one to `[workspace.dependencies]` together with the crate that uses it: `ratatui-image` 11.1. (They were removed from the manifest because unused workspace dependencies produce a warning on every build.)

**Banned:** `rspotify`, `librespot`, OpenSSL / `native-tls`, Electron, Tauri.

---

## 3. Subsystem Design

### 3.1 `sp-core` — state, intents and the actor

- **`AppCommand`** is what a user asked for (`TogglePlayPause`, `SeekRelative`, `CycleRepeat`, `Play { uri }` …). **`PlayerCommand`** is what a backend must do (`Pause`, `Seek { position_ms }`, `SetRepeat { mode }` …). The actor resolves the first into the second using current state: it parses and canonicalises URIs, clamps volume and seek targets, and rejects non-playable or non-track URIs before anything reaches Soloist.
- **`AppState::apply(PlayerEvent)`** is a pure reducer and is unit-tested without a runtime.
- **Publishing:** after each command or event the actor publishes a new `Arc<AppState>` only if the state actually changed.
- **Optimistic seek:** a seek sets `pending_seek_ms`; `progress_ms(now)` returns that target until the next `position_sync` (or an error) clears it.
- **Position:** `estimated_ms = clamp(anchor.position_ms + max(0, now_ms − anchor.timestamp_ms) × speed, 0, duration_ms)`, advancing only while the status is `Playing`. `timestamp_ms` is Soloist's wall clock; both processes are on the same host, so a wall-clock step (NTP, manual change) causes at most a one-off jump that the next anchor corrects.
- **Event-driven follow-ups, never timers:** on `TrackChanged` the actor requests the full queue; on `StateInvalidated` it requests a full snapshot.
- **Previous means the track before.** Soloist's `skip_prev` restarts a track that is more than a few seconds in, and only a skip from near the start goes back; two skips sent a fraction of a second apart both restart (seen 2026-12-24: a rapid double press in the GUI never went back, while two presses about a second apart did). So for `AppCommand::Previous` past the first second, with a track to go back to, the actor sends `skip_prev`, waits for the engine's next position report to show the restart, and sends it again; presses during that wait are ignored, and the wait is dropped after 3 s, on an error, or if the track changes first. Near the start, or with nothing before the track, it is a single `skip_prev`. Verified live: one `prev` at 7 s went to the previous track.
- **Acknowledgements:** `AppState.command_acks` counts `command_result` frames so a one-shot frontend can wait for a command to land. Soloist has no request ids, so acknowledgements cannot be matched to individual commands.
- **Backend loss:** when the event stream closes the actor keeps serving frontends, keeps a terminal status visible (e.g. `BinaryExpired`), and answers further commands with `last_error`.

**Web API data in the core** (`sp-core::library`, added 2026-12-23):

- Intents: `Search { query }`, `LoadPlaylists`, `OpenCollection { uri }` (a playlist, album or artist), `LoadMoreCollection`, `LoadLibrary` (playlists, saved albums, followed artists), `LoadHome`, `OpenLikedSongs`, `PlayThenQueue { uri, then }`, `QueueAll { uris }`, `SetSaved { uri, saved }`, `CheckSaved { uris }`, `CreatePlaylist`, `RenamePlaylist`, `AddToPlaylist`, `RemoveFromPlaylist`, `MovePlaylistItem`, `DeletePlaylist`, `LoadLyrics`, `LoadDevices` and `TransferPlayback { device_id }`.
- **Library membership and playlist edits** are requests whose answers are merged in wherever they fit instead of filling one slot. A heart or an edit shows at once (`saved`, or the open playlist's rows) and the request follows; a failure becomes `last_error`. After an edit the actor re-reads what changed — the list of playlists, or the open playlist — keeping what is on screen until the fresh copy arrives. Verified offline only: none of these intents has been sent to Spotify through the core yet (the client methods under them were, by `sp-cli check --write`).
- **Cached answers.** The data backend (`sp_app::backend`) answers the library lists, the liked songs' first page and a collection's first page twice: at once from `sp-cache`, wrapped in `ApiData::Cached`, and again when the Web API has answered. The actor shows the first and keeps the request open for the second. Measured on 2026-12-23: playlists on screen within 1.5 s of launch. `sp-cli logout` clears the cache, since it belongs to the account.
- **Lyrics** are a request like the others (`ApiRequestKind::Lyrics`), served by `sp-lyrics` and cached for good. After the first `LoadLyrics` the actor re-requests them whenever the playing track changes. A lookup sends the track's title, first artist, album and length to lrclib.net, with a generic user agent and nothing else — and only once a frontend has asked for lyrics.
- **Play from here.** Soloist's documented `play` takes one URI and nothing else (re-read 2026-12-23), so a playlist cannot be started at a given track. `PlayThenQueue` plays the track and queues up to 50 that follow it. Queued tracks cannot be removed again through Soloist, so doing this repeatedly stacks queues; that is why it is a separate key (`f`) and not what `Enter` does.
- The actor never performs the call. It numbers an `ApiRequest`, hands it to the Web API backend with a non-blocking `try_send`, and marks the matching slot of `AppState.library` as `Load::Loading`. The backend (`sp_api::backend::spawn`) runs each request as its own task and answers with an `ApiResponse` carrying the same id.
- `AppState.library` holds `search`, `playlists` and `collection`, each a `Load<T>` (`Idle` / `Loading` / `Ready` / `Failed(message)`), plus `quota_until_ms`. Rows are `MediaItem { uri, kind, name, detail, duration_ms }` — flattened in `sp-api::backend`, so neither the core nor a frontend sees Web API JSON shapes.
- **Superseded answers are dropped.** The actor remembers the id of the latest request per slot; an answer with any other id (an older search, a collection the user has left) is ignored.
- Paging: a collection carries `next_offset`; `LoadMoreCollection` requests that page once (`loading_more` guards against duplicates) and the items are appended. Playlists arrive 100 at a time in the embedded first page and 50 after that; an album's tracks come only from the page embedded in the album object; the playlist sidebar stops at 200 playlists.
- `AppState.auth` follows the answers: a success means logged in, `not logged in` / `re-authentication required` failures set `LoggedOut` / `NeedsReauth`. A quota failure sets `quota_until_ms`.
- Without a Web API backend (no client id), library intents fail with a message instead of doing nothing.

Not covered yet: library saves and playlist edits as intents (the client methods exist and are verified, see G5); the 14-day refresh-token warning is not shown by frontends that use `sp_app::start`, because the session is read lazily (see §3.6).

### 3.2 `sp-soloist` — discovery, supervision and protocol

**Binary resolution:** an explicit override or `SOLOIST_BIN` (authoritative — if it is not an executable file the result is `BinaryNotFound`, with no fall-through) → `soloist` on `PATH` → `$HOME/.local/bin/soloist` → `/usr/local/bin/soloist`.

**Data directory** (where Soloist writes `ws.addr`, `ws.port`, `soloist.pid`):

| OS | Location |
| :--- | :--- |
| Linux | `$STATE_DIRECTORY`, else `$XDG_DATA_HOME/soloist`, else `~/.local/share/soloist` |
| macOS | `~/Library/Application Support/soloist` |
| Windows | `%LOCALAPPDATA%\soloist\data` |

**Start-up, discovery first**

1. Read `ws.addr` + `ws.port`. If they parse and the address accepts a TCP connection, **attach** — never spawn a second daemon.
2. Otherwise, if spawning is allowed, run `soloist --device-name <name> --ws 127.0.0.1:0 --integrator-name spotify-rust` (plus `--data-dir` when overridden) and poll for `ws.port` (default 3 s).
3. On connect Soloist pushes `auth_state` and, when logged in, `playback_state`. Once that `auth_state` reports a logged-in session — not before, because a daemon that is still restoring its login answers `command requires authentication` — the client sends `get_queue` with `limit: 0`, since Soloist's own broadcasts carry at most 10 previous and 10 upcoming entries.

**Supervision**

- Exit code `10` → `SoloistStatus::BinaryExpired`, terminal, no respawn.
- Any other exit or a dropped socket → `Reconnecting { attempt }` with exponential backoff (500 ms doubling to 30 s), then discovery again.
- Soloist allows one process per data directory; a second one exits with code `1`. So if two frontends race to spawn, the loser's child dies and its supervisor attaches to the winner's daemon on the next attempt.
- Soloist treats a failed WebSocket bind as non-fatal and keeps running without the API; from the client's side that looks like a `ws.port` timeout.
- Commands sent while disconnected are answered with a `PlayerEvent::Error` instead of queueing.
- A daemon the supervisor **spawned** is left running when the supervisor stops (own process group, output appended to `<data_dir>/soloist.log`, last volume restored via `--initial-volume`) and is stopped only by `stop_daemon`; with `keep_daemon_running: false` it is killed instead. A daemon it **attached to** is never touched.

**Security invariant.** Soloist's WebSocket has no authentication, authorization, TLS, Origin validation or CSRF protection. The client therefore:

- asks Soloist to bind `127.0.0.1` only, on an OS-assigned port;
- refuses to connect to anything but the literal addresses `127.0.0.1` or `::1` (not `localhost`, not `127.0.0.2`, not IPv4-mapped IPv6), and treats any other `ws.addr` as a terminal failure.

This limits exposure to the local machine; it does not remove it (§6, G8).

**Wire protocol.** The authoritative reference is Spotify's *Soloist WebSocket API* page (§7). Everything is a JSON text frame.

Commands — `{"type":"command","command":"<name>", …}`:

| `PlayerCommand` | Frame(s) sent |
| :--- | :--- |
| `Play { uri }` / `Resume` | `play` with `uri` / `play` without |
| `Pause`, `SkipNext`, `SkipPrev`, `Activate`, `Deactivate` | `pause`, `skip_next`, `skip_prev`, `activate`, `deactivate` |
| `Seek { position_ms }` | `seek` + `position_ms` |
| `SetVolume { volume }` | `set_volume` + `volume` (0–100) |
| `SetShuffle { enabled }` | `set_shuffle` + `enabled` |
| `SetRepeat { Off }` | `set_repeat_track` false, then `set_repeat_context` false |
| `SetRepeat { Context }` | `set_repeat_track` false, then `set_repeat_context` true |
| `SetRepeat { Track }` | `set_repeat_context` false, then `set_repeat_track` true |
| `AddToQueue { uri }` | `add_to_queue` + `uri` (track URIs only) |
| `GetQueue { limit }` | `get_queue` + `limit` (`0` or omitted = everything) → answered with `queue_changed` |
| `GetState` | `get_state` → answered with `playback_state` |

Not used yet: `get_auth_state` (→ `auth_state`).

Events and how they map:

| Frame | Payload | `PlayerEvent` |
| :--- | :--- | :--- |
| `auth_state` | `logged_in`, `is_active`, `device_name` | `Device` |
| `playback_state` | full snapshot: `status`, `item`, `context`, `audio_quality`, `position`, `volume`, `is_active`, `options`, `available_actions` | `PlaybackSnapshot` |
| `playback_changed` | `status` | `PlaybackChanged` |
| `track_changed` | `item` | `TrackChanged` |
| `context_changed` | `context` (entity; empty `uri` = none) | `ContextChanged` |
| `options_changed` | `options` | `OptionsChanged` + `StateInvalidated` |
| `device_changed` | `is_active`, `device_name` | `DeviceChanged` |
| `volume_changed` | `volume` | `VolumeChanged` |
| `position_sync` | `position { position_ms, timestamp_ms, speed }` | `PositionSync` |
| `queue_changed` | `previous[]`, `upcoming[]` of `{ uid, source, item }` | `QueueChanged` |
| `command_result` | `command` | `CommandResult` |
| `error` | `message` | `Error` |
| anything else | — | ignored (`#[serde(other)] Unknown`) |

Facts worth remembering:

- **Values.** `status`: `idle` \| `playing` \| `paused` \| `buffering` (`idle` maps to `PlaybackStatus::Stopped`). `audio_quality.tier`: `low` \| `normal` \| `high` \| `very_high` \| `lossless` \| `unknown`. `source_bit_depth`: `16` \| `24` \| `null`. `position.speed` is `0` when not advancing. Queue `source`: `context` \| `queue` \| `autoplay`. `entity_type` also includes `ad` and `unknown`.
- **Ordering.** `queue.previous` runs from most recently played to oldest; `upcoming` from next onward.
- **Entities** are `{ uri, entity_type, decorations }`; name, covers, parent (album/show), creators and duration all sit under `decorations` and are all optional. Queue entries outside Soloist's metadata window may carry only `uri` and `entity_type`.
- **Acknowledgement semantics.** `command_result` means *dispatched*, not *done*. Queries (`get_*`) never produce one. `seek` is the exception: Soloist waits for the player and reports failure as `error`; the true position arrives by `position_sync`. There are no request ids, and `error` frames go only to the client that caused them.
- **Requires login:** everything except `get_auth_state` (and `set_volume` in volume-passthrough mode) is rejected with `command requires authentication` until Soloist has a Connect session.
- **Defensive parsing.** Every DTO field is optional and leniently typed; a frame that fails to parse is logged (truncated) and skipped. A frame that is recognised but unusable produces `StateInvalidated`, which makes the core fetch a fresh snapshot.

Verified against the live daemon: connect handshake, `get_queue`, `get_state`, `error` shapes, every outbound frame (by capturing what `soloist ctl` sends), and — through `sp-cli` on 2026-12-23 — the effect of `play` (resume, track URI, playlist URI), `pause`, `skip_next`, `skip_prev`, absolute and relative `seek`, `set_volume`, `set_shuffle`, all three repeat modes, `add_to_queue`, `activate` and `deactivate`. Taken from the documentation only, never observed: `idle`, `context_changed`, `options_changed`, `device_changed`, `content_ratings` values.

### 3.3 `sp-auth` — PKCE and token lifecycle

- **Flow.** Authorization Code with PKCE, no client secret. `code_verifier` from a CSPRNG, `S256` challenge, random `state`. Authorize at `https://accounts.spotify.com/authorize`, exchange at `/api/token` (form-encoded).
- **Redirect URI.** Register `http://127.0.0.1:8000/callback` in the Dashboard (it refuses a loopback URI without a port, and refuses `localhost`). At login the listener binds `127.0.0.1:<redirect_port>`; the default `redirect_port` is `0`, i.e. OS-assigned, which works because Spotify's PKCE flow accepts any loopback port whose **path** matches a registered URI. Pinning a port in `config.json` is supported but only invites "port in use" failures. The listener is bound before the authorize URL is returned, serves only `/callback`, checks `state` before anything else, and times out after 5 minutes.
- **The crate never opens a browser.** `begin_login()` returns the URL; the frontend decides how to show it.
- **Scopes** (least privilege — 11, down from the 14 originally listed):
  `user-top-read`, `user-read-recently-played`, `user-library-read`, `user-library-modify`, `user-follow-read`, `user-follow-modify`, `playlist-read-private`, `playlist-modify-public`, `playlist-modify-private`, `user-read-playback-state`, `user-modify-playback-state`.
  - Added `user-follow-modify`: following artists now goes through `/me/library` with artist URIs and needs it.
  - Dropped `user-read-private` (Personal-tier apps never receive the data it guards), `playlist-read-collaborative` (no endpoint requires it), `ugc-image-upload` (no cover-upload feature exists) and `user-read-currently-playing` (playback state comes from Soloist).
  - Changing the list only takes effect at the next login.
- **Storage.** The refresh token lives only in the OS keyring (service `spotify-rust`); the access token is kept in memory. Non-secret metadata — `authorized_at_ms` and granted scopes — is written atomically to `<data_dir>/auth_meta.json` until `sp-cache` provides the `auth_meta` table.
- **Refresh.** `access_token()` returns the cached token while it has more than about a minute left, otherwise refreshes under a `tokio::sync::Mutex` so concurrent callers in one process trigger exactly one request. If the response carries a new refresh token it replaces the stored one; `authorized_at_ms` is never moved by a refresh.
- **Expiry.** Refresh tokens expire six months after the user authorized (the app tracks 180 days); refreshing does not extend this and Spotify exposes no issuance timestamp, hence `authorized_at_ms`. A warning state starts 14 days before. Locally "expired" reports `AuthState::NeedsReauth`, but `access_token()` still lets Spotify decide, to tolerate clock skew.
- **Failure handling.** `400 invalid_grant` on refresh → delete the secret and metadata, return `NeedsReauth`, never retry (and answer later calls without touching the network). Network errors, `5xx` and `429` keep the credentials. A failed login never disturbs an existing session.
- **Safety rails.** The token endpoint must be `https` unless it is a loopback IP (tests); tokens, codes and verifiers never appear in `Debug` output or logs.

### 3.4 `sp-api` — Personal-tier Web API client

- One pooled `reqwest::Client`; redirects are never followed because a bearer token is attached. Base URL `https://api.spotify.com/v1`.
- **Schema (2026).**
  - Playlists: the collection field is `items`, each entry's payload is `item`. Items are read and modified at `/playlists/{id}/items` (`GET`/`POST`/`PUT`/`DELETE`); removal sends `{"items":[{"uri":…}],"snapshot_id":…}`, at most 100 per request. Creation is `POST /me/playlists`. Contents of other users' accessible playlists are readable again since December 2026.
  - Library: `PUT /me/library`, `DELETE /me/library`, `GET /me/library/contains`, taking Spotify URIs in a comma-separated `uris` **query** parameter, at most 40 per request. They cover tracks, albums, episodes, shows, audiobooks, artists, users and playlists, each with its own scope requirement.
  - Search: `limit` is 1–10 (default 5), `offset + limit ≤ 1000`, `q` ≤ 250 characters. `best_match=true` adds `best_match.items` with at most one object; the client always sends it and keeps that field as raw JSON until a real response is captured.
  - Fields: `external_ids`, `album_group`, `label`, `available_markets` and `publisher` are available to Personal apps; `popularity`, artist `followers`, track `linked_from` and the user's `email` / `country` / `product` / `explicit_content` are not. Users gained `account_id`.
- **Never call** (removed): `/recommendations`, `/audio-features`, `/audio-analysis`, `/artists/{id}/related-artists`, `/browse/featured-playlists`, `/browse/categories`, `/browse/new-releases`, `/artists/{id}/top-tracks`, `/markets`, `/users/{id}`, `/users/{id}/playlists`, `/playlists/{id}/tracks`, `/playlists/{id}/followers`, the per-type library endpoints (`/me/tracks`, `/me/albums`, `/me/shows`, `/me/episodes`, `/me/audiobooks` for `PUT`/`DELETE`/`contains`) and `PUT`/`DELETE /me/following` and `/me/following/contains`. A test greps the crate for the core of this list.
  - The "get several" endpoints (`GET /tracks?ids=`, `/albums`, `/artists` …) were removed in February 2026 and restored for the Personal tier in December 2026. The client does not use them; if it ever does, note that they cost one quota unit **per item**.
- **Defensive DTOs.** Volatile fields are `Option` + `#[serde(default)]`, unknown enum strings map to `Unknown`, `null` entries inside pages are dropped, and `uri` fields stay strings because `spotify:local:` URIs would otherwise fail a whole response.
- **Errors.** `401` → `force_refresh()` once, retry once, then `Unauthorized`. `429` is classified by its body: `{"error":{…,"reason":"QUOTA_EXCEEDED"}}` → `ApiError::QuotaExceeded`, anything else → `ApiError::RateLimited`; both carry `Retry-After` (default 5 s for a rate limit, 300 s for quota, capped at 24 h). The client never sleeps or retries on `429`.
- **Quota cooldown.** `QuotaExceeded` arms a client-side cooldown: until it elapses every request fails fast without fetching a token or touching the network. Playback is unaffected because it does not use the Web API. The cooldown is per process (§6, G2).
- **`raw_get(path)`** for fixture capture accepts only relative paths under the base URL, so a token can never be sent to another host.
- Never poll `GET /me/player`; playback state comes from Soloist.

### 3.5 `sp-cli` — debug harness

```text
sp-cli status                       # daemon discovery, Web API session, now playing
sp-cli watch [--once] [--json] [--raw]   # follow playback; --raw prints verbatim frames
sp-cli play [uri|link] | pause | toggle | next | prev
sp-cli seek <ms|+ms|-ms>    volume <n|+n|-n>
sp-cli shuffle <on|off|toggle>      repeat <off|context|track|cycle>
sp-cli queue [n] | add <track-uri> | activate | deactivate
sp-cli devices | transfer <device> [--play]
sp-cli login [--no-browser] | logout
sp-cli search <query> [-t track,album,…] [-l n]
sp-cli raw </path?query>            # GET a Web API path, print JSON
```

- Configuration: `<config_dir>/config.json` with optional `client_id`, `redirect_port` (default `0`), `device_name` (default `spotify-rust`); `SPOTIFY_CLIENT_ID` overrides `client_id`, taken from the process environment, else `./.env`, else `<config_dir>/.env` (template: `.env.example`; `.env` is git-ignored). Only that one key is read from `.env`, by lookup — the file is never exported into the environment, so a client secret or Soloist API key a user keeps there is never loaded. `--config <path>` selects another file.
- `check` calls every read-only typed endpoint once (about 15 requests) and reports which responses decode; it changes nothing on the account. `check --write` tests the modifying endpoints instead (about 20 requests): it creates a private scratch playlist, renames it, adds, reorders and removes entries, saves and removes one track that was not in the library, then deletes the playlist, reading each result back.
- `devices` lists the account's Connect devices; `transfer` moves playback to the one device whose name contains the argument (or whose id equals it) and waits until Spotify reports it active.
- `daemon start` and `watch` spawn Soloist if none is running; the daemon keeps running after they exit and is stopped with `daemon stop`. Every other playback command only attaches, so a mistyped command never brings up a Connect device as a side effect.
- One-shot commands wait for Soloist's `command_result` (or `error`), then a short settle period, and print the resulting state.
- Logs go to stderr (`-v`, `-vv`, `-vvv`).

### 3.6 `sp-tui` — terminal UI (first cut)

```text
sp-tui [--config <path>] [--no-spawn] [--no-media-keys] [-v…]
```

- **Layout** (direction "Focus", chosen from three mockups on 2026-12-23): a tab bar (`Library`, `Search`, `Queue`, `Devices`) with the device and quality on the right; the playlists on the left; the tab's list in the middle; a full-width scrubber and a one-line transport at the bottom. No frames — thin rules, one accent colour, a painted near-black background (RGB colours, so a truecolor terminal is assumed). Below 80 columns only the focused list is shown.
- **Rows:** two lines per track by default (title over artist, album and duration on the right, no blank line between rows — 15 tracks on a 38-line terminal); `z` or the `=` mark switches to compact one-line rows (about twice as many). The font size is the terminal's and cannot be changed from here.
- **Three modules.** `ui.rs` holds view state (tab, focus, selections, the search prompt) and turns a key or a mouse event into `AppCommand`s — pure functions of the event and the current `AppState`, unit-tested without a terminal. `view.rs` draws a frame and records a `Region { rect, hit }` for everything clickable; the mouse handler looks the pointer up in that list, so hit-testing can never disagree with what was drawn. `main.rs` is the loop: terminal events, state changes and a 250 ms tick that redraws only while something is playing. That loop runs as a task on the runtime; the process's main thread belongs to the media keys (G7).
- **Keys:** `1`–`5` tabs, `Tab` playlists ↔ main list, `j k`/arrows, `g G`, `Enter` (open a container, play a track, move playback to a device), `p` (play the selected item), `P` (play the open playlist or album), `f` (play from the selected track on), `a` / `A` (queue the track / the whole list), `/` (search), `Backspace` (previous tab), `Space`, `n b`, `←` `→` (seek 5 s), `+ -`, `s r`, `z` (compact), `R` (reload), `?`, `q`.
- **Mouse:** a click selects, a double click (two presses on the same thing within 450 ms) opens or plays, a right click queues a track, the wheel scrolls the list under the pointer without moving the focus. Tabs, the Play and Shuffle buttons, the transport, shuffle and repeat, the device label, the search line, the `+` on the selected row and the help mark are buttons. The volume bar takes clicks, drags and the wheel. Scrubbing sends one seek when the button is released, not one per cell dragged over. While the mouse is captured, selecting text needs the terminal's modifier (Option-drag in most macOS terminals); capture is switched off on exit and by the panic hook.
- **Sidebar:** Liked Songs, then playlists, saved albums and followed artists, each under a heading that shows its count. A click on a heading, or `x` with the selection inside the section, folds it away, which is how the albums and artists are reached past a long list of playlists (`x` on Liked Songs unfolds everything). Every list shows `↑` / `↓` in its right corner when it continues beyond what is on screen. The liked songs open as a collection with the pseudo-URI `spotify:collection:tracks`; they are not a playable context, so Play starts at the first track with `PlayThenQueue`.
- **Lyrics tab:** synced lyrics follow the music with the line being sung highlighted a third of the way down; a double click (or `Enter`) on a line seeks there. Unsynced lyrics scroll by hand.
- **Cover art:** the playing track's cover is drawn at the bottom of the sidebar with quadrant block characters, four pixels to a cell. A cell has only two colours, so its four pixels are reduced to the two that fit best. Two sizes are prepared when the track changes and the largest that fits is drawn: 32 × 16 cells (64 × 32 pixels — every pixel column of Spotify's 64-pixel cover) when the terminal is at least 120 columns wide (the sidebar then grows from 28 to 34 columns to hold it) and the sidebar at least 30 rows tall; otherwise 20 × 10 cells (40 × 20 pixels); otherwise none. A square 64 × 64 would need characters with eight pixels to a cell (octants), which most fonts lack. Fetching, decoding and reducing happen once per track off the UI loop (`sp_app::covers`, the `image` crate, JPEG only); a frame then only copies cells — a whole frame with the large cover takes about 1 ms in a release build. The TUI calls `sp_app::covers` directly instead of going through `AppState` — image bytes are a view asset, and this is the one place a frontend reaches past the core.
- **Media keys (macOS):** play/pause, next, previous and seek keys, headphone buttons and the system's Now Playing display, through `sp-os`; `--no-media-keys` turns it off. Registering makes this process the system's Now Playing app while it runs.
- **Devices tab:** `LoadDevices` and `TransferPlayback { device_id }` are core intents; a transfer keeps the current play state and is answered with the refreshed device list.
- **Starts Soloist** when none is running (unless `--no-spawn`); quitting leaves the daemon and the music running.
- **Logs** go to `<data_dir>/spotify-rust.log`, never to the terminal. `ratatui::init` installs the panic hook that restores the terminal.
- **The login session is read lazily.** The first Web API request (loading the playlists) is what touches the OS keyring, after the UI is on screen: macOS asks for keychain access again for every rebuilt binary, and that dialog must not leave a blank terminal.
- **Display text is sanitised:** variation selectors, zero-width joiners and control characters are dropped before drawing, because terminals disagree about the width of the emoji sequences they form and a disagreement leaves stale characters behind.

Known limits of the first cut:

- **A track played from a list plays alone.** Soloist's `play` takes one URI, so `Enter` on a track inside a playlist does not continue with the rest of that playlist; `P` or `p` on the playlist plays it from its first track. Whether Soloist can start a context at a given track is not documented.
- No playlist editing, no high-resolution cover art; media keys on macOS only.
- Selection is shown by background colour only.
- Names in scripts that need shaping (seen with a Telugu playlist name) depend on the terminal: in tmux the name was readable but shifted the rest of its row by a cell or two; in macOS Terminal it kept its place but the glyphs were malformed. The name reaches the terminal unchanged (it contains nothing the display clean-up removes), so this is not fixable from here short of transliterating; a terminal with real text shaping should show it correctly, which has not been tried.
- Killing the process with a signal leaves the terminal in raw mode with mouse reporting on (`reset` fixes it); only a normal quit and a panic clean up.
- Verified on macOS against the real daemon and Web API on 2026-12-23. First layout, in tmux: start-up with a cold daemon, playlists, opening and paging a 167-track playlist, search, opening an album, play / pause / seek / volume, quitting. Current layout: start-up, opening a playlist, both row modes and quitting in tmux; and, through a raw pseudo-terminal fed real mouse escape sequences, clicking the tabs (the Devices tab listed the devices), double-clicking a playlist open, the wheel and the search tab. The author confirmed the playback clicks by hand the same day. Added later that day and checked live in tmux: the library sections, opening the liked songs (449 tracks, paged), lyrics for the playing track, the cache, and the cover (its cells are drawn; its colours were not inspected). `f`, `A` and seeking from a lyric line are covered by unit tests only. Not tried: other terminals, narrow layouts beyond the unit tests, Linux, Windows.

### 3.7 `sp-cache` — SQLite store

**Built:** `<data_dir>/cache.sqlite` (mode `0600`, WAL, 2 s busy timeout so several processes can share it) with one table, `responses(key, value, stored_at_ms)`. Keys in use: `playlists`, `saved_albums`, `followed_artists`, `liked_songs`, `collection:<uri>`, `lyrics:<track uri>`; values are the serialized `ApiData`. An entry that no longer decodes is ignored. Nothing expires yet.

**Planned, not built** — the schema below:

| Table | Purpose |
| :--- | :--- |
| `auth_meta` | `authorized_at_ms`, granted scopes — replaces `auth_meta.json` |
| `playlists` | Header + `snapshot_id` so unchanged playlists are skipped |
| `playlist_items` | Ordered entries per playlist |
| `library_items` | Saved tracks, albums, shows, episodes, audiobooks, followed artists |
| `library_fts` | FTS5 index over title, artist, album |
| `play_history` | Completed plays from Soloist transitions |
| `lyrics_cache` | LRCLIB lyrics per track URI |
| `http_cache` | `url`, `etag`, `body`, `expires_at` |

Design constraints that follow from §1: several processes will open this database, so writes need `busy_timeout` and short transactions, migrations must be safe when two processes start together, and `play_history` needs an idempotency key (§6, G6). All SQLite calls go through `spawn_blocking`.

### 3.8 Frontend rules

- **TUI:** `ratatui::init()`/`restore()` plus a panic hook that restores the terminal; all logging to `<data_dir>/spotify-rust.log`, never stdout/stderr; redraw on state change and tick at ~250 ms only while playing.
- **GUI:** never block in `eframe::App::update`; read the `watch` receiver; `request_repaint()` on change and `request_repaint_after(250 ms)` only while playing; decode cover art off the UI thread into a bounded texture cache.
- **Both:** progress comes from `AppState::progress_ms(now)`; no frontend computes positions, parses URIs or talks to a backend.

---

### 3.9 `sp-gui` — desktop UI

```text
sp-gui [--config <path>] [--no-spawn] [--no-media-keys] [-v…]
```

- **Layout:** a top bar (back / forward, Home, the search box, the device, Settings), the library on the left, the page in the middle, a Now Playing panel on the right (left out below 1040 px, or when closed), and the player bar across the bottom. It works the way desktop music apps do; the colours and drawing are its own.
- **Modules, one per part**, each drawing from `AppState` and pushing `AppCommand`s: `shell` (the frame, keyboard shortcuts, which page shows), `sidebar`, `player`, `now_playing` (the panel and the full-window view), `pages::{home, collection, artist, search, queue, lyrics, devices, settings}`. Shared: `theme` (colours and widgets), `images` (pictures by address), `nav` (`View`, `Route`, history, and `Cx`, what every part is handed while drawing), `testing`.
- **Navigation** is a route with a back and a forward stack (50 deep). Arriving at a route sends what it needs (`OpenCollection`, `LoadHome`, `LoadDevices`, `LoadLyrics`); going back to a playlist re-opens it, which the cache answers at once.
- **Pages.** *Home*: recently played as tiles, top tracks and artists, playlists and saved albums as card rows (no recommendations exist to show). *Collection* (playlist, album, show, liked songs): a banner washed in the cover's average colour, Play / Shuffle / heart / Queue all, a filter field, and a table (#, title and artist, album, date added, heart, duration) that loads further pages as it scrolls; rows of a playlist can be dragged to a new place. *Artist*: portrait, Follow, and the albums as a grid. *Search*: searches 350 ms after typing stops (two characters at least, never the same query twice), with a top result, songs, and a row per kind, or one kind alone through the chips; podcasts and audiobooks included. *Settings*: normalization and device name (written to `config.json`, applied at the next engine start), session and engine status, library counts, shortcuts, file locations.
- **Sidebar:** Liked Songs, then playlists, albums and artists with pictures; chips for one kind, a text filter, Recents / A–Z; "+" creates a playlist; the right-click menu renames and deletes one (delete asks a second time).
- **Player:** cover, titles and heart on the left; shuffle, previous, play / pause, next, repeat over the scrubber in the centre; Lyrics, Queue, a device menu, mute, volume and the panel toggle on the right. Dragging the scrubber sends one seek when the drag ends.
- **Hearts** show `AppState.library.saved`. Each part asks about what it shows with `CheckSaved`, once per screenful, track or query (it remembers what it asked); the core drops what it already knows.
- **Pictures** (`images`): fetched through `sp_app::covers` (Spotify's image hosts only), decoded and scaled off the UI thread to 320 px (640 for the large cover), kept as textures, and the least recently shown dropped past 160. The average colour is worked out on the way for the banner wash.
- **Icons are painted** as shapes, never taken from a font, so they cannot turn into missing-glyph boxes. Text falls back to system fonts (`eframe`'s `system_fonts` feature) for scripts and emoji the bundled font lacks. `egui` does not shape complex scripts, so Indic text is expected to be unshaped; not checked.
- **Accessibility:** everything painted by hand names itself through `widget_info`; the test harness refuses widgets without a name and text without a glyph, which caught several of both.
- **Threads.** The Tokio runtime runs beside `eframe`'s event loop, which keeps the main thread — exactly what the macOS media keys need, so `sp-os` works here without the TUI's pump. A task forwards every state change to `Context::request_repaint`; while something plays the window also repaints every 200 ms for the scrubber, and otherwise it is idle.
- **Tests** (36, no GPU needed): each part is drawn over a filled-in sample state under `egui_kittest` and clicked by accessible name, asserting on the intents sent and on the view. `SP_GUI_SHOTS=1 cargo test -p sp-gui` (needs a GPU) writes every page and part to `target/sp-gui-shots/` for a look by eye; nothing is compared against stored images.
- **Checked 2026-12-24:** every page and part was inspected as a rendered image; the real binary was started against the running daemon (with the menu-bar item), connected and stayed up for 10 s. Nobody has used the real window yet, so playback from it, real pictures, the banner colours, drag-to-reorder, the device menu, renaming and deleting playlists, the menu-bar item's menu, the mini player's resizing, the remembered window size, resizing and long lists are untested by hand. Linux and Windows builds have not been tried.
- **Mini player:** `M` or the Mini link shrinks the window to 400 × 132 (cover, titles, transport, a slim scrubber), keeps it above other windows, and Expand or `M` restores the size it had. It is the same window in another shape, not a second one.
- **Menu-bar item (macOS):** play / pause, next, previous, Show Window and Quit, with the playing track as its tooltip (`tray-icon` 0.29; `--no-tray` leaves it out). Not on Linux, where the tray needs GTK, and untried on Windows.
- **The window's size and position are remembered** between runs (`eframe`'s `persistence` feature, which writes `app.ron` beside the other application data).
- **Audiobooks** open as a page of chapters (`GET /audiobooks/{id}`, checked live for its shape on 2026-12-24); a chapter plays as an episode.
- **Not possible:** removing from or reordering the queue (Soloist has no command for it).

## 4. Testing Strategy

- **Fixtures first.** Every wire DTO has a deserialization test backed by a file under `fixtures/`, including missing-field and unknown-value variants.
  - `fixtures/soloist/` — real frames from `soloist ctl trace`, `soloist ctl now --json` and `sp-cli watch --raw`. One file (`queue_changed_sparse.json`) is derived from a real frame with decorations stripped.
  - `fixtures/web-api/` — **synthetic** samples written from the documented schema. Replace them with sanitized `sp-cli raw` captures (no e-mail addresses, user ids or tokens).
- **In-process fakes instead of the real world.** `sp-soloist` tests run a mock WebSocket server and fake `soloist` shell scripts (including one that exits `10`); `sp-auth` tests use an in-memory secret store, a mock token endpoint and an injected clock; `sp-api` tests use a recording mock HTTP server and a fake clock.
- **No test touches** the network, the OS keychain or a running Soloist.
- `sp-tui` is tested without a terminal: key handling as plain functions, drawing against ratatui's `TestBackend`.
- Current totals: about 300 tests across the workspace, a few seconds to run.

**Known holes:** nothing runs on Linux or Windows; there is no CI; the real keyring backend, real Soloist spawning and every Web API call are untested against the real thing (PRD §6).

---

## 5. Operational Notes

- **Soloist setup** is the user's job: `soloist setup-api-key`, then `soloist -n "spotify-rust" --pair`. The API key lives in Soloist's own data directory; `spotify-rust` never reads, stores or passes it. (Do not use `--api-key`: it is visible in process listings.)
- **Soloist has no config file.** Everything, including loudness normalization (`--volume-normalization`), exclusive output and the audio device, is a start-up flag — so changing such a setting means restarting the daemon.
- **Do not redistribute** Soloist archives or binaries; never commit one.
- **Expiry:** builds stop working 90 days after their build date. Soloist logs the remaining lifetime at start-up.

---

## 6. Known Gaps & Open Decisions

Ordered roughly by how much they threaten the stated goals.

| # | Gap | Why it matters | Proposed resolution |
| :--- | :--- | :--- | :--- |
| G1 | ~~Daemon ownership~~ **Fixed 2026-12-23.** A daemon we spawn runs in its own process group, is not killed when the backend shuts down (`SoloistConfig.keep_daemon_running`, default `true`), and is stopped explicitly by `sp_soloist::stop_daemon` / `sp-cli daemon stop`, which signals the pid in Soloist's `soloist.pid` only if that process is alive and its command line names `soloist`. The last volume seen is saved to `<data_dir>/volume` and passed back as `--initial-volume` (Soloist otherwise starts at 40). Verified on macOS with the real `soloist 2.1.1.4`: it exits on `SIGTERM`, and a daemon started by `sp-cli daemon start` kept serving later commands. | A fresh daemon reports "logged out" for ~0.6 s while it restores its session; frontends must wait before concluding it is unpaired (`sp-cli` waits 5 s). The volume restore is covered by a fake-daemon test only. The Windows branch (`DETACHED_PROCESS`, `taskkill`) compiles nowhere yet. | Decide whether the last frontend to exit should offer to stop the daemon. |
| G2 | ~~Cross-process token refresh and quota lockout~~ **Fixed 2026-12-23.** Refreshes take an advisory file lock (`<data_dir>/auth.lock`, `std::fs::File::try_lock`) and read the keyring only once it is held; on `invalid_grant` the keyring is re-read and the refresh retried once if it now holds a different token, so a session is discarded only when the stored token itself was rejected. If the lock is still held after the HTTP timeout plus 5 s the refresh proceeds unlocked. The quota cooldown deadline is written to `<data_dir>/quota_cooldown` (`ApiClient::with_cooldown_file`) and re-read at most every 5 s, so a lockout one process hits stops the others. | The cooldown file is read with blocking `std::fs` on the request path (a few bytes, throttled). Neither mechanism has been exercised by two real frontends yet — only by two clients in one test process. | Re-check once a second frontend exists. |
| G3 | ~~Web API is not in the core~~ **Fixed 2026-12-23** for search, the user's playlists and playlist / album / artist contents: request/response intents, a Web API backend task per request, `Load` states in `AppState.library`, `AuthState` and the quota deadline updated from the answers (§3.1). | Devices and transfer followed the same day. Still outside the core: library saves, playlist edits (reachable only through `sp-cli`), and the refresh-token expiry warning for frontends started through `sp_app::start`. | Add those intents when a frontend needs them; have the backend report the session's expiry with its first answer. |
| G4 | ~~Soloist's output is discarded~~ **Fixed 2026-12-23.** A daemon we spawn appends stdout/stderr to `<data_dir>/soloist.log` (mode `0600`, restarted once it exceeds 1 MiB). The build expiry is computed from `soloist --version` (build time + 90 days), delivered as `PlayerEvent::BuildExpiry` and held in `AppState.soloist_expires_at_ms`; `sp-cli status` always prints it and every playback view warns from 14 days out. | The date comes from the binary on `PATH`; a daemon someone started from a different binary would be misreported. `soloist.log` contains the account's username (Soloist prints it). Start-up failure reasons in the log are still not parsed. | — |
| G5 | **Web API fixtures are synthetic.** Every typed endpoint has been sent to Spotify on 2026-12-23 and its result read back: the 15 reads (`sp-cli check`), the playlist and library writes (`sp-cli check --write`: `create_playlist`, `update_playlist_details`, `add_playlist_items`, `reorder_playlist_items`, `remove_playlist_items`, `library_save`, `library_remove`, and deleting a playlist by removing its URI from the library) and `transfer_playback` (`sp-cli transfer`, Soloist to the desktop client and back, with and without `play`). Observed: transferring to the Soloist device with `play: false` left it paused although the source was playing. The files in `fixtures/web-api/` are still hand-written. | Offline tests decode shapes we wrote ourselves, so a schema drift shows only at run time. | Replace the fixtures with redacted captures. |
| G6 | **Duplicate play history.** Every attached frontend sees the same track transitions. | Two frontends would each write a `play_history` row. | Unique key on (track URI, started-at bucket) with `INSERT OR IGNORE`. |
| G7 | ~~Media keys from a terminal app~~ **Answered for macOS 2026-12-23.** A process with no window and no `NSApplication` receives remote commands as long as its main thread runs its run loop. `sp-tui` therefore runs the UI on the Tokio runtime and keeps the main thread in `sp_os::pump` (a 50 ms `CFRunLoop` slice per turn), updating the Now Playing info when the track, the status or the position anchor changes. Verified live: a synthetic play/pause key paused and resumed Soloist through the TUI while Music.app stayed untouched. | Next / previous / seek keys and the Control Centre display were not exercised (mapping is unit-tested). Two frontends both register; the system picks one. `souvlaki` pulls in `block` 0.1.6, which Cargo flags as future-incompatible with a later Rust. Linux (MPRIS) and Windows (needs a window handle) are not wired up. | If `block` stops compiling, replace `souvlaki` on macOS with direct `objc2-media-player` calls. Wire MPRIS when Linux is tested. |
| G8 | **Soloist's WebSocket is open to the whole machine.** | Any local process — and, since there is no Origin check, a web page probing loopback ports — can control playback or read what is playing. | Cannot be fixed client-side. Keep the loopback bind and OS-assigned port; document the risk; revisit if Spotify adds authentication. |
| G9 | **Dropped Soloist data.** `playback_state.is_active` and `content_ratings` (`explicit`, …) are parsed but not surfaced; `ad` entities map to `EntityKind::Unknown`. | Device-active state relies on `auth_state`/`device_changed` alone; no explicit badge; ads show without a label. | Add `is_active` reconciliation, an `explicit` flag on `Track`, and an `Ad` kind. |
| G10 | **Loudness normalization is not configurable** from `config.json` (only `SoloistConfig.extra_args` in code). | PRD feature without a user-facing switch. | Add a config field mapped to `--volume-normalization`; apply on next daemon start. |
| G11 | ~~No CI~~ **Running since 2026-12-23.** `.github/workflows/ci.yml` runs fmt, clippy and the tests on Ubuntu, macOS and Windows; all three pass (the first runs found four lints that only appear off macOS). | CI proves that the code builds and the offline tests pass there. Nothing has been run against a real Soloist daemon, keyring or terminal on Linux or Windows. | Try the binaries on those systems. |
| G12 | **`options_changed` costs an extra round-trip**: the bridge applies the options and also requests a full snapshot. | Harmless but redundant now that the payload shape is documented. | Drop the extra `StateInvalidated` once the event has been observed live. |

Decisions already taken that differ from earlier drafts:

- The core is per process and does no I/O (§1).
- Wire DTOs live with their backend crate, not in `sp-core` (§2).
- Login uses an OS-assigned loopback port (§3.3). An interim implementation pinned port 8000 in the mistaken belief that Spotify required an exact match; the PKCE loopback exception makes that unnecessary.
- OAuth scopes were cut to what features need (§3.3).
- Jam, crossfade and automix are out of scope; Soloist does not expose them (PRD §1).

---

## 7. Sources

Spotify documentation consulted on 2026-12-23:

- Soloist: `developer.spotify.com/documentation/soloist` — *Overview*, *Features*, *Getting started*, *Command line*, *WebSocket API*.
- Web API changelogs: `…/documentation/web-api/references/changes/` `february-2026`, `march-2026`, `may-2026`, `july-2026`, `december-2026`.
- Web API concepts: *Redirect URIs*, *Scopes*, *Rate limits*, *Access tiers*; reference pages for *Search*, *Save library items* and *Remove playlist items*.
- Blog: *Introducing refresh token expiration* (2026-06-18); tutorial *User authorization with PKCE*.

Not read (so statements depending on them are unverified): Soloist *Authentication*, *Audio output*, *soloist ctl* and *Downloads and updates* pages; the Web API reference pages for creating a playlist, getting/adding/reordering playlist items, `DELETE /me/library` and `GET /me/library/contains`.
