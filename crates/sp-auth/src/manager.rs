//! [`AuthManager`]: login, cached access tokens, single-flight refresh.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use sp_core::AuthState;
use tokio::net::TcpListener;
use tokio::sync::Mutex;

use crate::callback;
use crate::config::{AuthConfig, SCOPES};
use crate::error::AuthError;
use crate::expiry::RefreshExpiry;
use crate::meta::{self, AuthMeta};
use crate::pkce;
use crate::store::{KeyringStore, REFRESH_TOKEN_KEY, SecretStore};
use crate::token::{self, TokenFailure, TokenResponse};

/// Wall clock returning Unix epoch milliseconds (injectable for tests).
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// A cached access token is reused only while it has more than this left.
const ACCESS_TOKEN_MARGIN_MS: u64 = 60_000;

/// How often a contended cross-process refresh lock is retried.
const LOCK_POLL: Duration = Duration::from_millis(25);
/// Extra wait on top of the HTTP timeout before refreshing without the lock.
const LOCK_GRACE: Duration = Duration::from_secs(5);

/// Owns the OAuth session. Cheap to clone; all clones share one token cache
/// and one refresh lock.
#[derive(Clone)]
pub struct AuthManager {
    inner: Arc<Inner>,
}

struct Inner {
    config: AuthConfig,
    store: Arc<dyn SecretStore>,
    clock: Clock,
    client: OnceLock<reqwest::Client>,
    /// In-memory access token; the mutex doubles as the single-flight lock.
    cache: Mutex<Option<CachedToken>>,
    /// Bumped whenever a new access token is obtained.
    generation: AtomicU64,
    /// Set after `invalid_grant` until the next login or logout.
    needs_reauth: AtomicBool,
}

struct CachedToken {
    access_token: String,
    expires_at_ms: u64,
}

impl CachedToken {
    fn is_fresh(&self, now_ms: u64) -> bool {
        self.expires_at_ms > now_ms.saturating_add(ACCESS_TOKEN_MARGIN_MS)
    }
}

impl fmt::Debug for AuthManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthManager")
            .field("client_id", &self.inner.config.client_id)
            .field("redirect_port", &self.inner.config.redirect_port)
            .finish_non_exhaustive()
    }
}

impl AuthManager {
    /// Creates a manager backed by the real OS keyring (service
    /// `"spotify-rust"`). The keyring is not accessed until first use.
    pub fn new(config: AuthConfig) -> Result<Self, AuthError> {
        let manager = Self::with_store(config, Arc::new(KeyringStore::new()));
        manager.inner.client()?;
        Ok(manager)
    }

    /// Creates a manager with a custom secret store and the system clock.
    pub fn with_store(config: AuthConfig, store: Arc<dyn SecretStore>) -> Self {
        Self::with_store_and_clock(config, store, Arc::new(sp_core::now_unix_ms))
    }

    /// Creates a manager with a custom secret store and clock.
    pub fn with_store_and_clock(
        config: AuthConfig,
        store: Arc<dyn SecretStore>,
        clock: Clock,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                store,
                clock,
                client: OnceLock::new(),
                cache: Mutex::new(None),
                generation: AtomicU64::new(0),
                needs_reauth: AtomicBool::new(false),
            }),
        }
    }

    /// The configuration this manager was built with.
    pub fn config(&self) -> &AuthConfig {
        &self.inner.config
    }

    /// Returns a valid access token: the cached one while it has more than
    /// ~60 s left, otherwise a refreshed one. Concurrent callers share a
    /// single refresh request.
    ///
    /// Errors: [`AuthError::NotLoggedIn`] without a stored refresh token,
    /// [`AuthError::NeedsReauth`] once the grant was rejected (credentials are
    /// cleared and no further requests are made); transport and server
    /// errors leave the stored credentials untouched.
    pub async fn access_token(&self) -> Result<String, AuthError> {
        {
            let cache = self.inner.cache.lock().await;
            if let Some(token) = cache.as_ref().filter(|t| t.is_fresh((self.inner.clock)())) {
                return Ok(token.access_token.clone());
            }
        }
        self.run_refresh(None).await
    }

    /// Refreshes even if the cached token still looks valid (call after the
    /// Web API answered 401). If another caller completed a refresh while
    /// this one waited for the lock, that token is reused instead of
    /// refreshing twice.
    pub async fn force_refresh(&self) -> Result<String, AuthError> {
        let seen = self.inner.generation.load(Ordering::SeqCst);
        self.run_refresh(Some(seen)).await
    }

    /// Runs the refresh on its own task so that a cancelled caller cannot
    /// abort it between the server rotating the refresh token and the new
    /// token reaching the keyring.
    async fn run_refresh(&self, forced_from: Option<u64>) -> Result<String, AuthError> {
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move { inner.refresh(forced_from).await })
            .await
            .map_err(|e| AuthError::Internal(e.to_string()))?
    }

    /// Current session status for frontends. Never fails: storage problems
    /// are logged and reported as [`AuthState::Unknown`].
    pub async fn state(&self) -> AuthState {
        if self.inner.needs_reauth.load(Ordering::SeqCst) {
            return AuthState::NeedsReauth;
        }
        match self.inner.store_get().await {
            Ok(None) => AuthState::LoggedOut,
            Ok(Some(_)) => match self.refresh_expiry().await {
                Ok(Some(expiry)) => expiry.to_auth_state(),
                Ok(None) => AuthState::LoggedIn {
                    refresh_expires_in_days: None,
                },
                Err(error) => {
                    tracing::warn!(%error, "could not read auth metadata");
                    AuthState::LoggedIn {
                        refresh_expires_in_days: None,
                    }
                }
            },
            Err(error) => {
                tracing::warn!(%error, "could not read the secret store");
                AuthState::Unknown
            }
        }
    }

    /// Non-secret metadata of the current authorization, if any.
    pub async fn meta(&self) -> Result<Option<AuthMeta>, AuthError> {
        meta::load(&self.inner.config.meta_path).await
    }

    /// Position in the 180-day refresh-token lifetime; `None` when no
    /// authorization time is recorded.
    pub async fn refresh_expiry(&self) -> Result<Option<RefreshExpiry>, AuthError> {
        let now = (self.inner.clock)();
        Ok(self
            .meta()
            .await?
            .map(|m| RefreshExpiry::from_authorized_at(m.authorized_at_ms, now)))
    }

    /// Starts a login: binds the loopback callback listener on
    /// `127.0.0.1:<redirect_port>` and returns the authorize URL to open.
    ///
    /// Returns [`AuthError::PortInUse`] if the port is taken.
    pub async fn begin_login(&self) -> Result<PendingLogin, AuthError> {
        let config = &self.inner.config;
        // Validate endpoints before grabbing the port.
        self.inner.client()?;
        let mut url = url::Url::parse(&config.authorize_url)
            .map_err(|e| AuthError::InvalidConfig(format!("authorize_url: {e}")))?;

        let listener = callback::bind(config.redirect_port).await?;
        let redirect_uri = AuthConfig::redirect_uri_for(listener.local_addr()?.port());
        let code_verifier = pkce::generate_verifier();
        let state = pkce::generate_state();

        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &config.client_id)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", &pkce::challenge_s256(&code_verifier))
            .append_pair("state", &state)
            .append_pair("scope", &SCOPES.join(" "));

        Ok(PendingLogin {
            authorize_url: url.into(),
            redirect_uri,
            timeout: config.callback_timeout,
            listener,
            code_verifier,
            state,
            manager: self.clone(),
        })
    }

    /// Forgets the session: drops the cached access token, deletes the
    /// keyring secret and the metadata file.
    pub async fn logout(&self) -> Result<(), AuthError> {
        let mut cache = self.inner.cache.lock().await;
        *cache = None;
        self.inner.store_delete().await?;
        meta::remove(&self.inner.config.meta_path).await?;
        self.inner.needs_reauth.store(false, Ordering::SeqCst);
        tracing::info!("logged out of Spotify");
        Ok(())
    }
}

impl Inner {
    fn client(&self) -> Result<&reqwest::Client, AuthError> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }
        let client = token::build_client(&self.config.token_url, self.config.http_timeout)?;
        Ok(self.client.get_or_init(|| client))
    }

    async fn store_op<T, F>(&self, op: F) -> Result<T, AuthError>
    where
        T: Send + 'static,
        F: FnOnce(&dyn SecretStore) -> Result<T, AuthError> + Send + 'static,
    {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || op(store.as_ref()))
            .await
            .map_err(|e| AuthError::Internal(e.to_string()))?
    }

    async fn store_get(&self) -> Result<Option<String>, AuthError> {
        self.store_op(|s| s.get(REFRESH_TOKEN_KEY)).await
    }

    async fn store_set(&self, secret: String) -> Result<(), AuthError> {
        self.store_op(move |s| s.set(REFRESH_TOKEN_KEY, &secret))
            .await
    }

    async fn store_delete(&self) -> Result<(), AuthError> {
        self.store_op(|s| s.delete(REFRESH_TOKEN_KEY)).await
    }

    fn cache_token(&self, slot: &mut Option<CachedToken>, response: &TokenResponse) -> String {
        *slot = Some(CachedToken {
            access_token: response.access_token.clone(),
            expires_at_ms: (self.clock)().saturating_add(response.expires_in_ms()),
        });
        self.generation.fetch_add(1, Ordering::SeqCst);
        response.access_token.clone()
    }

    /// Single-flight refresh. `forced_from` is the token generation a
    /// `force_refresh` caller observed; `None` means "only if stale".
    async fn refresh(&self, forced_from: Option<u64>) -> Result<String, AuthError> {
        let mut cache = self.cache.lock().await;

        let may_reuse = match forced_from {
            None => true,
            Some(seen) => self.generation.load(Ordering::SeqCst) != seen,
        };
        if may_reuse && let Some(token) = cache.as_ref().filter(|t| t.is_fresh((self.clock)())) {
            return Ok(token.access_token.clone());
        }
        if self.needs_reauth.load(Ordering::SeqCst) {
            return Err(AuthError::NeedsReauth);
        }
        // Other processes (a second frontend) share the keyring entry. Hold a
        // cross-process lock so only one of us spends the refresh token, and
        // read the token only after the lock is ours.
        let _process_lock = self.lock_across_processes().await;

        // A token Spotify already rejected in this call.
        let mut rejected: Option<String> = None;
        loop {
            let Some(refresh_token) = self.store_get().await? else {
                *cache = None;
                if rejected.is_some() {
                    self.needs_reauth.store(true, Ordering::SeqCst);
                    return Err(AuthError::NeedsReauth);
                }
                return Err(AuthError::NotLoggedIn);
            };
            if rejected.as_deref() == Some(refresh_token.as_str()) {
                return Err(self.discard_session(&mut cache).await);
            }

            let result = token::refresh(
                self.client()?,
                &self.config.token_url,
                &self.config.client_id,
                &refresh_token,
            )
            .await;
            match result {
                Ok(response) => {
                    // Spotify may rotate the refresh token; authorized_at is
                    // deliberately left at the original authorization time.
                    if let Some(rotated) = response.refresh_token.as_ref()
                        && !rotated.is_empty()
                        && *rotated != refresh_token
                    {
                        self.store_set(rotated.clone()).await?;
                        tracing::debug!("stored rotated refresh token");
                    }
                    tracing::debug!("access token refreshed");
                    return Ok(self.cache_token(&mut cache, &response));
                }
                Err(TokenFailure::InvalidGrant { .. }) if rejected.is_none() => {
                    // Before giving the session up, look again: a process that
                    // does not take the lock may have rotated the token while
                    // our request was in flight. The next pass discards the
                    // session if the stored token is still the rejected one.
                    tracing::debug!("refresh token rejected; re-reading the secret store");
                    rejected = Some(refresh_token);
                }
                Err(TokenFailure::InvalidGrant { .. }) => {
                    return Err(self.discard_session(&mut cache).await);
                }
                Err(TokenFailure::Other(error)) => return Err(error),
            }
        }
    }

    /// The grant is dead: forget it everywhere and require a new login.
    async fn discard_session(&self, cache: &mut Option<CachedToken>) -> AuthError {
        tracing::warn!("refresh token rejected (invalid_grant); clearing stored credentials");
        *cache = None;
        self.needs_reauth.store(true, Ordering::SeqCst);
        if let Err(error) = self.store_delete().await {
            tracing::warn!(%error, "failed to delete the rejected refresh token");
        }
        if let Err(error) = meta::remove(&self.config.meta_path).await {
            tracing::warn!(%error, "failed to delete auth metadata");
        }
        AuthError::NeedsReauth
    }

    /// Takes the advisory file lock shared by every process using this
    /// session. Returns `None` (and proceeds unlocked) if the lock cannot be
    /// opened or is still held after the longest a refresh can take: a stuck
    /// peer must not block logins forever, and the re-read after
    /// `invalid_grant` covers the unlocked case.
    async fn lock_across_processes(&self) -> Option<std::fs::File> {
        let path = self.config.lock_path.clone();
        let opened = tokio::task::spawn_blocking(move || {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
        })
        .await;
        let file = match opened {
            Ok(Ok(file)) => file,
            Ok(Err(error)) => {
                tracing::warn!(%error, "cannot open the auth lock file; refreshing unlocked");
                return None;
            }
            Err(error) => {
                tracing::warn!(%error, "auth lock task failed; refreshing unlocked");
                return None;
            }
        };
        let give_up = tokio::time::Instant::now() + self.config.http_timeout + LOCK_GRACE;
        loop {
            match file.try_lock() {
                Ok(()) => return Some(file),
                Err(std::fs::TryLockError::WouldBlock) => {
                    if tokio::time::Instant::now() >= give_up {
                        tracing::warn!(
                            "auth lock still held by another process; refreshing unlocked"
                        );
                        return None;
                    }
                    tokio::time::sleep(LOCK_POLL).await;
                }
                Err(std::fs::TryLockError::Error(error)) => {
                    tracing::warn!(%error, "cannot lock the auth lock file; refreshing unlocked");
                    return None;
                }
            }
        }
    }

    /// Exchanges the authorization code and persists the new session.
    async fn finish_login(
        &self,
        code: &str,
        code_verifier: &str,
        redirect_uri: &str,
    ) -> Result<(), AuthError> {
        let mut cache = self.cache.lock().await;
        let response = token::exchange_code(
            self.client()?,
            &self.config.token_url,
            &self.config.client_id,
            code,
            redirect_uri,
            code_verifier,
        )
        .await
        .map_err(TokenFailure::into_auth_error)?;

        let refresh_token = response
            .refresh_token
            .clone()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| AuthError::InvalidTokenResponse("missing refresh_token".to_string()))?;
        let scopes: Vec<String> = match response.scope.as_deref() {
            Some(scope) if !scope.trim().is_empty() => {
                scope.split_ascii_whitespace().map(str::to_string).collect()
            }
            _ => SCOPES.iter().map(|s| (*s).to_string()).collect(),
        };

        self.store_set(refresh_token).await?;
        let meta = AuthMeta {
            authorized_at_ms: (self.clock)(),
            scopes,
        };
        meta::save(&self.config.meta_path, &meta).await?;
        self.needs_reauth.store(false, Ordering::SeqCst);
        self.cache_token(&mut cache, &response);
        tracing::info!("Spotify login completed");
        Ok(())
    }
}

/// A login in progress: the callback listener is already bound. Open
/// [`PendingLogin::authorize_url`] in a browser, then await
/// [`PendingLogin::complete`]. Dropping it closes the listener.
pub struct PendingLogin {
    /// URL the user must open to grant access.
    pub authorize_url: String,
    redirect_uri: String,
    timeout: Duration,
    listener: TcpListener,
    code_verifier: String,
    state: String,
    manager: AuthManager,
}

impl fmt::Debug for PendingLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The authorize URL embeds `state`, so it is not printed either.
        f.debug_struct("PendingLogin")
            .field("redirect_uri", &self.redirect_uri)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl PendingLogin {
    /// The `http://127.0.0.1:<port>/callback` URI this login listens on.
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// How long [`PendingLogin::complete`] waits for the redirect.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Waits for the browser redirect, verifies `state`, exchanges the code
    /// (PKCE, no client secret) and stores the session.
    ///
    /// Errors include [`AuthError::CallbackTimeout`], [`AuthError::StateMismatch`],
    /// [`AuthError::AccessDenied`] and token endpoint failures. A failed login
    /// leaves any previously stored session untouched.
    pub async fn complete(self) -> Result<(), AuthError> {
        let Self {
            redirect_uri,
            timeout,
            listener,
            code_verifier,
            state,
            manager,
            ..
        } = self;
        let code = tokio::time::timeout(timeout, callback::wait_for_code(listener, &state))
            .await
            .map_err(|_| AuthError::CallbackTimeout)??;
        manager
            .inner
            .finish_login(&code, &code_verifier, &redirect_uri)
            .await
    }
}
