//! Shared configuration and well-known paths (pure path computation, no file I/O).

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Application / Connect device / keyring service name.
pub const APP_NAME: &str = "spotify-rust";

/// Default callback port: `0` lets the OS pick a free one.
///
/// Spotify's PKCE flow accepts any port on a loopback redirect URI as long as
/// the path matches a registered loopback URI, so nothing needs to be pinned.
pub const DEFAULT_REDIRECT_PORT: u16 = 0;

/// The loopback redirect URI to register in the Spotify Developer Dashboard.
/// The Dashboard requires *a* port; at login any port may be used.
pub const REGISTERED_REDIRECT_URI: &str = "http://127.0.0.1:8000/callback";

/// Environment variable overriding [`Config::client_id`].
pub const CLIENT_ID_ENV: &str = "SPOTIFY_CLIENT_ID";

/// Current wall-clock time as Unix epoch milliseconds.
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn project_dirs() -> Result<ProjectDirs, CoreError> {
    ProjectDirs::from("", "", APP_NAME).ok_or(CoreError::NoHomeDirectory)
}

/// Directory for persistent app data (log file, auth metadata, later the cache DB).
pub fn data_dir() -> Result<PathBuf, CoreError> {
    Ok(project_dirs()?.data_dir().to_path_buf())
}

/// Directory holding `config.json`.
pub fn config_dir() -> Result<PathBuf, CoreError> {
    Ok(project_dirs()?.config_dir().to_path_buf())
}

/// `<config_dir>/config.json`.
pub fn config_file() -> Result<PathBuf, CoreError> {
    Ok(config_dir()?.join("config.json"))
}

/// `<data_dir>/spotify-rust.log` — where TUI-safe file logging goes.
pub fn log_file() -> Result<PathBuf, CoreError> {
    Ok(data_dir()?.join("spotify-rust.log"))
}

/// `<data_dir>/soloist.log` — stdout/stderr of a Soloist daemon we spawned.
pub fn soloist_log_file() -> Result<PathBuf, CoreError> {
    Ok(data_dir()?.join("soloist.log"))
}

/// `<data_dir>/volume` — last volume seen, restored when we start Soloist.
pub fn volume_file() -> Result<PathBuf, CoreError> {
    Ok(data_dir()?.join("volume"))
}

/// `<data_dir>/quota_cooldown` — Web API lockout deadline shared by all frontends.
/// Directory of downloaded cover images.
pub fn covers_dir() -> Result<PathBuf, CoreError> {
    Ok(data_dir()?.join("covers"))
}

/// SQLite cache shared by the frontends.
pub fn cache_file() -> Result<PathBuf, CoreError> {
    Ok(data_dir()?.join("cache.sqlite"))
}

pub fn quota_cooldown_file() -> Result<PathBuf, CoreError> {
    Ok(data_dir()?.join("quota_cooldown"))
}

/// User configuration. Contains no secrets: the OAuth client id of a PKCE app
/// is public, and tokens live only in the OS keyring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Client ID of the user's Personal-tier Spotify Developer app.
    pub client_id: Option<String>,
    /// Port the login callback listener binds on `127.0.0.1`. `0` (default)
    /// means OS-assigned; pin a port only if something requires it.
    pub redirect_port: u16,
    /// Spotify Connect device name passed to Soloist.
    pub device_name: String,
    /// Loudness normalization Soloist starts with: `off`, `quiet`, `normal`,
    /// `loud` or `auto`. `None` leaves Soloist's own default. Takes effect
    /// the next time the daemon is started.
    pub normalization: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            client_id: None,
            redirect_port: DEFAULT_REDIRECT_PORT,
            device_name: APP_NAME.to_string(),
            normalization: None,
        }
    }
}

impl Config {
    /// Parses the contents of `config.json`. Unknown keys are ignored and
    /// missing keys take their defaults.
    pub fn from_json_str(json: &str) -> Result<Self, CoreError> {
        let config: Self =
            serde_json::from_str(json).map_err(|e| CoreError::InvalidConfig(e.to_string()))?;
        config.validated()
    }

    /// The values Soloist accepts for `--volume-normalization`.
    pub const NORMALIZATION_MODES: [&'static str; 5] = ["off", "quiet", "normal", "loud", "auto"];

    /// The file contents for this configuration.
    pub fn to_json_string(&self) -> Result<String, CoreError> {
        serde_json::to_string_pretty(self).map_err(|e| CoreError::InvalidConfig(e.to_string()))
    }

    /// Applies an explicit client id override (e.g. from `SPOTIFY_CLIENT_ID`),
    /// ignoring blank values.
    pub fn with_client_id_override(mut self, client_id: Option<String>) -> Self {
        if let Some(id) = client_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            self.client_id = Some(id);
        }
        self
    }

    fn validated(mut self) -> Result<Self, CoreError> {
        self.client_id = self
            .client_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if self.device_name.trim().is_empty() {
            return Err(CoreError::InvalidConfig(
                "device_name must not be empty".into(),
            ));
        }
        self.normalization = self
            .normalization
            .map(|mode| mode.trim().to_lowercase())
            .filter(|mode| !mode.is_empty());
        if let Some(mode) = &self.normalization
            && !Self::NORMALIZATION_MODES.contains(&mode.as_str())
        {
            return Err(CoreError::InvalidConfig(format!(
                "normalization must be one of {}",
                Self::NORMALIZATION_MODES.join(", ")
            )));
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_is_checked_and_survives_a_round_trip() {
        let config = Config::from_json_str(r#"{"normalization": " Loud "}"#).unwrap();
        assert_eq!(config.normalization.as_deref(), Some("loud"));
        let again = Config::from_json_str(&config.to_json_string().unwrap()).unwrap();
        assert_eq!(again, config);
        assert!(Config::from_json_str(r#"{"normalization": "deafening"}"#).is_err());
        assert_eq!(
            Config::from_json_str(r#"{"normalization": ""}"#)
                .unwrap()
                .normalization,
            None
        );
    }

    #[test]
    fn defaults() {
        let config = Config::from_json_str("{}").unwrap();
        assert_eq!(config, Config::default());
        assert_eq!(config.redirect_port, 0);
        assert_eq!(config.device_name, "spotify-rust");
    }

    #[test]
    fn parses_and_ignores_unknown_keys() {
        let config =
            Config::from_json_str(r#"{"client_id":" abc ","redirect_port":8888,"future":1}"#)
                .unwrap();
        assert_eq!(config.client_id.as_deref(), Some("abc"));
        assert_eq!(config.redirect_port, 8888);
    }

    #[test]
    fn rejects_invalid() {
        assert!(Config::from_json_str("nope").is_err());
        assert!(Config::from_json_str(r#"{"device_name":"  "}"#).is_err());
    }

    #[test]
    fn env_override() {
        let config = Config::default().with_client_id_override(Some("  ".into()));
        assert_eq!(config.client_id, None);
        let config = config.with_client_id_override(Some("xyz".into()));
        assert_eq!(config.client_id.as_deref(), Some("xyz"));
    }

    #[test]
    fn paths_are_namespaced() {
        let log = log_file().unwrap();
        assert!(log.ends_with("spotify-rust.log"));
        assert!(
            config_file()
                .unwrap()
                .to_string_lossy()
                .contains("spotify-rust")
        );
        assert!(now_unix_ms() > 1_700_000_000_000);
    }
}
