//! End-to-end tests against an in-process mock token server. Fully offline:
//! no real network, no OS keyring.

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sp_auth::{
    AuthConfig, AuthError, AuthManager, AuthMeta, Clock, MemoryStore, REFRESH_TOKEN_KEY,
    RefreshExpiry, SCOPES, SecretStore, pkce,
};
use sp_core::AuthState;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const T0: u64 = 1_800_000_000_000;
const DAY_MS: u64 = 86_400_000;

// ---------------------------------------------------------------- helpers

type Responder = dyn Fn(usize, &str) -> (u16, String) + Send + Sync;

/// Tiny HTTP responder standing in for `accounts.spotify.com/api/token`.
struct MockTokenServer {
    url: String,
    /// Raw request heads + bodies, in arrival order.
    requests: Arc<Mutex<Vec<(String, String)>>>,
}

impl MockTokenServer {
    async fn start(
        delay: Duration,
        responder: impl Fn(usize, &str) -> (u16, String) + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let url = format!("http://{}/api/token", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let responder: Arc<Responder> = Arc::new(responder);
        let recorded = Arc::clone(&requests);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let recorded = Arc::clone(&recorded);
                let responder = Arc::clone(&responder);
                tokio::spawn(serve(stream, recorded, responder, delay));
            }
        });
        Self { url, requests }
    }

    fn hits(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn body(&self, index: usize) -> String {
        self.requests.lock().unwrap()[index].1.clone()
    }

    fn head(&self, index: usize) -> String {
        self.requests.lock().unwrap()[index].0.clone()
    }

    /// Decoded form fields of request `index`.
    fn form(&self, index: usize) -> Vec<(String, String)> {
        url::form_urlencoded::parse(self.body(index).as_bytes())
            .into_owned()
            .collect()
    }
}

async fn serve(
    mut stream: TcpStream,
    recorded: Arc<Mutex<Vec<(String, String)>>>,
    responder: Arc<Responder>,
    delay: Duration,
) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        let n = stream.read(&mut chunk).await.unwrap();
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_ascii_lowercase();
    let content_length: usize = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .map(|v| v.trim().parse().unwrap())
        .unwrap_or(0);
    while buf.len() < head_end + content_length {
        let n = stream.read(&mut chunk).await.unwrap();
        assert_ne!(n, 0, "client closed mid-body");
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8(buf[head_end..].to_vec()).unwrap();
    let index = {
        let mut recorded = recorded.lock().unwrap();
        recorded.push((head, body.clone()));
        recorded.len() - 1
    };
    tokio::time::sleep(delay).await;
    let (status, response_body) = responder(index, &body);
    let response = format!(
        "HTTP/1.1 {status} Mock\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{response_body}",
        response_body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

fn token_json(access: &str, refresh: Option<&str>) -> String {
    let mut value = serde_json::json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": 3600,
        "scope": "user-read-private user-library-read",
    });
    if let Some(refresh) = refresh {
        value["refresh_token"] = refresh.into();
    }
    value.to_string()
}

/// Unique scratch directory per test under cargo's test tmpdir.
fn scratch_dir() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "sp-auth-flow-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

struct Harness {
    manager: AuthManager,
    store: Arc<MemoryStore>,
    now: Arc<AtomicU64>,
    meta_path: PathBuf,
}

impl Harness {
    fn new(token_url: &str) -> Self {
        Self::with_config(token_url, |_| {})
    }

    fn with_config(token_url: &str, tweak: impl FnOnce(&mut AuthConfig)) -> Self {
        let meta_path = scratch_dir().join("auth_meta.json");
        let mut config = AuthConfig::new("test-client-id", 0, &meta_path).unwrap();
        config.token_url = token_url.to_string();
        config.callback_timeout = Duration::from_secs(10);
        config.http_timeout = Duration::from_secs(10);
        tweak(&mut config);
        let store = Arc::new(MemoryStore::new());
        let now = Arc::new(AtomicU64::new(T0));
        let clock_now = Arc::clone(&now);
        let clock: Clock = Arc::new(move || clock_now.load(Ordering::SeqCst));
        let manager = AuthManager::with_store_and_clock(config, store.clone(), clock);
        Self {
            manager,
            store,
            now,
            meta_path,
        }
    }

    /// Simulates an existing session authorized at `authorized_at_ms`.
    fn seed_session(&self, refresh_token: &str, authorized_at_ms: u64) {
        self.store.set(REFRESH_TOKEN_KEY, refresh_token).unwrap();
        std::fs::create_dir_all(self.meta_path.parent().unwrap()).unwrap();
        let meta = AuthMeta {
            authorized_at_ms,
            scopes: vec!["user-read-private".into()],
        };
        std::fs::write(&self.meta_path, serde_json::to_vec(&meta).unwrap()).unwrap();
    }

    fn stored_refresh_token(&self) -> Option<String> {
        self.store.get(REFRESH_TOKEN_KEY).unwrap()
    }

    fn advance(&self, ms: u64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
    }
}

fn query(url: &str) -> Vec<(String, String)> {
    url::Url::parse(url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}

fn param<'a>(pairs: &'a [(String, String)], key: &str) -> &'a str {
    let mut matches = pairs.iter().filter(|(k, _)| k == key);
    let value = matches.next().unwrap_or_else(|| panic!("missing {key}"));
    assert!(matches.next().is_none(), "duplicate {key}");
    &value.1
}

/// Plays the browser: sends `GET <target>` to the callback listener.
async fn browser_get(redirect_uri: &str, target: &str) -> String {
    let url = url::Url::parse(redirect_uri).unwrap();
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    let port = url.port().unwrap();
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    stream
        .write_all(format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

// ------------------------------------------------------------------ login

#[tokio::test]
async fn authorize_url_contents() {
    let h = Harness::new("http://127.0.0.1:9/api/token");
    let pending = h.manager.begin_login().await.unwrap();
    let url = url::Url::parse(&pending.authorize_url).unwrap();
    assert_eq!(url.scheme(), "https");
    assert_eq!(url.host_str(), Some("accounts.spotify.com"));
    assert_eq!(url.path(), "/authorize");

    let q = query(&pending.authorize_url);
    assert_eq!(param(&q, "response_type"), "code");
    assert_eq!(param(&q, "client_id"), "test-client-id");
    assert_eq!(param(&q, "code_challenge_method"), "S256");
    assert_eq!(param(&q, "code_challenge").len(), 43);
    assert!(param(&q, "state").len() >= 16);
    let redirect = param(&q, "redirect_uri");
    assert_eq!(redirect, pending.redirect_uri());
    assert!(redirect.starts_with("http://127.0.0.1:") && redirect.ends_with("/callback"));
    assert!(!pending.authorize_url.contains("localhost"));
    let scopes: Vec<&str> = param(&q, "scope").split(' ').collect();
    assert_eq!(scopes, SCOPES);
    assert!(q.iter().all(|(k, _)| k != "client_secret"));
    assert!(!pending.authorize_url.contains("client_secret"));

    // Debug output must not leak the state / challenge.
    let debug = format!("{pending:?} {:?}", h.manager);
    assert!(!debug.contains(param(&q, "state")));
    assert!(!debug.contains(param(&q, "code_challenge")));

    // Each login gets fresh randomness.
    drop(pending);
    let again = h.manager.begin_login().await.unwrap();
    let q2 = query(&again.authorize_url);
    assert_ne!(param(&q, "state"), param(&q2, "state"));
    assert_ne!(param(&q, "code_challenge"), param(&q2, "code_challenge"));
}

#[tokio::test]
async fn login_end_to_end() {
    let server = MockTokenServer::start(Duration::ZERO, |_, _| {
        (200, token_json("ACCESS-ONE", Some("REFRESH-ONE")))
    })
    .await;
    let h = Harness::new(&server.url);
    assert_eq!(h.manager.state().await, AuthState::LoggedOut);
    assert!(matches!(
        h.manager.access_token().await,
        Err(AuthError::NotLoggedIn)
    ));
    assert_eq!(server.hits(), 0);

    let pending = h.manager.begin_login().await.unwrap();
    let q = query(&pending.authorize_url);
    let (state, challenge) = (
        param(&q, "state").to_string(),
        param(&q, "code_challenge").to_string(),
    );
    let redirect_uri = pending.redirect_uri().to_string();
    let login = tokio::spawn(pending.complete());

    // Noise first, then the real redirect.
    let response = browser_get(&redirect_uri, "/favicon.ico").await;
    assert!(response.starts_with("HTTP/1.1 404"), "{response}");
    let response = browser_get(
        &redirect_uri,
        &format!("/callback?code=AUTH-CODE-1&state={state}"),
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    login.await.unwrap().unwrap();

    // Exactly one form-encoded exchange, PKCE verifier included, no secret.
    assert_eq!(server.hits(), 1);
    assert!(server.head(0).starts_with("post /api/token "));
    assert!(
        server
            .head(0)
            .contains("content-type: application/x-www-form-urlencoded")
    );
    let form = server.form(0);
    assert_eq!(param(&form, "grant_type"), "authorization_code");
    assert_eq!(param(&form, "code"), "AUTH-CODE-1");
    assert_eq!(param(&form, "redirect_uri"), redirect_uri);
    assert_eq!(param(&form, "client_id"), "test-client-id");
    let verifier = param(&form, "code_verifier");
    assert!((43..=128).contains(&verifier.len()));
    assert_eq!(pkce::challenge_s256(verifier), challenge);
    assert_eq!(form.len(), 5);
    assert!(!server.body(0).contains("client_secret"));
    assert!(!server.head(0).contains("authorization:"));

    // Session persisted: secret in the store, non-secret metadata on disk.
    assert_eq!(h.stored_refresh_token().as_deref(), Some("REFRESH-ONE"));
    let meta_text = std::fs::read_to_string(&h.meta_path).unwrap();
    for secret in [
        "ACCESS-ONE",
        "REFRESH-ONE",
        "AUTH-CODE-1",
        verifier,
        state.as_str(),
    ] {
        assert!(
            !meta_text.contains(secret),
            "auth_meta.json leaked a secret"
        );
    }
    let meta = h.manager.meta().await.unwrap().unwrap();
    assert_eq!(meta.authorized_at_ms, T0);
    assert_eq!(meta.scopes, vec!["user-read-private", "user-library-read"]);
    assert_eq!(
        h.manager.state().await,
        AuthState::LoggedIn {
            refresh_expires_in_days: None
        }
    );
    assert_eq!(
        h.manager.refresh_expiry().await.unwrap(),
        Some(RefreshExpiry::Valid {
            days_remaining: 180
        })
    );

    // The access token from the exchange is cached: no further requests.
    assert_eq!(h.manager.access_token().await.unwrap(), "ACCESS-ONE");
    assert_eq!(server.hits(), 1);
}

#[tokio::test]
async fn login_with_wrong_state_fails_without_token_request() {
    let server =
        MockTokenServer::start(Duration::ZERO, |_, _| (200, token_json("A", Some("R")))).await;
    let h = Harness::new(&server.url);
    let pending = h.manager.begin_login().await.unwrap();
    let redirect_uri = pending.redirect_uri().to_string();
    let login = tokio::spawn(pending.complete());
    let response = browser_get(&redirect_uri, "/callback?code=AUTH-CODE&state=forged").await;
    assert!(response.starts_with("HTTP/1.1 400"), "{response}");
    assert!(matches!(
        login.await.unwrap(),
        Err(AuthError::StateMismatch)
    ));
    assert_eq!(server.hits(), 0);
    assert_eq!(h.stored_refresh_token(), None);
    assert!(!h.meta_path.exists());
    assert_eq!(h.manager.state().await, AuthState::LoggedOut);
}

#[tokio::test]
async fn login_access_denied() {
    let server =
        MockTokenServer::start(Duration::ZERO, |_, _| (200, token_json("A", Some("R")))).await;
    let h = Harness::new(&server.url);
    let pending = h.manager.begin_login().await.unwrap();
    let state = param(&query(&pending.authorize_url), "state").to_string();
    let redirect_uri = pending.redirect_uri().to_string();
    let login = tokio::spawn(pending.complete());
    browser_get(
        &redirect_uri,
        &format!("/callback?error=access_denied&state={state}"),
    )
    .await;
    assert!(matches!(login.await.unwrap(), Err(AuthError::AccessDenied)));
    assert_eq!(server.hits(), 0);
    assert_eq!(h.manager.state().await, AuthState::LoggedOut);
}

#[tokio::test]
async fn login_times_out() {
    let h = Harness::with_config("http://127.0.0.1:9/api/token", |c| {
        c.callback_timeout = Duration::from_millis(150);
    });
    let pending = h.manager.begin_login().await.unwrap();
    assert_eq!(pending.timeout(), Duration::from_millis(150));
    assert!(matches!(
        pending.complete().await,
        Err(AuthError::CallbackTimeout)
    ));
}

#[tokio::test]
async fn login_port_in_use() {
    let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = occupied.local_addr().unwrap().port();
    let h = Harness::with_config("http://127.0.0.1:9/api/token", |c| c.redirect_port = port);
    match h.manager.begin_login().await {
        Err(AuthError::PortInUse(p)) => assert_eq!(p, port),
        other => panic!("expected PortInUse, got {other:?}"),
    }
}

#[tokio::test]
async fn failed_code_exchange_keeps_previous_session() {
    let server = MockTokenServer::start(Duration::ZERO, |_, _| {
        (
            400,
            r#"{"error":"invalid_grant","error_description":"Invalid authorization code"}"#.into(),
        )
    })
    .await;
    let h = Harness::new(&server.url);
    h.seed_session("OLD-REFRESH", T0 - DAY_MS);
    let pending = h.manager.begin_login().await.unwrap();
    let state = param(&query(&pending.authorize_url), "state").to_string();
    let redirect_uri = pending.redirect_uri().to_string();
    let login = tokio::spawn(pending.complete());
    browser_get(&redirect_uri, &format!("/callback?code=BAD&state={state}")).await;
    match login.await.unwrap() {
        Err(AuthError::TokenEndpoint {
            status: 400,
            error,
            description,
        }) => {
            assert_eq!(error, "invalid_grant");
            assert_eq!(description.as_deref(), Some("Invalid authorization code"));
        }
        other => panic!("unexpected: {other:?}"),
    }
    // A bad *code* is not a dead refresh token: nothing is cleared.
    assert_eq!(h.stored_refresh_token().as_deref(), Some("OLD-REFRESH"));
    assert!(h.meta_path.exists());
    assert_eq!(
        h.manager.state().await,
        AuthState::LoggedIn {
            refresh_expires_in_days: None
        }
    );
}

// ---------------------------------------------------------------- refresh

#[tokio::test]
async fn refresh_request_shape_and_caching() {
    let server = MockTokenServer::start(Duration::ZERO, |i, _| {
        (200, token_json(&format!("ACCESS-{i}"), None))
    })
    .await;
    let h = Harness::new(&server.url);
    h.seed_session("REFRESH-ONE", T0);

    assert_eq!(h.manager.access_token().await.unwrap(), "ACCESS-0");
    assert_eq!(server.hits(), 1);
    let form = server.form(0);
    assert_eq!(param(&form, "grant_type"), "refresh_token");
    assert_eq!(param(&form, "refresh_token"), "REFRESH-ONE");
    assert_eq!(param(&form, "client_id"), "test-client-id");
    assert_eq!(form.len(), 3);
    assert!(!server.body(0).contains("client_secret"));
    assert!(!server.head(0).contains("authorization:"));

    // Cached while more than ~60 s remain (token lives 3600 s).
    h.advance(3_600_000 - 61_000);
    assert_eq!(h.manager.access_token().await.unwrap(), "ACCESS-0");
    assert_eq!(server.hits(), 1);

    // Inside the 60 s margin: refreshed.
    h.advance(2_000);
    assert_eq!(h.manager.access_token().await.unwrap(), "ACCESS-1");
    assert_eq!(server.hits(), 2);

    // No rotation happened: same refresh token, same authorization time.
    assert_eq!(h.stored_refresh_token().as_deref(), Some("REFRESH-ONE"));
    assert_eq!(
        h.manager.meta().await.unwrap().unwrap().authorized_at_ms,
        T0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_callers_trigger_exactly_one_refresh() {
    let server = MockTokenServer::start(Duration::from_millis(150), |i, _| {
        (200, token_json(&format!("ACCESS-{i}"), None))
    })
    .await;
    let h = Harness::new(&server.url);
    h.seed_session("REFRESH-ONE", T0);

    let tasks: Vec<_> = (0..24)
        .map(|_| {
            let manager = h.manager.clone();
            tokio::spawn(async move { manager.access_token().await })
        })
        .collect();
    for task in tasks {
        assert_eq!(task.await.unwrap().unwrap(), "ACCESS-0");
    }
    assert_eq!(server.hits(), 1);
}

// Current-thread runtime on purpose: every caller below is polled (and so
// observes the token generation) before any network I/O can complete, which
// makes the "exactly one more hit" assertion independent of machine load.
#[tokio::test]
async fn force_refresh_bypasses_cache_but_stays_single_flight() {
    let server = MockTokenServer::start(Duration::from_millis(150), |i, _| {
        (200, token_json(&format!("ACCESS-{i}"), None))
    })
    .await;
    let h = Harness::new(&server.url);
    h.seed_session("REFRESH-ONE", T0);
    assert_eq!(h.manager.access_token().await.unwrap(), "ACCESS-0");

    // Cached token is still fresh, yet a forced refresh hits the server.
    assert_eq!(h.manager.force_refresh().await.unwrap(), "ACCESS-1");
    assert_eq!(server.hits(), 2);
    assert_eq!(h.manager.access_token().await.unwrap(), "ACCESS-1");
    assert_eq!(server.hits(), 2);

    // Many callers reacting to the same 401 share one refresh.
    let tasks: Vec<_> = (0..12)
        .map(|_| {
            let manager = h.manager.clone();
            tokio::spawn(async move { manager.force_refresh().await })
        })
        .collect();
    for task in tasks {
        assert_eq!(task.await.unwrap().unwrap(), "ACCESS-2");
    }
    assert_eq!(server.hits(), 3);
}

#[tokio::test]
async fn rotated_refresh_token_is_stored() {
    let server = MockTokenServer::start(Duration::ZERO, |i, _| {
        (200, token_json(&format!("ACCESS-{i}"), Some("REFRESH-TWO")))
    })
    .await;
    let h = Harness::new(&server.url);
    h.seed_session("REFRESH-ONE", T0 - 30 * DAY_MS);

    assert_eq!(h.manager.access_token().await.unwrap(), "ACCESS-0");
    assert_eq!(h.stored_refresh_token().as_deref(), Some("REFRESH-TWO"));
    // Rotation does not restart the 180-day clock.
    assert_eq!(
        h.manager.meta().await.unwrap().unwrap().authorized_at_ms,
        T0 - 30 * DAY_MS
    );
    let meta_text = std::fs::read_to_string(&h.meta_path).unwrap();
    assert!(!meta_text.contains("REFRESH") && !meta_text.contains("ACCESS"));

    // The next refresh uses the rotated token.
    assert_eq!(h.manager.force_refresh().await.unwrap(), "ACCESS-1");
    assert_eq!(param(&server.form(0), "refresh_token"), "REFRESH-ONE");
    assert_eq!(param(&server.form(1), "refresh_token"), "REFRESH-TWO");
}

#[tokio::test]
async fn invalid_grant_clears_credentials_and_never_retries() {
    let server = MockTokenServer::start(Duration::ZERO, |_, _| {
        (
            400,
            r#"{"error":"invalid_grant","error_description":"Refresh token revoked"}"#.into(),
        )
    })
    .await;
    let h = Harness::new(&server.url);
    h.seed_session("REFRESH-ONE", T0);

    assert!(matches!(
        h.manager.access_token().await,
        Err(AuthError::NeedsReauth)
    ));
    assert_eq!(server.hits(), 1);
    assert_eq!(h.stored_refresh_token(), None);
    assert!(!h.meta_path.exists());
    assert_eq!(h.manager.state().await, AuthState::NeedsReauth);

    // Further calls fail fast without touching the network.
    assert!(matches!(
        h.manager.access_token().await,
        Err(AuthError::NeedsReauth)
    ));
    assert!(matches!(
        h.manager.force_refresh().await,
        Err(AuthError::NeedsReauth)
    ));
    assert_eq!(server.hits(), 1);

    // An explicit logout acknowledges it.
    h.manager.logout().await.unwrap();
    assert_eq!(h.manager.state().await, AuthState::LoggedOut);
    assert!(matches!(
        h.manager.access_token().await,
        Err(AuthError::NotLoggedIn)
    ));
    assert_eq!(server.hits(), 1);
}

#[tokio::test]
async fn server_errors_do_not_clear_credentials() {
    let server = MockTokenServer::start(Duration::ZERO, |i, _| match i {
        0 => (500, "upstream exploded".to_string()),
        1 => (503, r#"{"error":"server_error"}"#.to_string()),
        // A 400 that is NOT invalid_grant must not clear anything either.
        2 => (400, r#"{"error":"invalid_request"}"#.to_string()),
        // invalid_grant on a non-400 status is not the documented signal.
        3 => (401, r#"{"error":"invalid_grant"}"#.to_string()),
        4 => (200, "this is not json".to_string()),
        _ => (200, token_json("ACCESS-OK", None)),
    })
    .await;
    let h = Harness::new(&server.url);
    h.seed_session("REFRESH-ONE", T0);

    let expected = [
        (500, "unknown_error"),
        (503, "server_error"),
        (400, "invalid_request"),
        (401, "invalid_grant"),
    ];
    for (status, code) in expected {
        match h.manager.access_token().await {
            Err(AuthError::TokenEndpoint {
                status: s, error, ..
            }) => {
                assert_eq!((s, error.as_str()), (status, code));
            }
            other => panic!("unexpected: {other:?}"),
        }
        assert_eq!(h.stored_refresh_token().as_deref(), Some("REFRESH-ONE"));
        assert!(h.meta_path.exists());
        assert_eq!(
            h.manager.state().await,
            AuthState::LoggedIn {
                refresh_expires_in_days: None
            }
        );
    }
    assert!(matches!(
        h.manager.access_token().await,
        Err(AuthError::InvalidTokenResponse(_))
    ));
    assert_eq!(h.stored_refresh_token().as_deref(), Some("REFRESH-ONE"));

    // Once the server recovers, the same credentials work.
    assert_eq!(h.manager.access_token().await.unwrap(), "ACCESS-OK");
    assert_eq!(server.hits(), 6);
}

#[tokio::test]
async fn network_failure_does_not_clear_credentials() {
    // Grab a port and close it again so the connection is refused.
    let port = {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        listener.local_addr().unwrap().port()
    };
    let h = Harness::new(&format!("http://127.0.0.1:{port}/api/token"));
    h.seed_session("REFRESH-ONE", T0);
    let err = h.manager.access_token().await.unwrap_err();
    assert!(matches!(err, AuthError::Http(_)), "{err:?}");
    assert!(!format!("{err} {err:?}").contains("REFRESH-ONE"));
    assert_eq!(h.stored_refresh_token().as_deref(), Some("REFRESH-ONE"));
    assert!(h.meta_path.exists());
    assert_eq!(
        h.manager.state().await,
        AuthState::LoggedIn {
            refresh_expires_in_days: None
        }
    );
}

// ------------------------------------------------------- lifetime / state

#[tokio::test]
async fn refresh_token_lifetime_maps_to_auth_state() {
    let h = Harness::new("http://127.0.0.1:9/api/token");
    assert_eq!(h.manager.state().await, AuthState::LoggedOut);
    assert_eq!(h.manager.refresh_expiry().await.unwrap(), None);

    h.seed_session("REFRESH-ONE", T0);
    assert_eq!(
        h.manager.state().await,
        AuthState::LoggedIn {
            refresh_expires_in_days: None
        }
    );

    // Day 165: 15 days left, still outside the warning window.
    h.advance(165 * DAY_MS);
    assert_eq!(
        h.manager.state().await,
        AuthState::LoggedIn {
            refresh_expires_in_days: None
        }
    );
    assert_eq!(
        h.manager.refresh_expiry().await.unwrap(),
        Some(RefreshExpiry::Valid { days_remaining: 15 })
    );

    // Day 166: 14 days left, warning starts.
    h.advance(DAY_MS);
    assert_eq!(
        h.manager.state().await,
        AuthState::LoggedIn {
            refresh_expires_in_days: Some(14)
        }
    );
    let expiry = h.manager.refresh_expiry().await.unwrap().unwrap();
    assert_eq!(expiry, RefreshExpiry::ExpiringSoon { days_remaining: 14 });
    assert!(expiry.warning().unwrap().contains("14 days"));

    // Day 179.5: last day.
    h.advance(13 * DAY_MS + DAY_MS / 2);
    assert_eq!(
        h.manager.state().await,
        AuthState::LoggedIn {
            refresh_expires_in_days: Some(1)
        }
    );

    // Day 180: expired.
    h.advance(DAY_MS / 2);
    assert_eq!(h.manager.state().await, AuthState::NeedsReauth);
    assert_eq!(
        h.manager.refresh_expiry().await.unwrap(),
        Some(RefreshExpiry::Expired)
    );
}

#[tokio::test]
async fn missing_or_corrupt_metadata_still_counts_as_logged_in() {
    let h = Harness::new("http://127.0.0.1:9/api/token");
    h.store.set(REFRESH_TOKEN_KEY, "REFRESH-ONE").unwrap();
    assert_eq!(
        h.manager.state().await,
        AuthState::LoggedIn {
            refresh_expires_in_days: None
        }
    );
    std::fs::create_dir_all(h.meta_path.parent().unwrap()).unwrap();
    std::fs::write(&h.meta_path, b"{ nope").unwrap();
    assert_eq!(
        h.manager.state().await,
        AuthState::LoggedIn {
            refresh_expires_in_days: None
        }
    );
    assert!(matches!(h.manager.meta().await, Err(AuthError::Meta(_))));
}

#[tokio::test]
async fn logout_clears_store_meta_and_cache() {
    let server =
        MockTokenServer::start(Duration::ZERO, |_, _| (200, token_json("ACCESS-ONE", None))).await;
    let h = Harness::new(&server.url);
    h.seed_session("REFRESH-ONE", T0);
    assert_eq!(h.manager.access_token().await.unwrap(), "ACCESS-ONE");

    h.manager.logout().await.unwrap();
    assert_eq!(h.stored_refresh_token(), None);
    assert!(!h.meta_path.exists());
    assert_eq!(h.manager.state().await, AuthState::LoggedOut);
    // The cached access token is gone too.
    assert!(matches!(
        h.manager.access_token().await,
        Err(AuthError::NotLoggedIn)
    ));
    assert_eq!(server.hits(), 1);
    // Logging out twice is fine.
    h.manager.logout().await.unwrap();
}

#[tokio::test]
async fn relogin_after_invalid_grant_restores_the_session() {
    let server = MockTokenServer::start(Duration::ZERO, |i, _| match i {
        0 => (400, r#"{"error":"invalid_grant"}"#.to_string()),
        _ => (200, token_json("ACCESS-NEW", Some("REFRESH-NEW"))),
    })
    .await;
    let h = Harness::new(&server.url);
    h.seed_session("REFRESH-OLD", T0 - 100 * DAY_MS);
    assert!(matches!(
        h.manager.access_token().await,
        Err(AuthError::NeedsReauth)
    ));
    assert_eq!(h.manager.state().await, AuthState::NeedsReauth);

    let pending = h.manager.begin_login().await.unwrap();
    let state = param(&query(&pending.authorize_url), "state").to_string();
    let redirect_uri = pending.redirect_uri().to_string();
    let login = tokio::spawn(pending.complete());
    browser_get(&redirect_uri, &format!("/callback?code=CODE&state={state}")).await;
    login.await.unwrap().unwrap();

    assert_eq!(
        h.manager.state().await,
        AuthState::LoggedIn {
            refresh_expires_in_days: None
        }
    );
    assert_eq!(h.manager.access_token().await.unwrap(), "ACCESS-NEW");
    assert_eq!(h.stored_refresh_token().as_deref(), Some("REFRESH-NEW"));
    assert_eq!(
        h.manager.meta().await.unwrap().unwrap().authorized_at_ms,
        T0
    );
    assert_eq!(server.hits(), 2);
}

#[test]
fn errors_and_config_are_send_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<AuthManager>();
    assert_send_sync::<AuthError>();
    assert_send_sync::<sp_auth::PendingLogin>();
}

// ------------------------------------------------ several processes, one session

/// Another process rotated the refresh token while our request was in flight:
/// Spotify rejects the token we sent, but the store already holds its
/// successor. The session must survive.
#[tokio::test]
async fn invalid_grant_with_a_newer_stored_token_retries_instead_of_wiping() {
    let shared: Arc<Mutex<Option<Arc<MemoryStore>>>> = Arc::new(Mutex::new(None));
    let peer = Arc::clone(&shared);
    let server = MockTokenServer::start(Duration::ZERO, move |_, body| {
        if body.contains("REFRESH-OLD") {
            // The "other process" finishes its rotation before we hear back.
            if let Some(store) = peer.lock().unwrap().as_ref() {
                store.set(REFRESH_TOKEN_KEY, "REFRESH-NEW").unwrap();
            }
            (400, r#"{"error":"invalid_grant"}"#.into())
        } else {
            (200, token_json("ACCESS-FROM-NEW", None))
        }
    })
    .await;
    let h = Harness::new(&server.url);
    h.seed_session("REFRESH-OLD", T0);
    *shared.lock().unwrap() = Some(Arc::clone(&h.store));

    assert_eq!(h.manager.access_token().await.unwrap(), "ACCESS-FROM-NEW");
    assert_eq!(server.hits(), 2);
    assert!(server.body(1).contains("REFRESH-NEW"));
    assert_eq!(h.stored_refresh_token().as_deref(), Some("REFRESH-NEW"));
    assert!(h.meta_path.exists());
    assert!(matches!(
        h.manager.state().await,
        AuthState::LoggedIn { .. }
    ));
}

/// Two managers standing in for two frontends: same store, same lock file,
/// and a server that rotates the refresh token on every use and rejects a
/// spent one. The lock must make them take turns, so no spent token is ever
/// sent.
#[tokio::test]
async fn concurrent_refreshes_from_two_managers_take_turns() {
    let current = Arc::new(Mutex::new(0u32));
    let spent_token_seen = Arc::new(AtomicUsize::new(0));
    let (cur, spent) = (Arc::clone(&current), Arc::clone(&spent_token_seen));
    let server = MockTokenServer::start(Duration::from_millis(80), move |_, body| {
        let mut n = cur.lock().unwrap();
        if body.contains(&format!("ROT-{}", *n)) {
            *n += 1;
            (
                200,
                token_json(&format!("ACCESS-{}", *n), Some(&format!("ROT-{}", *n))),
            )
        } else {
            spent.fetch_add(1, Ordering::SeqCst);
            (400, r#"{"error":"invalid_grant"}"#.into())
        }
    })
    .await;

    let meta_path = scratch_dir().join("auth_meta.json");
    let store = Arc::new(MemoryStore::new());
    store.set(REFRESH_TOKEN_KEY, "ROT-0").unwrap();
    let make = || {
        let mut config = AuthConfig::new("test-client-id", 0, &meta_path).unwrap();
        config.token_url = server.url.clone();
        config.http_timeout = Duration::from_secs(10);
        AuthManager::with_store(config, store.clone())
    };
    let (a, b) = (make(), make());

    let (ra, rb) = tokio::join!(a.access_token(), b.access_token());
    let mut tokens = [ra.unwrap(), rb.unwrap()];
    tokens.sort();
    assert_eq!(tokens, ["ACCESS-1", "ACCESS-2"]);
    assert_eq!(server.hits(), 2);
    assert_eq!(spent_token_seen.load(Ordering::SeqCst), 0);
    assert_eq!(
        store.get(REFRESH_TOKEN_KEY).unwrap().as_deref(),
        Some("ROT-2")
    );
}
