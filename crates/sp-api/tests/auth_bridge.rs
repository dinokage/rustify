//! The `sp-auth` bridge: `sp_auth::AuthManager` is a `TokenSource`.
//! Offline: an empty in-memory secret store, no keychain, no token endpoint.
#![cfg(feature = "sp-auth")]

mod support;

use std::sync::Arc;

use sp_api::{ApiClient, ApiError, TokenError, TokenSource};
use sp_auth::{AuthConfig, AuthManager, MemoryStore};
use support::{MockResponse, MockServer};

fn logged_out_manager() -> AuthManager {
    let meta_path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("sp-api-bridge-test-auth-meta-does-not-exist.json");
    let config = AuthConfig::new("fake-client-id", 0, meta_path).expect("auth config");
    AuthManager::with_store(config, Arc::new(MemoryStore::new()))
}

#[tokio::test]
async fn auth_manager_errors_map_to_token_errors() {
    let manager = logged_out_manager();
    assert_eq!(
        TokenSource::access_token(&manager).await,
        Err(TokenError::NotLoggedIn)
    );
    assert_eq!(
        TokenSource::force_refresh(&manager).await,
        Err(TokenError::NotLoggedIn)
    );
}

#[tokio::test]
async fn api_client_accepts_an_auth_manager_and_never_calls_out_when_logged_out() {
    let server = MockServer::always(MockResponse::fixture("me.json")).await;
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let client = ApiClient::with_http_client(logged_out_manager(), http)
        .unwrap()
        .with_base_url(&server.base_url())
        .unwrap();

    assert!(matches!(
        client.me().await,
        Err(ApiError::Auth(TokenError::NotLoggedIn))
    ));
    assert_eq!(server.hits(), 0);

    // The production constructor takes the manager directly as well.
    let production = ApiClient::new(logged_out_manager()).unwrap();
    assert_eq!(production.base_url(), sp_api::DEFAULT_BASE_URL);
}
