//! Ephemeral loopback HTTP listener for the OAuth redirect.
//!
//! Hand-rolled on purpose: it only ever needs to understand the request line
//! of `GET /callback?code=..&state=..`.

use std::net::Ipv4Addr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

use crate::error::AuthError;
use crate::pkce::constant_time_eq;

/// Path of the registered redirect URI.
pub(crate) const CALLBACK_PATH: &str = "/callback";

const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_CONNECTIONS: usize = 32;
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_ERROR_LEN: usize = 120;

const SUCCESS_PAGE: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>spotify-rust</title></head>\
<body><h1>Login complete</h1><p>You can close this tab and return to spotify-rust.</p></body></html>";
const FAILURE_PAGE: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>spotify-rust</title></head>\
<body><h1>Login failed</h1><p>Return to spotify-rust for details and try again.</p></body></html>";
const NOT_FOUND_PAGE: &str = "<!doctype html><html><body><h1>Not found</h1></body></html>";

/// Binds the callback listener on `127.0.0.1` only.
pub(crate) async fn bind(port: u16) -> Result<TcpListener, AuthError> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AddrInUse {
                AuthError::PortInUse(port)
            } else {
                AuthError::Io(e)
            }
        })
}

/// Accepts connections until a request for `/callback` arrives and returns
/// its authorization code (or the error it carried). Other requests are
/// answered and ignored. The caller applies the overall timeout.
pub(crate) async fn wait_for_code(
    listener: TcpListener,
    expected_state: &str,
) -> Result<String, AuthError> {
    // Connections are served concurrently so an idle browser preconnect
    // cannot stall the real redirect.
    let mut connections: JoinSet<Option<Result<String, AuthError>>> = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, peer)) => {
                    if !peer.ip().is_loopback() || connections.len() >= MAX_CONNECTIONS {
                        continue;
                    }
                    let state = expected_state.to_owned();
                    connections.spawn(async move { handle_connection(stream, &state).await });
                }
                Err(e) => {
                    tracing::debug!(error = %e, "callback listener accept failed");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            },
            Some(joined) = connections.join_next() => {
                if let Ok(Some(outcome)) = joined {
                    return outcome;
                }
            }
        }
    }
}

/// Serves one connection. `None` means "not the callback, keep waiting".
async fn handle_connection(
    mut stream: TcpStream,
    expected_state: &str,
) -> Option<Result<String, AuthError>> {
    let head = match tokio::time::timeout(READ_TIMEOUT, read_head(&mut stream)).await {
        Ok(Ok(head)) if !head.is_empty() => head,
        _ => return None,
    };
    let Some((method, target)) = parse_request_line(&head) else {
        respond(&mut stream, "400 Bad Request", FAILURE_PAGE).await;
        return None;
    };
    if method != "GET" {
        respond(&mut stream, "405 Method Not Allowed", NOT_FOUND_PAGE).await;
        return None;
    }
    match classify(target, expected_state) {
        None => {
            tracing::debug!("ignoring non-callback request on the OAuth listener");
            respond(&mut stream, "404 Not Found", NOT_FOUND_PAGE).await;
            None
        }
        Some(Ok(code)) => {
            respond(&mut stream, "200 OK", SUCCESS_PAGE).await;
            Some(Ok(code))
        }
        Some(Err(error)) => {
            tracing::warn!(%error, "OAuth callback reported a failure");
            respond(&mut stream, "400 Bad Request", FAILURE_PAGE).await;
            Some(Err(error))
        }
    }
}

/// Reads up to the end of the request headers (or EOF / the size cap).
async fn read_head(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < MAX_HEAD_BYTES {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// `"GET /path?query HTTP/1.1"` => `("GET", "/path?query")`.
fn parse_request_line(head: &str) -> Option<(&str, &str)> {
    let mut parts = head.lines().next()?.split_ascii_whitespace();
    let method = parts.next()?;
    let target = parts.next()?;
    let version = parts.next()?;
    (version.starts_with("HTTP/") && target.starts_with('/')).then_some((method, target))
}

/// Interprets a request target. `None` => not the callback path.
/// The `state` is verified before anything else in the query is trusted.
fn classify(target: &str, expected_state: &str) -> Option<Result<String, AuthError>> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != CALLBACK_PATH {
        return None;
    }
    let (mut code, mut state, mut error) = (None, None, None);
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "code" => code = Some(value.into_owned()),
            "state" => state = Some(value.into_owned()),
            "error" => error = Some(value.into_owned()),
            _ => {}
        }
    }
    if !state
        .as_deref()
        .is_some_and(|s| constant_time_eq(s, expected_state))
    {
        return Some(Err(AuthError::StateMismatch));
    }
    if let Some(error) = error {
        return Some(Err(if error == "access_denied" {
            AuthError::AccessDenied
        } else {
            AuthError::Authorization(sanitize(&error))
        }));
    }
    Some(match code {
        Some(code) if !code.is_empty() => Ok(code),
        _ => Err(AuthError::InvalidCallback("missing `code` parameter")),
    })
}

/// Keeps a server-provided error code short and printable.
fn sanitize(error: &str) -> String {
    error
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ' '))
        .take(MAX_ERROR_LEN)
        .collect()
}

/// Writes a complete response and closes the connection. The pages are
/// static: nothing from the request is ever reflected.
async fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    if let Err(e) = stream.write_all(response.as_bytes()).await {
        tracing::debug!(error = %e, "failed to write OAuth callback response");
        return;
    }
    let _ = stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn request(port: u16, target: &str) -> String {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        let req = format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    async fn start(
        state: &'static str,
    ) -> (u16, tokio::task::JoinHandle<Result<String, AuthError>>) {
        let listener = bind(0).await.unwrap();
        let addr = listener.local_addr().unwrap();
        assert!(addr.ip().is_loopback());
        let handle = tokio::spawn(async move {
            tokio::time::timeout(Duration::from_secs(10), wait_for_code(listener, state))
                .await
                .expect("listener test timed out")
        });
        (addr.port(), handle)
    }

    #[tokio::test]
    async fn happy_path() {
        let (port, handle) = start("st4te").await;
        let response = request(port, "/callback?code=the-code&state=st4te").await;
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.contains("Login complete"));
        assert!(!response.contains("the-code"));
        assert_eq!(handle.await.unwrap().unwrap(), "the-code");
    }

    #[tokio::test]
    async fn percent_encoded_code_is_decoded() {
        let (port, handle) = start("st4te").await;
        request(port, "/callback?state=st4te&code=a%2Fb%3Dc").await;
        assert_eq!(handle.await.unwrap().unwrap(), "a/b=c");
    }

    #[tokio::test]
    async fn wrong_state_is_rejected() {
        let (port, handle) = start("st4te").await;
        let response = request(port, "/callback?code=the-code&state=evil").await;
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");
        assert!(matches!(
            handle.await.unwrap(),
            Err(AuthError::StateMismatch)
        ));
    }

    #[tokio::test]
    async fn missing_state_is_rejected() {
        let (port, handle) = start("st4te").await;
        request(port, "/callback?code=the-code").await;
        assert!(matches!(
            handle.await.unwrap(),
            Err(AuthError::StateMismatch)
        ));
    }

    #[tokio::test]
    async fn access_denied() {
        let (port, handle) = start("st4te").await;
        let response = request(port, "/callback?error=access_denied&state=st4te").await;
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");
        assert!(response.contains("Login failed"));
        assert!(matches!(
            handle.await.unwrap(),
            Err(AuthError::AccessDenied)
        ));
    }

    #[tokio::test]
    async fn other_authorization_error_is_sanitized() {
        let (port, handle) = start("st4te").await;
        request(port, "/callback?error=server_error%3Cscript%3E&state=st4te").await;
        match handle.await.unwrap() {
            Err(AuthError::Authorization(e)) => assert_eq!(e, "server_errorscript"),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[tokio::test]
    async fn favicon_is_ignored_then_real_callback_wins() {
        let (port, handle) = start("st4te").await;
        let response = request(port, "/favicon.ico").await;
        assert!(response.starts_with("HTTP/1.1 404"), "{response}");
        let response = request(port, "/").await;
        assert!(response.starts_with("HTTP/1.1 404"), "{response}");
        assert!(!handle.is_finished());
        let response = request(port, "/callback?code=c0de&state=st4te").await;
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert_eq!(handle.await.unwrap().unwrap(), "c0de");
    }

    #[tokio::test]
    async fn idle_connection_does_not_block_the_callback() {
        let (port, handle) = start("st4te").await;
        // A browser-style speculative connection that never sends anything.
        let _idle = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        let response = request(port, "/callback?code=c0de&state=st4te").await;
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert_eq!(handle.await.unwrap().unwrap(), "c0de");
    }

    #[tokio::test]
    async fn non_get_and_garbage_are_ignored() {
        let (port, handle) = start("st4te").await;
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        stream
            .write_all(b"POST /callback?code=x&state=st4te HTTP/1.1\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 405"), "{response}");

        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        stream.write_all(b"garbage\r\n\r\n").await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");

        assert!(!handle.is_finished());
        request(port, "/callback?code=ok&state=st4te").await;
        assert_eq!(handle.await.unwrap().unwrap(), "ok");
    }

    #[tokio::test]
    async fn port_in_use_is_a_typed_error() {
        let first = bind(0).await.unwrap();
        let port = first.local_addr().unwrap().port();
        assert!(matches!(bind(port).await, Err(AuthError::PortInUse(p)) if p == port));
    }

    #[test]
    fn classify_cases() {
        assert!(classify("/favicon.ico", "s").is_none());
        assert!(classify("/callback/extra?code=a&state=s", "s").is_none());
        assert!(matches!(classify("/callback?code=a&state=s", "s"), Some(Ok(c)) if c == "a"));
        assert!(matches!(
            classify("/callback?state=s", "s"),
            Some(Err(AuthError::InvalidCallback(_)))
        ));
        assert!(matches!(
            classify("/callback?code=&state=s", "s"),
            Some(Err(AuthError::InvalidCallback(_)))
        ));
        assert!(matches!(
            classify("/callback", "s"),
            Some(Err(AuthError::StateMismatch))
        ));
        // State is checked before the error parameter is trusted.
        assert!(matches!(
            classify("/callback?error=access_denied&state=x", "s"),
            Some(Err(AuthError::StateMismatch))
        ));
    }
}
