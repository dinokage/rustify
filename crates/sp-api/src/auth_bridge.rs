//! Bridges `sp_auth::AuthManager` to this crate's [`TokenSource`].
//!
//! Kept behind the default-on `sp-auth` feature so the client itself has no hard
//! dependency on the auth implementation.

use sp_auth::{AuthError, AuthManager};

use crate::token::{TokenError, TokenSource};

fn map_auth_error(error: AuthError) -> TokenError {
    match error {
        AuthError::NotLoggedIn => TokenError::NotLoggedIn,
        AuthError::NeedsReauth => TokenError::NeedsReauth,
        other => TokenError::Other(other.to_string()),
    }
}

impl TokenSource for AuthManager {
    async fn access_token(&self) -> Result<String, TokenError> {
        AuthManager::access_token(self)
            .await
            .map_err(map_auth_error)
    }

    async fn force_refresh(&self) -> Result<String, TokenError> {
        AuthManager::force_refresh(self)
            .await
            .map_err(map_auth_error)
    }
}
