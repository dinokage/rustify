# Product Requirements Document — `spotify-rust`

- **Status:** Phase 1 (headless core, Soloist bridge, auth, Web API client, debug CLI) is implemented and tested offline. Playback is validated against a live Soloist daemon; login, token refresh and the read endpoints and the playlist and library writes of the Web API client work against Spotify (`sp-cli check`, `sp-cli check --write`, 2026-12-23), as does playback transfer between the Soloist device and the desktop client (`sp-cli transfer`). A first cut of the terminal UI (`sp-tui`) runs on top of it.
- **Scope:** Personal, non-commercial Spotify client on the Web API **Personal tier** (the app owner plus up to five other users added in User Management).
- **Targets:** macOS 13+ (Apple Silicon), Linux (`x86_64`, `aarch64`; PipeWire recommended), Windows (`x86_64`). These are exactly the platforms Soloist ships for; Intel Macs are not supported by Soloist. Development and all live testing so far happened on macOS/arm64 only.
- **Last aligned with Spotify's published docs:** 2026-12-23 (sources in `ARCHITECTURE.md` §7).

## 1. Problem & Goals

The official Spotify desktop app runs on Electron/Chromium and consumes excessive RAM and CPU at idle. `spotify-rust` replaces it for daily personal listening with a fast, low-footprint native Rust application offering **both** a keyboard-driven terminal UI (TUI) and a native GPU-rendered desktop UI, backed by one shared core library and official lossless playback.

### Core Objectives
1. **Low resource footprint:** idle CPU near zero; no embedded browser/WebView runtime.
2. **Official lossless playback:** audio is rendered by Spotify's official headless engine, **Spotify Soloist**, not by a reverse-engineered protocol. Soloist reports the stream tier (`low` … `lossless`) and source bit depth (`16`/`24`), which the UI shows as a badge.
3. **Two frontends, one playback session:** the TUI and the desktop GUI can run at the same time against the *same Soloist daemon* and the same on-disk cache without interrupting audio or starting a second engine. Each frontend process embeds its own copy of the core; they stay in sync because Soloist broadcasts state to every connected client. (They do **not** share one in-memory core — see `ARCHITECTURE.md` §1.)
4. **Quota-resilient local speed:** library metadata, playlists and a search index live in SQLite (FTS5) so everyday browsing spends no Web API quota. This matters more than it used to: Personal-tier quota is counted per developer account, multi-ID catalog calls cost one unit per item, and search returns at most 10 results per request.

### Non-Goals
- Shipping Soloist, or an app-store release. The source and the project's own binaries are public (GitHub releases, crates.io as `dino-spotify-*`), but Soloist binaries must not be redistributed: every user brings their own Soloist, their own developer app and their own Premium account. Serving arbitrary users from one developer app needs the Business tier.
- Rebuilding removed algorithmic/editorial surfaces (recommendations, audio features/analysis, related artists, featured playlists, browse categories, new releases, artist top tracks).
- Anything that needs fields Spotify no longer returns to Personal-tier apps: `popularity` (tracks/albums/artists), artist `followers`, and the user's `email`, `country` and `product`. In particular the app **cannot check for Premium via `/me`**.
- Real-time PCM DSP / FFT visualizers (Soloist plays straight to the OS audio device and exposes no decoded frames).
- **Jam, crossfade and automix controls.** An earlier draft listed these as must-haves; Soloist's documented command line and WebSocket API expose none of them, so they are out of scope unless Spotify adds them.

---

## 2. Target Users & Setup Prerequisites

- **Primary user:** a single developer/listener, optionally plus up to five other accounts allowlisted in the Spotify Developer Dashboard.
- **Prerequisites:**
  1. **Spotify Premium** on the account that owns the developer app (required for the Personal tier and to create a Soloist API key).
  2. A **Spotify Developer app** (Personal tier) with the loopback redirect URI `http://127.0.0.1:8000/callback` registered. The Dashboard insists on a port, but with PKCE Spotify accepts *any* loopback port at login as long as the path matches, so `spotify-rust` binds an OS-assigned port by default. `localhost` is never accepted. Give the app a name that does not start with "Spot" (the Dashboard says so under the name field): an app created as `spotify-rust` got `503 Turnstile Unavailable` from Spotify's gateway on every Web API call, renaming it afterwards did not help, and a second, newly created app worked at once. Whether the name was the cause is not established.
  3. The app's **Client ID** made available as `SPOTIFY_CLIENT_ID` (environment or a git-ignored `.env`, see `.env.example`) or `{"client_id": "…"}` in the config file. It is not a secret; there is no client secret.
  4. A user-installed **`soloist` binary** on `PATH` (recommended `~/.local/bin/soloist`), then once:
     - `soloist setup-api-key` (paste the key generated on the Dashboard's Soloist page; Soloist stores it in its own data directory), and
     - `soloist -n "spotify-rust" --pair`, then pick the device from a Spotify app on the same network.
  5. A Soloist build younger than **90 days**. Builds expire 90 days after their build date and exit with code `10`; the user must download a newer one.

---

## 3. Feature Requirements

### 3.1 Core Playback (via Spotify Soloist)

| Requirement | Status |
| :--- | :--- |
| Play a Spotify URI or `open.spotify.com` link (track, album, playlist, episode; show/artist/audiobook URIs are passed through and Soloist decides), resume, pause, next, previous | Implemented |
| Seek (absolute and relative), volume `0–100`, shuffle, repeat (`Off`/`Context`/`Track`) | Implemented |
| Previous/upcoming queue; add a **track** to the queue (Soloist rejects non-track URIs) | Implemented |
| Live audio-quality badge (tier + source bit depth), re-read from every snapshot because bit depth can appear after playback starts | Implemented |
| Smooth progress from `position_sync` anchors with local interpolation — no polling | Implemented |
| Spotify Connect presence as `"spotify-rust"`; activate / deactivate as the active device | Implemented |
| Attach to an already-running Soloist instead of spawning a second one | Implemented |
| Build expiry (exit code `10`): stop respawning, surface an "update Soloist" notice | Implemented |
| Loudness normalization: chosen at Soloist start-up via `--volume-normalization off\|quiet\|normal\|loud\|auto`; exposed as a setting, applied on next daemon start | Not yet (config plumbing only via `extra_args`) |
| Surface the Soloist build expiry (builds stop working 90 days after they were made) | Implemented: shown by `sp-cli status`, warned about from 14 days out |
| Keep audio playing when the frontend that spawned Soloist exits while another frontend is attached | Implemented and verified with the real daemon (`sp-cli daemon start` / `stop`); volume is restored on the next start |

### 3.2 Catalog, Library & Playlists (via the Personal-tier Web API)

All of the following exist as typed client methods with offline tests and have been run against Spotify (2026-12-23, see `ARCHITECTURE.md` §6 G5). Search, the user's playlists and playlist / album / artist contents are wired into the core and shown by `sp-tui`; the rest is reachable only through `sp-cli` so far.

- Unified search (`GET /search`, `best_match=true`, at most 10 results per type per request) across tracks, albums, artists, playlists, shows, episodes and audiobooks.
- Album, artist and track views using the fields available to Personal apps (`album_group`, `label`, `external_ids`, `available_markets`, cover art). No popularity or follower counts.
- Playlists on the 2026 schema (`items` / `item`): list mine, read, create (`POST /me/playlists`), edit details, add / remove / reorder items via `/playlists/{id}/items`, tracking `snapshot_id`.
- Library: save, remove and check membership through the unified `/me/library` endpoints (Spotify URIs, at most 40 per request, batched automatically). Following an artist is the same call with an artist URI.
- Recently played, top tracks/artists, followed artists, remote Connect device list and playback transfer.
- OAuth 2.0 Authorization Code + PKCE, refresh token in the OS keyring only, and a warning starting 14 days before the 6-month (180-day) refresh-token expiry. Refreshing does not extend that lifetime; only signing in again does.

### 3.3 Local-First Enhancements (Should Have — Phases 2–3)

> The original document stopped mid-sentence here. The list below is reconstructed from `ARCHITECTURE.md` (§3.7 cache schema and the planned crates) and should be confirmed by the author.

- Instant offline browsing and full-text search of the cached library and playlists (SQLite FTS5).
- Incremental playlist sync that skips playlists whose `snapshot_id` is unchanged.
- Local play history recorded from Soloist track transitions.
- Synced lyrics from LRCLIB with a local cache.
- OS media keys / Now Playing integration (MPRIS, macOS Now Playing, Windows SMTC).
- Cover art in the TUI (terminal graphics protocols) and the GUI, cached on disk.

---

## 4. Non-Functional Requirements

- **Security:** tokens only in the OS keyring; nothing secret in config, logs or fixtures. Soloist's WebSocket has no authentication, so the client only ever dials literal `127.0.0.1` / `::1` and never asks Soloist to listen elsewhere.
- **Least privilege:** request only the OAuth scopes a shipped feature needs (list in `ARCHITECTURE.md` §3.2).
- **Resilience:** unknown event types, unknown enum values and missing optional fields never break playback or parsing; a quota error pauses Web API work but never playback.
- **Offline testability:** every protocol/API type is covered by fixture-backed tests that need no network, keychain or running daemon.

---

## 5. Roadmap

> Phase boundaries were inconsistent across the earlier documents ("Phases 2–3" vs "Phases 2–4"). This is the proposed single definition.

| Phase | Deliverable | State |
| :--- | :--- | :--- |
| 1 | `sp-core`, `sp-soloist`, `sp-auth`, `sp-api`, `sp-cli` | Done; Web API reads and playlist/library writes verified live |
| 2 | Close the Phase 1 gaps in `ARCHITECTURE.md` §6, then `sp-cache` and Web API integration in the core (search/library/playlists in `AppState`) | Partly: search, playlists and collection contents are in the core (2026-12-23); `sp-cache`, library and playlist-editing intents are not started |
| 3 | `sp-tui`, with `sp-lyrics` and `sp-os` (`sp-lyrics`, a first `sp-cache` and half-block cover art and macOS media keys through `sp-os` were added 2026-12-23) | `sp-tui` first cut works against the real daemon and Web API (2026-12-23): tabbed layout with playlists, search, contents, queue and devices, a player bar, and full mouse support. No cover art, lyrics or media keys; `sp-lyrics` and `sp-os` not started |
| 4 | `sp-gui` | Built 2026-12-24: home, playlist / album / show pages, artists, search-as-you-type, library sidebar with playlist management, hearts, player bar, Now Playing panel and full-window view with lyrics, devices, settings. Rendered and smoke-started; not yet used by hand |

## 6. Phase 1 Exit Criteria

- [x] Workspace builds; `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` are clean.
- [x] `sp-cli status`, `watch` and `queue` show correct live state from a running Soloist.
- [x] Every playback command (`play`, `pause`, `next`, `prev`, `seek`, `volume`, `shuffle`, `repeat`, `add`, `activate`, `deactivate`) exercised against a live daemon (2026-12-23).
- [x] `sp-cli login` completes against Spotify and the token survives a restart via the real keyring (2026-12-23, on an OS-assigned callback port with only `http://127.0.0.1:8000/callback` registered).
- [x] `sp-cli search`, `sp-cli raw` and `sp-cli check` (all 15 read endpoints) succeed against Spotify (2026-12-23).
- [x] The playlist and library write endpoints work against Spotify on a scratch playlist (`sp-cli check --write`, 2026-12-23).
- [ ] The synthetic files in `fixtures/web-api/` are replaced with sanitized real captures.
- [x] Playback transfers to another Connect device and back (`sp-cli transfer`, 2026-12-23).
- [ ] Soloist is spawned (not just attached to) at least once on each target OS (done on macOS/arm64 via `sp-cli daemon start`, 2026-12-23).
