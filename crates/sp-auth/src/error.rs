use thiserror::Error;

/// Errors produced by the auth layer. No variant ever carries a token,
/// authorization code or PKCE verifier.
#[derive(Debug, Error)]
pub enum AuthError {
    #[error(
        "no Spotify client id configured (set `client_id` in config.json or SPOTIFY_CLIENT_ID)"
    )]
    MissingClientId,
    #[error("invalid auth configuration: {0}")]
    InvalidConfig(String),
    #[error("not logged in")]
    NotLoggedIn,
    #[error("the Spotify session expired or was revoked; log in again")]
    NeedsReauth,
    #[error("OAuth callback `state` did not match; login aborted")]
    StateMismatch,
    #[error("access was denied on the Spotify consent screen")]
    AccessDenied,
    #[error("authorization failed: {0}")]
    Authorization(String),
    #[error("malformed OAuth callback: {0}")]
    InvalidCallback(&'static str),
    #[error("timed out waiting for the OAuth callback")]
    CallbackTimeout,
    #[error("callback port {0} on 127.0.0.1 is already in use")]
    PortInUse(u16),
    #[error("HTTP transport error talking to the token endpoint: {0}")]
    Http(#[from] reqwest::Error),
    #[error("token endpoint returned HTTP {status}: {error}{}", description.as_deref().map(|d| format!(" ({d})")).unwrap_or_default())]
    TokenEndpoint {
        status: u16,
        error: String,
        description: Option<String>,
    },
    #[error("unusable token endpoint response: {0}")]
    InvalidTokenResponse(String),
    #[error("OS keyring error: {0}")]
    Keyring(String),
    #[error("auth metadata error: {0}")]
    Meta(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Core(#[from] sp_core::CoreError),
    #[error("internal auth task failure: {0}")]
    Internal(String),
}
