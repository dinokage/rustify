//! What every frontend needs before it can show anything: the configuration
//! (with the client id looked up in the environment and `.env` files), the
//! Web API client, and a running core wired to the Soloist and Web API
//! backends. Frontends call [`start`] and keep the [`CoreHandle`].

pub mod backend;
pub mod covers;
pub mod dotenv;

use std::path::PathBuf;
use std::sync::Arc;

use sp_cache::Cache;
use sp_lyrics::LyricsClient;

use sp_api::{ApiClient, ApiError};
use sp_auth::{AuthConfig, AuthError, AuthManager};
use sp_core::{AppState, Config, CoreActor, CoreError, CoreHandle};
use sp_soloist::SoloistConfig;
use thiserror::Error;
use tokio::sync::{mpsc, watch};

#[derive(Debug, Error)]
pub enum AppError {
    #[error(
        "no Spotify client id configured — set {env} (environment or .env) or add {{\"client_id\": \"...\"}} to {config_file}"
    )]
    MissingClientId {
        env: &'static str,
        config_file: String,
    },
    #[error("reading {path}: {source}")]
    ReadConfig {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("in {path}: {source}")]
    ParseConfig {
        path: String,
        #[source]
        source: CoreError,
    },
    #[error(transparent)]
    Core(#[from] CoreError),
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error(transparent)]
    Api(#[from] ApiError),
}

/// Loads `config.json` (if present), then applies `SPOTIFY_CLIENT_ID`: the
/// process environment wins, then `./.env`, then `<config_dir>/.env`. A
/// missing file is an error only when `path` was given explicitly.
pub async fn load_config(path: Option<PathBuf>) -> Result<Config, AppError> {
    let explicit = path.is_some();
    let path = match path {
        Some(path) => path,
        None => sp_core::config::config_file()?,
    };
    let shown = path.display().to_string();
    let config = match tokio::fs::read_to_string(&path).await {
        Ok(text) => Config::from_json_str(&text).map_err(|source| AppError::ParseConfig {
            path: shown,
            source,
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !explicit => Config::default(),
        Err(source) => {
            return Err(AppError::ReadConfig {
                path: shown,
                source,
            });
        }
    };
    let key = sp_core::config::CLIENT_ID_ENV;
    let from_env = std::env::var(key).ok().filter(|v| !v.trim().is_empty());
    let client_id = match from_env {
        Some(value) => Some(value),
        None => dotenv::find(key, sp_core::config::config_dir().ok().as_deref()).await,
    };
    Ok(config.with_client_id_override(client_id))
}

/// Writes the configuration to `config.json` (the default location unless
/// `path` is given), keeping keys this version does not know. The client id
/// is written only if the file already had one: one that came from the
/// environment or a `.env` file stays there.
pub async fn save_config(config: &Config, path: Option<PathBuf>) -> Result<(), AppError> {
    let path = match path {
        Some(path) => path,
        None => sp_core::config::config_file()?,
    };
    let shown = path.display().to_string();
    let io = |source| AppError::ReadConfig {
        path: shown.clone(),
        source,
    };
    let mut document = match tokio::fs::read_to_string(&path).await {
        Ok(text) => serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .filter(serde_json::Value::is_object)
            .unwrap_or_else(|| serde_json::json!({})),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(source) => return Err(io(source)),
    };
    let had_client_id = document.get("client_id").is_some_and(|v| !v.is_null());
    let ours = serde_json::to_value(config)
        .map_err(|e| AppError::Core(CoreError::InvalidConfig(e.to_string())))?;
    if let (Some(target), Some(ours)) = (document.as_object_mut(), ours.as_object()) {
        for (key, value) in ours {
            if key == "client_id" && !had_client_id {
                continue;
            }
            target.insert(key.clone(), value.clone());
        }
    }
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(io)?;
    }
    let text = serde_json::to_string_pretty(&document)
        .map_err(|e| AppError::Core(CoreError::InvalidConfig(e.to_string())))?;
    tokio::fs::write(
        &path,
        text + "
",
    )
    .await
    .map_err(io)
}

/// The OAuth session manager (real OS keyring; not touched until first use).
pub fn auth_manager(config: &Config) -> Result<AuthManager, AppError> {
    let auth_config = AuthConfig::from_config(config).map_err(|error| match error {
        AuthError::MissingClientId => AppError::MissingClientId {
            env: sp_core::config::CLIENT_ID_ENV,
            config_file: sp_core::config::config_file()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "config.json".into()),
        },
        other => other.into(),
    })?;
    Ok(AuthManager::new(auth_config)?)
}

/// A Web API client that shares its quota cooldown with other processes.
pub fn api_client(config: &Config) -> Result<ApiClient<AuthManager>, AppError> {
    Ok(with_cooldown(ApiClient::new(auth_manager(config)?)?))
}

fn with_cooldown(client: ApiClient<AuthManager>) -> ApiClient<AuthManager> {
    match sp_core::config::quota_cooldown_file() {
        Ok(path) => client.with_cooldown_file(path),
        Err(_) => client,
    }
}

/// Opens the shared cache; a frontend works without one, only slower.
fn open_cache() -> Option<Arc<Cache>> {
    let path = sp_core::config::cache_file().ok()?;
    match Cache::open(&path) {
        Ok(cache) => Some(Arc::new(cache)),
        Err(error) => {
            tracing::warn!(%error, "the cache is unavailable");
            None
        }
    }
}

/// The cover image store, keeping images under the data directory.
pub fn covers() -> Option<covers::Covers> {
    covers::Covers::new(sp_core::config::covers_dir().ok()).ok()
}

/// Forgets everything cached for the logged-in account.
pub fn clear_cache() -> Result<(), sp_cache::CacheError> {
    match sp_core::config::cache_file() {
        Ok(path) if path.exists() => Cache::open(&path)?.clear(),
        _ => Ok(()),
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct StartOptions {
    /// Start Soloist when no running daemon is discovered. A daemon started
    /// this way keeps running after the process exits.
    pub spawn_soloist: bool,
    /// Also deliver every inbound WebSocket frame as text.
    pub raw_frames: bool,
    /// Connect the Web API backend, so that search and library intents work.
    /// The login session is read from the OS keyring by the first request,
    /// not here: the keyring can stop to ask the user, and a frontend must
    /// be on screen by then. `AppState::auth` therefore stays `Unknown` until
    /// the first answer arrives.
    pub web_api: bool,
}

/// A running core and what a frontend needs to talk to it.
pub struct App {
    pub core: CoreHandle,
    pub state: watch::Receiver<Arc<AppState>>,
    pub raw_frames: Option<mpsc::Receiver<String>>,
    /// Why the Web API is unusable although it was asked for; the cache and
    /// lyrics still work.
    pub web_api_error: Option<String>,
}

/// Starts the Soloist backend, optionally the Web API backend, and the core
/// actor. Must be called from within a Tokio runtime. Never fails: backend
/// problems show up in [`AppState`].
pub fn start(config: &Config, options: StartOptions) -> App {
    let (raw_tx, raw_frames) = if options.raw_frames {
        let (tx, rx) = mpsc::channel(256);
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };
    let soloist = sp_soloist::spawn(SoloistConfig {
        device_name: config.device_name.clone(),
        spawn_if_missing: options.spawn_soloist,
        raw_frames: raw_tx,
        // A daemon we start outlives this process (the default), so its
        // output needs somewhere to go.
        log_file: sp_core::config::soloist_log_file().ok(),
        volume_file: sp_core::config::volume_file().ok(),
        extra_args: config
            .normalization
            .iter()
            .flat_map(|mode| ["--volume-normalization".to_string(), mode.clone()])
            .collect(),
        ..SoloistConfig::default()
    });
    let (mut actor, core) = CoreActor::new(soloist.events, soloist.commands);
    let mut web_api_error = None;
    if options.web_api {
        let client = api_client(config).map_err(|error| error.to_string());
        if let Err(error) = &client {
            web_api_error = Some(error.clone());
        }
        let backend = backend::spawn(client, open_cache(), LyricsClient::new().ok());
        actor = actor.with_api(backend.requests, backend.responses);
    }
    tokio::spawn(actor.run());
    let state = core.subscribe();
    App {
        core,
        state,
        raw_frames,
        web_api_error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn saving_keeps_unknown_keys_and_does_not_leak_the_client_id() {
        let dir = std::env::temp_dir().join(format!("sp-app-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(&path, r#"{"device_name": "old", "future_key": 7}"#).unwrap();
        let config = Config {
            client_id: Some("from-the-environment".into()),
            device_name: "new".into(),
            normalization: Some("loud".into()),
            ..Config::default()
        };
        save_config(&config, Some(path.clone())).await.unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"future_key\": 7"), "{text}");
        assert!(text.contains("\"device_name\": \"new\""), "{text}");
        assert!(text.contains("\"normalization\": \"loud\""), "{text}");
        assert!(!text.contains("from-the-environment"), "{text}");

        // A file that already names a client id keeps having one.
        std::fs::write(&path, r#"{"client_id": "in-the-file"}"#).unwrap();
        save_config(&config, Some(path.clone())).await.unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("from-the-environment"), "{text}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
