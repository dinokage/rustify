//! Spotify OAuth 2.0 Authorization Code + PKCE and token lifecycle.
//!
//! * No client secret is ever used or sent.
//! * The redirect URI is always `http://127.0.0.1:<port>/callback`.
//! * The refresh token lives only in the OS keyring (service `"spotify-rust"`);
//!   the access token is cached in memory only.
//! * Non-secret metadata (`authorized_at_ms`, granted scopes) is kept in
//!   `<data_dir>/auth_meta.json` to track the 180-day refresh-token lifetime.
//! * Opening the browser is the caller's job: [`AuthManager::begin_login`]
//!   returns a [`PendingLogin`] carrying the authorize URL, and
//!   [`PendingLogin::complete`] waits for the loopback callback.

mod callback;
mod config;
mod error;
pub mod expiry;
mod manager;
mod meta;
pub mod pkce;
mod store;
mod token;

pub use config::{
    AuthConfig, DEFAULT_AUTHORIZE_URL, DEFAULT_CALLBACK_TIMEOUT, DEFAULT_HTTP_TIMEOUT,
    DEFAULT_TOKEN_URL, META_FILE_NAME, SCOPES,
};
pub use error::AuthError;
pub use expiry::{REFRESH_TOKEN_LIFETIME_DAYS, REFRESH_WARNING_DAYS, RefreshExpiry};
pub use manager::{AuthManager, Clock, PendingLogin};
pub use meta::AuthMeta;
pub use store::{KeyringStore, MemoryStore, REFRESH_TOKEN_KEY, SecretStore};
