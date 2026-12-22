//! Token endpoint client (form-encoded, no client secret).

use std::time::Duration;

use serde::Deserialize;

use crate::error::AuthError;

/// Used when the endpoint omits `expires_in` (Spotify access tokens last 1 hour).
const DEFAULT_EXPIRES_IN_SECS: u64 = 3600;
const MAX_FIELD_LEN: usize = 200;

/// Successful token endpoint response. Deliberately not `Debug`.
#[derive(Deserialize)]
pub(crate) struct TokenResponse {
    pub access_token: String,
    #[serde(default)]
    pub expires_in: Option<u64>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
}

impl TokenResponse {
    pub(crate) fn expires_in_ms(&self) -> u64 {
        self.expires_in
            .unwrap_or(DEFAULT_EXPIRES_IN_SECS)
            .saturating_mul(1000)
    }
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

/// Why a token request failed.
pub(crate) enum TokenFailure {
    /// HTTP 400 `{"error":"invalid_grant"}`: the grant is dead, never retry.
    InvalidGrant { description: Option<String> },
    /// Anything else (network, 5xx, malformed body): credentials stay intact.
    Other(AuthError),
}

impl TokenFailure {
    /// For the code exchange an `invalid_grant` is an ordinary endpoint error.
    pub(crate) fn into_auth_error(self) -> AuthError {
        match self {
            Self::InvalidGrant { description } => AuthError::TokenEndpoint {
                status: 400,
                error: "invalid_grant".to_string(),
                description,
            },
            Self::Other(e) => e,
        }
    }
}

/// Builds the HTTP client. System proxies are bypassed for loopback token
/// endpoints (local mock servers).
pub(crate) fn build_client(
    token_url: &str,
    timeout: Duration,
) -> Result<reqwest::Client, AuthError> {
    let url = url::Url::parse(token_url)
        .map_err(|e| AuthError::InvalidConfig(format!("token_url: {e}")))?;
    let loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if url.scheme() != "https" && !loopback {
        return Err(AuthError::InvalidConfig(
            "token_url must use https unless it is a loopback address".to_string(),
        ));
    }
    let mut builder = reqwest::Client::builder().timeout(timeout);
    if loopback {
        builder = builder.no_proxy();
    }
    Ok(builder.build()?)
}

/// `grant_type=authorization_code` exchange with the PKCE verifier.
pub(crate) async fn exchange_code(
    client: &reqwest::Client,
    token_url: &str,
    client_id: &str,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
) -> Result<TokenResponse, TokenFailure> {
    post_form(
        client,
        token_url,
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("client_id", client_id),
            ("code_verifier", code_verifier),
        ],
    )
    .await
}

/// `grant_type=refresh_token` request.
pub(crate) async fn refresh(
    client: &reqwest::Client,
    token_url: &str,
    client_id: &str,
    refresh_token: &str,
) -> Result<TokenResponse, TokenFailure> {
    post_form(
        client,
        token_url,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", client_id),
        ],
    )
    .await
}

async fn post_form(
    client: &reqwest::Client,
    token_url: &str,
    fields: &[(&str, &str)],
) -> Result<TokenResponse, TokenFailure> {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish();
    let response = client
        .post(token_url)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .header(reqwest::header::ACCEPT, "application/json")
        .body(body)
        .send()
        .await
        .map_err(|e| TokenFailure::Other(AuthError::Http(e)))?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .map_err(|e| TokenFailure::Other(AuthError::Http(e)))?;

    if status.is_success() {
        // serde error text can quote offending values, so only its category
        // and position are reported.
        let parsed: TokenResponse = serde_json::from_slice(&bytes).map_err(|e| {
            TokenFailure::Other(AuthError::InvalidTokenResponse(format!(
                "{:?} error at line {} column {}",
                e.classify(),
                e.line(),
                e.column()
            )))
        })?;
        if parsed.access_token.is_empty() {
            return Err(TokenFailure::Other(AuthError::InvalidTokenResponse(
                "empty access_token".to_string(),
            )));
        }
        return Ok(parsed);
    }

    let error_body: Option<ErrorBody> = serde_json::from_slice(&bytes).ok();
    let (error, description) = match error_body {
        Some(b) => (b.error, b.error_description),
        None => (None, None),
    };
    let description = description.map(|d| truncate(&d));
    if status == reqwest::StatusCode::BAD_REQUEST && error.as_deref() == Some("invalid_grant") {
        return Err(TokenFailure::InvalidGrant { description });
    }
    Err(TokenFailure::Other(AuthError::TokenEndpoint {
        status: status.as_u16(),
        error: error
            .map(|e| truncate(&e))
            .unwrap_or_else(|| "unknown_error".to_string()),
        description,
    }))
}

fn truncate(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .take(MAX_FIELD_LEN)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_rejects_plain_http_to_remote_hosts() {
        let timeout = Duration::from_secs(1);
        assert!(matches!(
            build_client("http://example.com/api/token", timeout),
            Err(AuthError::InvalidConfig(_))
        ));
        assert!(matches!(
            build_client("http://localhost:1/api/token", timeout),
            Err(AuthError::InvalidConfig(_))
        ));
        assert!(matches!(
            build_client("not a url", timeout),
            Err(AuthError::InvalidConfig(_))
        ));
        assert!(build_client("http://127.0.0.1:1/api/token", timeout).is_ok());
        assert!(build_client("https://accounts.spotify.com/api/token", timeout).is_ok());
    }

    #[test]
    fn expires_in_defaults_to_an_hour() {
        let r: TokenResponse = serde_json::from_str(r#"{"access_token":"a"}"#).unwrap();
        assert_eq!(r.expires_in_ms(), 3_600_000);
        let r: TokenResponse =
            serde_json::from_str(r#"{"access_token":"a","expires_in":10,"token_type":"Bearer"}"#)
                .unwrap();
        assert_eq!(r.expires_in_ms(), 10_000);
    }
}
