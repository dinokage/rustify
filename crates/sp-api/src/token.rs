//! Where the client gets its bearer tokens from.

use std::future::Future;
use std::sync::Arc;

use thiserror::Error;

/// Why a [`TokenSource`] could not produce an access token.
///
/// This is sp-api's own error type so the client does not depend on the
/// concrete auth implementation. Messages must never contain token material.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TokenError {
    /// No credentials are stored; the user has to log in first.
    #[error("not logged in")]
    NotLoggedIn,
    /// The stored credentials were rejected or have expired; a new login is required.
    #[error("re-authentication required")]
    NeedsReauth,
    /// Any other failure (network error during refresh, keyring failure, ...).
    #[error("{0}")]
    Other(String),
}

/// Supplies OAuth access tokens to the [`ApiClient`](crate::ApiClient).
///
/// `access_token` is called before every request and should return a cached
/// token while it is still valid. `force_refresh` is called at most once per
/// request, after the API answered `401`, and must return a freshly minted token.
pub trait TokenSource: Send + Sync {
    fn access_token(&self) -> impl Future<Output = Result<String, TokenError>> + Send;
    fn force_refresh(&self) -> impl Future<Output = Result<String, TokenError>> + Send;
}

impl<T: TokenSource> TokenSource for Arc<T> {
    fn access_token(&self) -> impl Future<Output = Result<String, TokenError>> + Send {
        (**self).access_token()
    }

    fn force_refresh(&self) -> impl Future<Output = Result<String, TokenError>> + Send {
        (**self).force_refresh()
    }
}

impl<T: TokenSource> TokenSource for &T {
    fn access_token(&self) -> impl Future<Output = Result<String, TokenError>> + Send {
        (**self).access_token()
    }

    fn force_refresh(&self) -> impl Future<Output = Result<String, TokenError>> + Send {
        (**self).force_refresh()
    }
}
