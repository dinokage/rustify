use std::path::PathBuf;
use std::time::Duration;

use crate::error::AuthError;

/// Spotify authorization endpoint.
pub const DEFAULT_AUTHORIZE_URL: &str = "https://accounts.spotify.com/authorize";
/// Spotify token endpoint.
pub const DEFAULT_TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
/// How long [`crate::PendingLogin::complete`] waits for the browser redirect.
pub const DEFAULT_CALLBACK_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Per-request timeout for token endpoint calls.
pub const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(30);
/// File name of the non-secret auth metadata inside the data directory.
pub const META_FILE_NAME: &str = "auth_meta.json";
/// File name of the cross-process refresh lock, next to the metadata file.
pub const LOCK_FILE_NAME: &str = "auth.lock";

/// Scopes requested at login (ARCHITECTURE §3.3).
///
/// Least privilege: only what a PRD feature needs. Deliberately absent:
/// `user-read-private` / `user-read-email` (Personal-tier apps never receive
/// that data), `playlist-read-collaborative` (no endpoint requires it),
/// `ugc-image-upload` (no cover-upload feature) and
/// `user-read-currently-playing` (playback state comes from Soloist).
pub const SCOPES: &[&str] = &[
    "user-top-read",
    "user-read-recently-played",
    "user-library-read",
    "user-library-modify",
    "user-follow-read",
    // Following artists goes through PUT/DELETE /me/library with artist URIs.
    "user-follow-modify",
    "playlist-read-private",
    "playlist-modify-public",
    "playlist-modify-private",
    // Remote Connect device discovery + transfer.
    "user-read-playback-state",
    "user-modify-playback-state",
];

/// Settings for [`crate::AuthManager`]. Contains no secrets (a PKCE client id
/// is public).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthConfig {
    /// Client ID of the user's Spotify Developer app.
    pub client_id: String,
    /// Port of the registered `http://127.0.0.1:<port>/callback` redirect URI.
    /// `0` binds an ephemeral port (tests only; Spotify requires an exact match).
    pub redirect_port: u16,
    /// Authorization endpoint (overridable for tests).
    pub authorize_url: String,
    /// Token endpoint (overridable so tests can use a local mock server).
    pub token_url: String,
    /// Overall time [`crate::PendingLogin::complete`] waits for the callback.
    pub callback_timeout: Duration,
    /// Per-request timeout for token endpoint calls.
    pub http_timeout: Duration,
    /// Location of the non-secret `auth_meta.json`.
    pub meta_path: PathBuf,
    /// Advisory lock file serialising token refreshes across processes that
    /// share one keyring entry (defaults to `auth.lock` next to `meta_path`).
    pub lock_path: PathBuf,
}

impl AuthConfig {
    /// Builds a config with the production endpoints and default timeouts.
    pub fn new(
        client_id: impl Into<String>,
        redirect_port: u16,
        meta_path: impl Into<PathBuf>,
    ) -> Result<Self, AuthError> {
        let client_id = client_id.into().trim().to_string();
        if client_id.is_empty() {
            return Err(AuthError::MissingClientId);
        }
        let meta_path = meta_path.into();
        let lock_path = meta_path.with_file_name(LOCK_FILE_NAME);
        Ok(Self {
            client_id,
            redirect_port,
            authorize_url: DEFAULT_AUTHORIZE_URL.to_string(),
            token_url: DEFAULT_TOKEN_URL.to_string(),
            callback_timeout: DEFAULT_CALLBACK_TIMEOUT,
            http_timeout: DEFAULT_HTTP_TIMEOUT,
            meta_path,
            lock_path,
        })
    }

    /// Derives the auth config from the user config; the metadata file goes to
    /// `<sp_core::config::data_dir()>/auth_meta.json`.
    ///
    /// Returns [`AuthError::MissingClientId`] when no client id is configured.
    pub fn from_config(config: &sp_core::Config) -> Result<Self, AuthError> {
        let client_id = config
            .client_id
            .as_deref()
            .ok_or(AuthError::MissingClientId)?;
        let meta_path = sp_core::config::data_dir()?.join(META_FILE_NAME);
        Self::new(client_id, config.redirect_port, meta_path)
    }

    /// `http://127.0.0.1:<port>/callback` for the given bound port (never `localhost`).
    pub(crate) fn redirect_uri_for(port: u16) -> String {
        format!("http://127.0.0.1:{port}/callback")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_match_architecture() {
        assert_eq!(SCOPES.len(), 11);
        let mut sorted = SCOPES.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 11, "scopes must be unique");
        assert!(SCOPES.contains(&"user-modify-playback-state"));
        assert!(SCOPES.contains(&"user-follow-modify"));
        // Least privilege: scopes with no PRD feature behind them stay out.
        for unused in [
            "user-read-private",
            "user-read-email",
            "playlist-read-collaborative",
            "ugc-image-upload",
            "user-read-currently-playing",
        ] {
            assert!(
                !SCOPES.contains(&unused),
                "{unused} should not be requested"
            );
        }
    }

    #[test]
    fn from_config_requires_client_id() {
        let config = sp_core::Config::default();
        assert!(matches!(
            AuthConfig::from_config(&config),
            Err(AuthError::MissingClientId)
        ));
        assert!(matches!(
            AuthConfig::new("  ", 8000, "meta.json"),
            Err(AuthError::MissingClientId)
        ));
    }

    #[test]
    fn from_config_uses_defaults() {
        let config = sp_core::Config::default().with_client_id_override(Some("abc".into()));
        let auth = AuthConfig::from_config(&config).unwrap();
        assert_eq!(auth.client_id, "abc");
        assert_eq!(auth.redirect_port, 0);
        assert_eq!(auth.authorize_url, "https://accounts.spotify.com/authorize");
        assert_eq!(auth.token_url, "https://accounts.spotify.com/api/token");
        assert_eq!(auth.callback_timeout, Duration::from_secs(300));
        assert!(auth.meta_path.ends_with("auth_meta.json"));
        assert!(auth.lock_path.ends_with("auth.lock"));
        assert_eq!(auth.lock_path.parent(), auth.meta_path.parent());
        assert_eq!(
            AuthConfig::redirect_uri_for(8000),
            "http://127.0.0.1:8000/callback"
        );
    }
}
