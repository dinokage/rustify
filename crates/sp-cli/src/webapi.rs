//! Web API debugging commands (`login`, `logout`, `search`, `raw`).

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

#[cfg(test)]
mod tests {
    use super::*;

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
