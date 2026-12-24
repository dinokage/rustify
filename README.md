<h1 align="center">rustify</h1>

<p align="center">
  A fast, native Spotify client for the desktop and the terminal, written in Rust.<br>
  Lossless playback through Spotify's own engine. No Electron, no reverse-engineered protocol.
</p>

<p align="center">
  <a href="https://github.com/dinokage/rustify/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/dinokage/rustify/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/dinokage/rustify/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/dinokage/rustify?sort=semver"></a>
  <a href="https://crates.io/crates/dino-spotify-gui"><img alt="crates.io" src="https://img.shields.io/crates/v/dino-spotify-gui"></a>
  <img alt="Rust 1.89+" src="https://img.shields.io/badge/rust-1.89%2B-orange">
  <img alt="Platforms" src="https://img.shields.io/badge/platforms-macOS%20%7C%20Linux%20%7C%20Windows-blue">
</p>

![The desktop app showing a playlist](docs/images/gui-playlist.png)

<p align="center"><sub>Every picture on this page is drawn by the app's own code from made-up sample data.</sub></p>

## What it is

Two apps over one shared core:

- **`sp-gui`**, a desktop app: home, search, playlists, albums, artists, podcasts and audiobooks, synced lyrics, a queue, a mini player and a menu-bar item.
- **`sp-tui`**, a terminal app with the same library, full mouse support and cover art drawn in block characters.
- **`sp-cli`**, a small command-line tool for scripting and troubleshooting.

Audio is played by [Spotify Soloist](https://developer.spotify.com/), Spotify's official headless playback engine, so you get the real stream up to lossless. Both apps can run at once against the same engine without interrupting the music.

> [!IMPORTANT]
> rustify needs **Spotify Premium**, your own **Spotify developer app** and your own copy of the **Soloist** engine. None of them ship with rustify. See [Setup](#setup).

## Screenshots

| Home | Search |
| --- | --- |
| ![Home](docs/images/gui-home.png) | ![Search](docs/images/gui-search.png) |

| Synced lyrics | Full-window now playing |
| --- | --- |
| ![Lyrics](docs/images/gui-lyrics.png) | ![Now playing](docs/images/gui-now-playing.png) |

**Mini player**

<img alt="Mini player" src="docs/images/gui-mini.png" width="384">

**Terminal**

![The terminal app](docs/images/tui.png)

## Features

- **Playback:** play, pause, seek, next and previous, shuffle, repeat, volume, queueing, and the stream quality (up to lossless, 16 or 24 bit) shown as it plays.
- **Library:** liked songs, playlists, saved albums and followed artists; create, rename, reorder and delete playlists; like and unlike tracks.
- **Browse:** search across tracks, albums, artists, playlists, podcasts and audiobooks; artist pages; a home page with your recent and top music.
- **Lyrics:** time-synced lyrics from [LRCLIB](https://lrclib.net) that follow the music; click a line to jump there.
- **Devices:** see your Spotify Connect devices and move playback between them.
- **Desktop niceties:** media keys and the system Now Playing display (macOS), a menu-bar item (macOS), a mini player that stays on top, and a window that remembers its size.
- **Quick and light:** a local cache makes the library appear at once; the terminal app draws a full frame in about a millisecond.

## Install

### Download a release

Grab the archive for your platform from the [latest release](https://github.com/dinokage/rustify/releases/latest), unpack it and put the three binaries somewhere on your `PATH`.

| Platform | Archive |
| --- | --- |
| macOS (Apple Silicon) | `rustify-<version>-aarch64-apple-darwin.tar.gz` |
| Linux x86_64 | `rustify-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| Linux arm64 | `rustify-<version>-aarch64-unknown-linux-gnu.tar.gz` |
| Windows x86_64 | `rustify-<version>-x86_64-pc-windows-msvc.zip` |

Each archive has a `.sha256` file beside it. The macOS binaries are not signed, so clear the quarantine flag once after unpacking:

```sh
xattr -d com.apple.quarantine sp-gui sp-tui sp-cli
```

Intel Macs are not supported, because Soloist is not built for them.

### Install with Cargo

Once the crates are published on crates.io:

```sh
cargo install dino-spotify-gui    # the desktop app, sp-gui
cargo install dino-spotify-tui    # the terminal app, sp-tui
cargo install dino-spotify-cli    # the command-line tool, sp-cli
```

This needs Rust 1.89 or newer, and on Linux `libdbus-1-dev` and `pkg-config`.

### Build from source

You need Rust 1.89 or newer. On Linux also install `libdbus-1-dev` and `pkg-config`.

```sh
git clone https://github.com/dinokage/rustify.git
cd rustify
cargo build --release
# binaries: target/release/sp-gui, sp-tui, sp-cli
```

Or install straight from the repository:

```sh
cargo install --git https://github.com/dinokage/rustify dino-spotify-gui dino-spotify-tui dino-spotify-cli
```

## Setup

This is a one-time job of about ten minutes.

1. **Create a Spotify developer app** on the [Developer Dashboard](https://developer.spotify.com/dashboard) with the redirect URI `http://127.0.0.1:8000/callback`. Pick a name that does not start with "Spot".
2. **Give rustify the app's Client ID.** It is not a secret, and there is no client secret to store. Either export it, or put it in the config file:

   ```sh
   export SPOTIFY_CLIENT_ID=your-client-id
   ```

3. **Install Soloist.** Get the `soloist` binary and an API key from Spotify's developer site (the key is made on the Soloist page of the Dashboard), put the binary on your `PATH`, then register the key and pair the device:

   ```sh
   soloist setup-api-key          # paste the key from the Dashboard
   soloist -n "spotify-rust" --pair
   ```

4. **Log in** so the library, search and playlists work:

   ```sh
   sp-cli login
   ```

5. **Run it:**

   ```sh
   sp-gui     # desktop
   sp-tui     # terminal
   ```

`sp-cli status` tells you what is connected and how long your Soloist build has left. Soloist builds stop working 90 days after they were made; download a newer one when the app says so.

## Keyboard

**Desktop**

| Key | Action |
| --- | --- |
| `Space` | Play or pause |
| `N` / `B` | Next / previous track |
| `←` / `→` | Seek 5 seconds |
| `+` / `-` | Volume |
| `S` / `R` | Shuffle / repeat |
| `/` or `Cmd-F` | Search |
| `F` | Full-window now playing |
| `M` | Mini player |
| `Cmd-[` / `Cmd-]` | Back / forward |

**Terminal**

| Key | Action |
| --- | --- |
| `1`–`5` | Library, Search, Queue, Lyrics, Devices |
| `Tab` | Switch between the sidebar and the list |
| `j` `k` or arrows, `g` `G` | Move |
| `Enter` | Open, play, or move playback to a device |
| `P` / `f` | Play the open list / play from the selected track |
| `a` / `A` | Queue the track / the whole list |
| `/` | Search |
| `Space`, `n` `b`, `←` `→`, `+` `-`, `s` `r` | Transport, seek, volume, shuffle, repeat |
| `z` | Compact rows |
| `x` | Fold a sidebar section |
| `?` / `q` | Help / quit |

Everything in the terminal app is clickable too: a click selects, a double click opens or plays, a right click queues, and the wheel scrolls.

## What it cannot do

These are limits of what Spotify exposes, not things left undone:

- Remove or reorder items already in the queue.
- Crossfade, automix, Jam, or an equalizer.
- Recommendations and editorial playlists on the home page.
- Offline downloads.

## How it is built

A Rust workspace of small crates. A single actor owns the state; the desktop and terminal apps send it commands and draw what it publishes. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the design and [docs/PRD.md](docs/PRD.md) for the scope.

```sh
cargo test --workspace                                   # the test suite
cargo clippy --workspace --all-targets -- -D warnings    # lints
SP_GUI_SHOTS=1 cargo test -p dino-spotify-gui                      # redraw the desktop screenshots
```

## Privacy

- Login tokens live only in your operating system's keyring.
- Lyrics lookups send the track's title, first artist, album and length to LRCLIB, and nothing about you.
- Cover images are fetched only from Spotify's image hosts.
- There is no telemetry.

## License

Licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.

## Disclaimer

rustify is an independent project. It is not affiliated with, endorsed by or sponsored by Spotify. Spotify is a trademark of Spotify AB. You are responsible for using it within Spotify's developer terms.
