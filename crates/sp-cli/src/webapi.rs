//! Web API debugging commands (`login`, `logout`, `search`, `raw`, `check`).

use anyhow::{Context, Result, bail};
use sp_api::{ApiClient, ApiError, TokenError};
use sp_auth::{AuthConfig, AuthError, AuthManager};
use sp_core::{Config, EntityKind};

use crate::render;

fn auth_manager(config: &Config) -> Result<AuthManager> {
    let auth_config = AuthConfig::from_config(config).map_err(|error| match error {
        AuthError::MissingClientId => anyhow::anyhow!(
            "no Spotify client id configured — set {} (environment or .env) or add {{\"client_id\": \"...\"}} to {}",
            sp_core::config::CLIENT_ID_ENV,
            sp_core::config::config_file()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "config.json".into()),
        ),
        other => other.into(),
    })?;
    Ok(AuthManager::new(auth_config)?)
}

fn api_client(config: &Config) -> Result<ApiClient<AuthManager>> {
    let client = ApiClient::new(auth_manager(config)?)?;
    Ok(match sp_core::config::quota_cooldown_file() {
        Ok(path) => client.with_cooldown_file(path),
        Err(_) => client,
    })
}

/// One-line Web API session summary for `status`; never fails.
pub async fn status_line(config: &Config) -> String {
    match auth_manager(config) {
        Ok(auth) => render::auth_state(&auth.state().await),
        Err(error) => format!("{error:#}"),
    }
}

pub async fn login(config: &Config, no_browser: bool) -> Result<()> {
    let auth = auth_manager(config)?;
    let pending = auth.begin_login().await.map_err(|error| match error {
        AuthError::PortInUse(port) => anyhow::anyhow!(
            "port {port} on 127.0.0.1 is in use — free it, or set redirect_port to 0 in config.json \
             to let the OS pick a free port"
        ),
        other => other.into(),
    })?;
    println!(
        "Callback listener: {} (any loopback port works with PKCE, provided {} is registered on your Spotify app)",
        pending.redirect_uri(),
        sp_core::config::REGISTERED_REDIRECT_URI,
    );
    println!(
        "Open this URL to authorize:\n\n  {}\n",
        pending.authorize_url
    );
    if !no_browser {
        let url = pending.authorize_url.clone();
        // Launching a browser can block; keep it off the async workers.
        let opened = tokio::task::spawn_blocking(move || webbrowser::open(&url)).await;
        if !matches!(opened, Ok(Ok(()))) {
            println!("(could not open a browser automatically — open the URL above manually)");
        }
    }
    println!(
        "Waiting for the browser callback (up to {}s)…",
        pending.timeout().as_secs()
    );
    pending.complete().await.context("login failed")?;
    println!(
        "Logged in. web api: {}",
        render::auth_state(&auth.state().await)
    );
    Ok(())
}

pub async fn logout(config: &Config) -> Result<()> {
    auth_manager(config)?.logout().await?;
    println!("Logged out; stored credentials removed.");
    Ok(())
}

fn explain(error: ApiError) -> anyhow::Error {
    match error {
        ApiError::Auth(TokenError::NotLoggedIn) => {
            anyhow::anyhow!("not logged in — run `sp-cli login`")
        }
        ApiError::Auth(TokenError::NeedsReauth) => {
            anyhow::anyhow!("Spotify session expired — run `sp-cli login` again")
        }
        ApiError::QuotaExceeded { retry_after_secs } => anyhow::anyhow!(
            "Spotify API quota exceeded — retry in {retry_after_secs}s (playback via Soloist is unaffected)"
        ),
        ApiError::RateLimited { retry_after_secs } => {
            anyhow::anyhow!("rate limited by Spotify — retry in {retry_after_secs}s")
        }
        other => other.into(),
    }
}

fn parse_types(types: &str) -> Result<Vec<EntityKind>> {
    let mut kinds = Vec::new();
    for raw in types.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        let kind = EntityKind::from_segment(&raw.to_ascii_lowercase())
            .filter(|k| *k != EntityKind::User)
            .with_context(|| format!("unknown search type {raw:?}"))?;
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    if kinds.is_empty() {
        bail!("at least one search type is required");
    }
    Ok(kinds)
}

fn section<T>(title: &str, items: Option<&[T]>, describe: impl Fn(&T) -> (String, Option<&str>)) {
    let Some(items) = items.filter(|items| !items.is_empty()) else {
        return;
    };
    println!("{title}:");
    for item in items {
        let (label, uri) = describe(item);
        println!("  {label}\n      {}", uri.unwrap_or("(no uri)"));
    }
}

pub async fn search(config: &Config, query: &str, types: &str, limit: u32) -> Result<()> {
    if query.trim().is_empty() {
        bail!("search query is empty");
    }
    let kinds = parse_types(types)?;
    let results = api_client(config)?
        .search(query, &kinds, limit, 0)
        .await
        .map_err(explain)?;

    section(
        "Tracks",
        results.tracks.as_ref().map(|p| p.items.as_slice()),
        |t| {
            (
                format!("{} — {}", t.artist_line(), t.name),
                t.uri.as_deref(),
            )
        },
    );
    section(
        "Albums",
        results.albums.as_ref().map(|p| p.items.as_slice()),
        |a| (a.name.clone(), a.uri.as_deref()),
    );
    section(
        "Artists",
        results.artists.as_ref().map(|p| p.items.as_slice()),
        |a| (a.name.clone(), a.uri.as_deref()),
    );
    section(
        "Playlists",
        results.playlists.as_ref().map(|p| p.items.as_slice()),
        |p| (p.name.clone(), p.uri.as_deref()),
    );
    section(
        "Shows",
        results.shows.as_ref().map(|p| p.items.as_slice()),
        |s| (s.name.clone(), s.uri.as_deref()),
    );
    section(
        "Episodes",
        results.episodes.as_ref().map(|p| p.items.as_slice()),
        |e| (e.name.clone(), e.uri.as_deref()),
    );
    section(
        "Audiobooks",
        results.audiobooks.as_ref().map(|p| p.items.as_slice()),
        |a| (a.name.clone(), a.uri.as_deref()),
    );
    Ok(())
}

pub async fn raw(config: &Config, path: &str) -> Result<()> {
    let value = api_client(config)?.raw_get(path).await.map_err(explain)?;
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}

/// Calls every read-only typed endpoint once and reports which responses
/// decode. Changes nothing on the account; costs about 15 requests.
pub async fn check(config: &Config) -> Result<()> {
    let api = api_client(config)?;
    let mut failures = 0usize;
    let mut report = |name: &str, outcome: Result<String, ApiError>| match outcome {
        Ok(detail) => println!("  ok    {name:<22} {detail}"),
        Err(error) => {
            failures += 1;
            println!("  FAIL  {name:<22} {error}");
        }
    };

    report(
        "me",
        api.me()
            .await
            .map(|u| format!("account_id {}", presence(u.account_id.is_some()))),
    );

    let kinds = [
        EntityKind::Track,
        EntityKind::Album,
        EntityKind::Artist,
        EntityKind::Playlist,
    ];
    let found = api.search("love", &kinds, 2, 0).await;
    let (mut track, mut album, mut artist) = (None, None, None);
    if let Ok(results) = &found {
        track = first_uri(results.tracks.as_ref(), |t| t.uri.clone());
        album = first_uri(results.albums.as_ref(), |a| a.uri.clone());
        artist = first_uri(results.artists.as_ref(), |a| a.uri.clone());
    }
    report(
        "search",
        found.map(|r| {
            format!(
                "{} tracks, best_match {}",
                r.tracks.map_or(0, |p| p.items.len()),
                presence(r.best_match.is_some())
            )
        }),
    );

    if let Some(uri) = &track {
        report("track", api.track(uri).await.map(|t| t.name));
        match uri.parse::<sp_core::SpotifyUri>() {
            Ok(parsed) => report(
                "library_contains",
                api.library_contains(&[parsed])
                    .await
                    .map(|saved| format!("{saved:?}")),
            ),
            Err(error) => println!("  skip  library_contains       {error}"),
        }
    }
    if let Some(uri) = &album {
        report("album", api.album(uri).await.map(|a| a.name));
    }
    if let Some(uri) = &artist {
        report("artist", api.artist(uri).await.map(|a| a.name));
        report(
            "artist_albums",
            api.artist_albums(uri, &[], 2, 0)
                .await
                .map(|p| format!("{} items", p.items.len())),
        );
    }

    let playlists = api.my_playlists(2, 0).await;
    let playlist = playlists
        .as_ref()
        .ok()
        .and_then(|p| p.items.iter().find_map(|pl| pl.id.clone()));
    report(
        "my_playlists",
        playlists.map(|p| format!("{} of {}", p.items.len(), p.total.unwrap_or(0))),
    );
    if let Some(id) = &playlist {
        report("playlist", api.playlist(id).await.map(|p| p.name));
        report(
            "playlist_items",
            api.playlist_items(id, 2, 0)
                .await
                .map(|p| format!("{} of {}", p.items.len(), p.total.unwrap_or(0))),
        );
    }

    report(
        "recently_played",
        api.recently_played(2)
            .await
            .map(|p| format!("{} items", p.items.len())),
    );
    report(
        "top_tracks",
        api.top_tracks(sp_api::TimeRange::ShortTerm, 2, 0)
            .await
            .map(|p| format!("{} items", p.items.len())),
    );
    report(
        "top_artists",
        api.top_artists(sp_api::TimeRange::ShortTerm, 2, 0)
            .await
            .map(|p| format!("{} items", p.items.len())),
    );
    report(
        "followed_artists",
        api.followed_artists(2, None)
            .await
            .map(|p| format!("{} items", p.items.len())),
    );
    report(
        "devices",
        api.devices().await.map(|d| format!("{} devices", d.len())),
    );

    if failures > 0 {
        bail!("{failures} endpoint(s) failed");
    }
    println!("all read endpoints decoded");
    Ok(())
}

/// Name of the playlist [`check_writes`] creates and removes again.
const SCRATCH_PLAYLIST: &str = "sp-cli write check (safe to delete)";

fn expect(holds: bool, detail: String) -> Result<String, ApiError> {
    if holds {
        Ok(detail)
    } else {
        Err(ApiError::UnexpectedResponse(format!(
            "unexpected: {detail}"
        )))
    }
}

async fn entry_uris(api: &ApiClient<AuthManager>, playlist: &str) -> Result<Vec<String>, ApiError> {
    let page = api.playlist_items(playlist, 10, 0).await?;
    Ok(page
        .items
        .iter()
        .filter_map(|entry| entry.item.as_ref()?.uri().map(str::to_owned))
        .collect())
}

/// Polls the library until the URI's saved flag is the wanted one; the
/// library is allowed a moment to catch up with a write.
async fn saved_becomes(
    api: &ApiClient<AuthManager>,
    uri: &sp_core::SpotifyUri,
    wanted: bool,
) -> Result<String, ApiError> {
    let mut seen = !wanted;
    for attempt in 0..5u32 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        seen = api
            .library_contains(std::slice::from_ref(uri))
            .await?
            .first()
            .copied()
            .unwrap_or(!wanted);
        if seen == wanted {
            break;
        }
    }
    expect(seen == wanted, format!("saved = {seen}"))
}

/// Exercises the endpoints that modify the account, on a private scratch
/// playlist that is removed again at the end, and on one track that was not
/// in the library before. Costs about 20 requests.
pub async fn check_writes(config: &Config) -> Result<()> {
    let api = api_client(config)?;
    let found = api
        .search("love", &[EntityKind::Track], 5, 0)
        .await
        .map_err(explain)?;
    let tracks: Vec<sp_core::SpotifyUri> = found
        .tracks
        .iter()
        .flat_map(|page| page.items.iter())
        .filter_map(|track| track.uri.as_deref()?.parse().ok())
        .collect();
    let [first, second, ..] = tracks.as_slice() else {
        bail!("search returned fewer than two tracks to test with");
    };
    let (first_uri, second_uri) = (first.to_string(), second.to_string());
    let saved = api.library_contains(&tracks).await.map_err(explain)?;
    let unsaved = tracks
        .iter()
        .zip(&saved)
        .find(|(_, s)| !**s)
        .map(|(t, _)| t);

    let mut failures = 0usize;
    let mut report = |name: &str, outcome: Result<String, ApiError>| match outcome {
        Ok(detail) => println!("  ok    {name:<24} {detail}"),
        Err(error) => {
            failures += 1;
            println!("  FAIL  {name:<24} {error}");
        }
    };

    let mut new = sp_api::NewPlaylist::new(SCRATCH_PLAYLIST);
    new.public = Some(false);
    new.description = Some("Created by sp-cli check --write".into());
    let created = api.create_playlist(&new).await;
    let id = created.as_ref().ok().and_then(|p| p.id.clone());
    report(
        "create_playlist",
        created.and_then(|p| {
            expect(
                p.id.is_some() && p.name == SCRATCH_PLAYLIST,
                format!("name {:?}, public {:?}", p.name, p.public),
            )
        }),
    );

    if let Some(id) = &id {
        let renamed = format!("{SCRATCH_PLAYLIST} 2");
        let outcome = async {
            api.update_playlist_details(id, &sp_api::PlaylistDetails::rename(renamed.as_str()))
                .await?;
            let read = api.playlist(id).await?;
            expect(read.name == renamed, format!("name {:?}", read.name))
        }
        .await;
        report("update_playlist_details", outcome);

        let outcome = async {
            let snapshot = api
                .add_playlist_items(id, &[first.clone(), second.clone()], None)
                .await?;
            let order = entry_uris(&api, id).await?;
            expect(
                order == [first_uri.clone(), second_uri.clone()],
                format!(
                    "{} entries in sent order, snapshot {}",
                    order.len(),
                    presence(snapshot.snapshot_id.is_some())
                ),
            )
        }
        .await;
        report("add_playlist_items", outcome);

        let outcome = async {
            api.reorder_playlist_items(id, 0, 2, None, None).await?;
            let order = entry_uris(&api, id).await?;
            expect(
                order == [second_uri.clone(), first_uri.clone()],
                format!("first entry moved to the end: {}", order.len() == 2),
            )
        }
        .await;
        report("reorder_playlist_items", outcome);

        let outcome = async {
            api.remove_playlist_items(id, std::slice::from_ref(first), None)
                .await?;
            let order = entry_uris(&api, id).await?;
            expect(
                order == [second_uri.clone()],
                format!("{} entry left", order.len()),
            )
        }
        .await;
        report("remove_playlist_items", outcome);
    }

    match unsaved {
        Some(track) => {
            let outcome = async {
                api.library_save(std::slice::from_ref(track)).await?;
                saved_becomes(&api, track, true).await
            }
            .await;
            report("library_save", outcome);
            let outcome = async {
                api.library_remove(std::slice::from_ref(track)).await?;
                saved_becomes(&api, track, false).await
            }
            .await;
            report("library_remove", outcome);
        }
        None => println!("  skip  library_save/remove      every candidate track is already saved"),
    }

    // Clean-up, attempted whatever happened above: a playlist is deleted by
    // removing it from the library.
    if let Some(id) = &id {
        match format!("spotify:playlist:{id}").parse::<sp_core::SpotifyUri>() {
            Ok(uri) => {
                let outcome = async {
                    api.library_remove(std::slice::from_ref(&uri)).await?;
                    saved_becomes(&api, &uri, false).await
                }
                .await;
                report("delete scratch playlist", outcome);
            }
            Err(error) => {
                failures += 1;
                println!("  FAIL  delete scratch playlist  {error}");
            }
        }
    }

    if failures > 0 {
        bail!("{failures} write check(s) failed; look for a playlist named {SCRATCH_PLAYLIST:?}");
    }
    println!("all write endpoints behaved as expected");
    Ok(())
}

fn device_line(device: &sp_api::Device) -> String {
    format!(
        "{}{} ({:?}){}",
        if device.is_active == Some(true) {
            "* "
        } else {
            "  "
        },
        device.name,
        device.device_type,
        device
            .volume_percent
            .map(|v| format!(", vol {v}"))
            .unwrap_or_default()
    )
}

/// Lists the account's Spotify Connect devices; the active one is starred.
pub async fn devices(config: &Config) -> Result<()> {
    let devices = api_client(config)?.devices().await.map_err(explain)?;
    if devices.is_empty() {
        println!("no devices");
    }
    for device in &devices {
        println!("{}", device_line(device));
    }
    Ok(())
}

/// The one device whose id equals `target` or whose name contains it
/// (case-insensitive).
fn pick_device<'a>(devices: &'a [sp_api::Device], target: &str) -> Result<&'a sp_api::Device> {
    let wanted = target.trim().to_lowercase();
    let matches: Vec<&sp_api::Device> = devices
        .iter()
        .filter(|d| {
            d.id.as_deref() == Some(target.trim()) || d.name.to_lowercase().contains(&wanted)
        })
        .collect();
    let names = |list: &[&sp_api::Device]| {
        list.iter()
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    match matches.as_slice() {
        [one] => Ok(one),
        [] => bail!(
            "no device matches {target:?}; available: {}",
            names(&devices.iter().collect::<Vec<_>>())
        ),
        many => bail!("{target:?} matches several devices: {}", names(many)),
    }
}

/// Moves playback to another device and waits until Spotify reports it
/// active.
pub async fn transfer(config: &Config, target: &str, play: bool) -> Result<()> {
    let api = api_client(config)?;
    let devices = api.devices().await.map_err(explain)?;
    let device = pick_device(&devices, target)?;
    let Some(id) = device.id.clone() else {
        bail!("{} is restricted and cannot be targeted", device.name);
    };
    api.transfer_playback(&id, play).await.map_err(explain)?;
    for _ in 0..10 {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let now = api.devices().await.map_err(explain)?;
        if let Some(found) = now.iter().find(|d| d.id.as_deref() == Some(id.as_str()))
            && found.is_active == Some(true)
        {
            println!("{}", device_line(found));
            return Ok(());
        }
    }
    bail!(
        "transfer was accepted but {} did not become active within 5 s",
        device.name
    )
}

fn presence(present: bool) -> &'static str {
    if present { "present" } else { "absent" }
}

fn first_uri<T>(
    page: Option<&sp_api::Page<T>>,
    uri: impl Fn(&T) -> Option<String>,
) -> Option<String> {
    page?.items.iter().find_map(uri)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_are_picked_by_unique_name_fragment_or_id() {
        let device = |id: &str, name: &str| sp_api::Device {
            id: Some(id.into()),
            name: name.into(),
            ..Default::default()
        };
        let devices = [
            device("a1", "Kitchen Speaker"),
            device("b2", "Office Speaker"),
        ];
        assert_eq!(
            pick_device(&devices, "kitchen").unwrap().name,
            "Kitchen Speaker"
        );
        assert_eq!(pick_device(&devices, "b2").unwrap().name, "Office Speaker");
        assert!(pick_device(&devices, "speaker").is_err());
        assert!(pick_device(&devices, "garage").is_err());
    }

    #[test]
    fn search_types() {
        assert_eq!(
            parse_types("track, Album,track").unwrap(),
            vec![EntityKind::Track, EntityKind::Album]
        );
        assert!(parse_types("track,banana").is_err());
        assert!(parse_types("user").is_err());
        assert!(parse_types(" , ").is_err());
    }
}
