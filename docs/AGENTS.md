# AGENTS.md — Guidelines for AI Coding Agents in `spotify-rust`

Read `PRD.md` and `ARCHITECTURE.md` before proposing structural changes or adding dependencies. `ARCHITECTURE.md` §6 lists the known gaps — check it before "discovering" one, and update it when you close or find one.

## 1. Repository & Toolchain

- **Project:** `spotify-rust` — virtual Cargo workspace, `resolver = "3"`, `edition = "2024"`, MSRV `1.89`.
- **State:** these crates exist and are tested offline: `sp-core`, `sp-soloist`, `sp-auth`, `sp-api`, `sp-app` (wiring shared by the frontends), `sp-cache`, `sp-lyrics`, `sp-os` (macOS media keys), `sp-cli`, `sp-tui`, `sp-gui` (first cut).
- **Playback binary:** `soloist` is installed by the user (typically `~/.local/bin/soloist`). It is not part of this repository and must never be committed or redistributed.

### Commands
```bash
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p dino-spotify-cli -- <subcommand>      # see ARCHITECTURE.md §3.5
cargo run -p dino-spotify-tui                      # see ARCHITECTURE.md §3.6; needs a real terminal
cargo run -p dino-spotify-gui                      # see ARCHITECTURE.md §3.9; opens a window
SP_GUI_SHOTS=1 cargo test -p dino-spotify-gui      # writes each tab to target/sp-gui-shots/*.png (needs a GPU)
```
- All three checks must pass before work is called done; the workspace currently builds with zero warnings — keep it that way.
- Do **not** run `cargo install --path .` at the root (virtual workspace, no root package).
- `cargo test` does not rebuild `target/debug/sp-cli`; run `cargo build -p dino-spotify-cli` before trying the binary by hand.

### Working next to a live daemon
The user usually has Soloist running and is listening to music.
- Read-only commands are always fine: `sp-cli status`, `watch`, `queue`, `soloist ctl status|now|queue|trace`.
- `sp-cli daemon stop` terminates the daemon for every frontend; never run it against a daemon you did not start unless asked.
- Do **not** send playback-changing commands (`play`, `pause`, `next`, `seek`, `volume`, `shuffle`, `repeat`, `add`, `activate`, `deactivate`), start, or stop the daemon unless asked.
- To learn what `soloist ctl` sends without side effects, point it at a throwaway listener: `soloist ctl -w 127.0.0.1:<port> <command>`.
- Never touch the OS keychain from tests or exploratory runs.
- On macOS every rebuilt `sp-cli` / `sp-tui` binary makes the Keychain ask the user again before the login session can be read; a Web API command that hangs right after a rebuild is waiting on that dialog, which only the user can answer.
- To drive `sp-tui` without a human, run it in a detached `tmux` session (`tmux new-session -d -x 150 -y 36 …`, `send-keys`, `capture-pane -p`). It starts Soloist unless given `--no-spawn`.

---

## 2. Architectural Boundaries

1. **Crate DAG:** `sp-core` ← `sp-soloist`; `sp-core` ← `sp-auth` ← `sp-api`; `sp-core` ← `sp-lyrics`; `sp-core` ← `sp-os`; `sp-cache` stands alone; all but `sp-os` ← `sp-app` ← frontends. `sp-tui` depends on `sp-core` and `sp-app` only.
2. **`sp-core` is the pure layer.** Allowed: `tokio` channels/`select!`, `serde`, `thiserror`, `tracing`, `directories`. Forbidden: `reqwest`, `tokio-tungstenite`, `keyring`, `rusqlite`, any UI crate, and any socket or file I/O.
3. **Wire formats live with their backend:** Soloist JSON in `sp-soloist::protocol`, Web API JSON in `sp-api::models`. `sp-core` models are flattened and backend-agnostic. Never add a wire DTO to `sp-core`.
4. **The `CoreActor` never awaits slow work.** Anything slower than a channel send (HTTP, SQLite, image decoding) runs in its own task and reports back as an event.
5. **Frontends are dumb views.** No URI parsing, repeat-mode translation, toggling/clamping logic, retry/quota handling or WebSocket framing in `sp-cli`, `sp-tui` or `sp-gui`. They send `AppCommand`s and render `AppState`. (`sp-cli` calling `sp-api` directly for `search`/`raw`/`check`/`transfer` is a debug-tool exception, not a pattern.) Web API data reaches a frontend through `AppState.library`; a new kind of data means a new intent and `ApiRequestKind`, not a client call in the frontend.
6. **Each frontend process has its own core.** Cross-process sharing happens only through the Soloist daemon, the OS keyring and (later) SQLite — design for concurrent processes.
7. **Banned libraries:** `rspotify`, `librespot`, OpenSSL / `native-tls`, Electron, Tauri.
8. **No blocking on async workers or UI loops:** use `tokio::task::spawn_blocking` for keyring, SQLite, file and image work.
9. **No `println!` / `eprintln!` in library crates or `sp-tui`** (use `tracing`). `sp-cli` prints results to stdout and logs to stderr.

---

## 3. Spotify Platform Invariants (checked December 2026)

Training data predates most of this; trust these rules and the sources in `ARCHITECTURE.md` §7 over memory, and re-check the official pages before changing protocol or API code.

### Soloist
- Connect only to the literal loopback addresses `127.0.0.1` / `::1`. The WebSocket has no authentication of any kind.
- Discover before spawning: if `ws.addr`/`ws.port` exist and the port accepts a connection, attach. One daemon per data directory.
- Exit code `10` = build expired (90 days): stop respawning, surface `SoloistStatus::BinaryExpired`.
- Never kill a daemon you merely attached to.
- Inbound event enums keep a `#[serde(other)] Unknown` variant; DTO fields are optional; an unparseable frame is logged and skipped, never fatal.
- Progress is interpolated locally from `position_sync`. Never poll Soloist or the Web API on a timer for position or state.
- Repeat is two commands in a fixed order (`ARCHITECTURE.md` §3.2). `command_result` means dispatched, not done. There are no request ids.
- Not available through Soloist: Jam, crossfade, automix, PCM access. Loudness normalization is a start-up flag only.

### OAuth (`sp-auth`)
- PKCE, no client secret. Redirect host is always `127.0.0.1`, never `localhost`.
- The registered URI needs a port (`http://127.0.0.1:8000/callback`), but any loopback port is accepted at login when the path matches — so bind port `0` by default.
- Refresh tokens live **only** in the OS keyring (service `spotify-rust`). Never write tokens, authorization codes, verifiers or Soloist API keys to disk, logs, `Debug` output or fixtures.
- Refresh tokens expire 6 months after authorization; refreshing does not extend them. Track `authorized_at_ms` yourself.
- `400 invalid_grant` on refresh: clear credentials, report `NeedsReauth`, do not retry. Network errors, `5xx` and `429` must **not** clear credentials.
- Request only scopes a shipped feature needs; adding a scope requires a line in `ARCHITECTURE.md` §3.3 saying why.

### Web API (`sp-api`, Personal tier)
- Playlists use `items` / `item` and `/playlists/{id}/items`; create with `POST /me/playlists`.
- Library goes through `/me/library` and `/me/library/contains` with URIs in the `uris` query parameter, at most 40 per request.
- Search: `limit` ≤ 10, always `best_match=true`.
- Do not depend on `popularity`, artist `followers`, or the user's `email` / `country` / `product` — Personal apps do not receive them.
- `429` with `"reason": "QUOTA_EXCEEDED"` is a quota stop (honour `Retry-After`, pause background work, keep playback running); any other `429` is an ordinary rate limit. Never auto-retry either inside the client.
- Multi-ID catalog endpoints cost one quota unit per item; prefer the cache.
- Never call the removed endpoints listed in `ARCHITECTURE.md` §3.4.

---

## 4. Coding & Testing Conventions

- **Errors:** one `thiserror` enum per library crate (`CoreError`, `SoloistError`, `AuthError`, `ApiError`). No `.unwrap()` / `.expect()` / `panic!` outside tests. `anyhow` is for `sp-cli` only.
- **Dependencies:** declare versions once in the root `[workspace.dependencies]` and inherit with `<crate>.workspace = true`. Add a dependency only together with code that uses it. For crates newer than your training data, read the source under `~/.cargo/registry` instead of guessing the API.
- **Fixtures first:** when adding or changing a wire DTO, add a sanitized JSON sample under `fixtures/soloist/` or `fixtures/web-api/` and a test covering it, including missing optional fields and unknown values. Say in the fixture README when a sample is synthetic.
- **Tests are offline and deterministic:** no network, no keychain, no real daemon; inject clocks and timeouts; use in-process mock servers.
- **Security hygiene:** no `soloist` binaries, `.env` files, tokens, e-mail addresses or account ids in the repository.
- **Docs are part of the change:** if behaviour diverges from `ARCHITECTURE.md`, update the document in the same change, and mark anything you could not verify as unverified rather than stating it as fact.

---

## 5. Collaboration Mode With the Author

- The author wants to understand and own every layer.
- When asked to **guide**: explain layout, types, traits, edge cases and small verifiable `sp-cli` checkpoints rather than dumping full implementations.
- When asked to **implement** or **review**: keep changes scoped, run the three commands in §1, and call out deviations from `ARCHITECTURE.md` and anything left untested against the real services.
