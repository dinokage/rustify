//! Error type and HTTP error-body interpretation.

use serde_json::Value;
use thiserror::Error;

use crate::token::TokenError;

/// `Retry-After` fallback for a plain rate limit without a usable header.
pub(crate) const DEFAULT_RATE_LIMIT_RETRY_SECS: u64 = 5;
/// `Retry-After` fallback for an exhausted quota without a usable header.
pub(crate) const DEFAULT_QUOTA_RETRY_SECS: u64 = 300;
/// Upper bound applied to any `Retry-After` value (24 h).
pub(crate) const MAX_RETRY_AFTER_SECS: u64 = 86_400;
const MAX_MESSAGE_CHARS: usize = 300;

/// Errors returned by [`ApiClient`](crate::ApiClient).
#[derive(Debug, Error)]
pub enum ApiError {
    /// HTTP `429` with `"reason": "QUOTA_EXCEEDED"`, or a request short-circuited
    /// by the resulting client-side cooldown. Background sync should pause.
    #[error("Spotify API quota exceeded; retry after {retry_after_secs}s")]
    QuotaExceeded { retry_after_secs: u64 },
    /// Transient HTTP `429`.
    #[error("rate limited by the Spotify API; retry after {retry_after_secs}s")]
    RateLimited { retry_after_secs: u64 },
    /// HTTP `401` that persisted after one forced token refresh.
    #[error("unauthorized: the Spotify API rejected the access token")]
    Unauthorized,
    /// HTTP `403` (missing scope, non-allowlisted user, Premium required, ...).
    #[error("forbidden: {message}")]
    Forbidden { message: String },
    /// HTTP `404`.
    #[error("not found")]
    NotFound,
    /// Any other non-success status.
    #[error("unexpected HTTP status {status}: {message}")]
    Status { status: u16, message: String },
    /// The token source could not provide an access token.
    #[error("authentication failed: {0}")]
    Auth(#[from] TokenError),
    /// Transport-level failure.
    #[error("HTTP transport error: {0}")]
    Http(#[from] reqwest::Error),
    /// The response body did not match the expected schema.
    #[error("could not decode response of {context}: {source}")]
    Decode {
        context: String,
        #[source]
        source: serde_json::Error,
    },
    /// The response decoded but is inconsistent with the request.
    #[error("unexpected response: {0}")]
    UnexpectedResponse(String),
    /// The request was rejected locally before anything was sent.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
}

/// Parses a `Retry-After` header given in (possibly fractional) seconds.
/// Returns `None` for missing, negative or non-numeric values (HTTP dates
/// included), so the caller can fall back to a default.
pub(crate) fn parse_retry_after(header: Option<&str>) -> Option<u64> {
    let raw = header?.trim();
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(secs.min(MAX_RETRY_AFTER_SECS));
    }
    let secs = raw.parse::<f64>().ok()?;
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    // `as` saturates for out-of-range floats.
    Some((secs.ceil() as u64).min(MAX_RETRY_AFTER_SECS))
}

/// Whether an error body marks an exhausted quota. Looks for a `"reason"` key
/// equal to `QUOTA_EXCEEDED` at any (bounded) nesting depth and falls back to a
/// substring check when the body is not JSON.
pub(crate) fn is_quota_exceeded(body: &[u8]) -> bool {
    const MARKER: &str = "QUOTA_EXCEEDED";

    fn search(value: &Value, depth: u8) -> bool {
        if depth == 0 {
            return false;
        }
        match value {
            Value::Object(map) => map.iter().any(|(key, value)| {
                (key.eq_ignore_ascii_case("reason")
                    && value
                        .as_str()
                        .is_some_and(|s| s.trim().eq_ignore_ascii_case(MARKER)))
                    || search(value, depth - 1)
            }),
            Value::Array(values) => values.iter().any(|value| search(value, depth - 1)),
            _ => false,
        }
    }

    match serde_json::from_slice::<Value>(body) {
        Ok(value) => search(&value, 8),
        Err(_) => String::from_utf8_lossy(body).contains(MARKER),
    }
}

/// Extracts a human-readable message from an error body. Understands
/// `{"error":{"message":..}}`, `{"error":"..","error_description":".."}` and
/// `{"message":".."}`, falling back to the (truncated) raw text.
pub(crate) fn error_message(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let message = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| {
            let error = value.get("error");
            error
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .or_else(|| value.get("error_description").and_then(Value::as_str))
                .or_else(|| value.get("message").and_then(Value::as_str))
                .or_else(|| error.and_then(Value::as_str))
                .map(str::to_owned)
        });
    let message = message.unwrap_or_else(|| text.trim().to_owned());
    if message.chars().count() > MAX_MESSAGE_CHARS {
        let mut truncated: String = message.chars().take(MAX_MESSAGE_CHARS).collect();
        truncated.push('…');
        truncated
    } else {
        message
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_parsing() {
        assert_eq!(parse_retry_after(Some("17")), Some(17));
        assert_eq!(parse_retry_after(Some(" 3 ")), Some(3));
        assert_eq!(parse_retry_after(Some("0")), Some(0));
        assert_eq!(parse_retry_after(Some("1.2")), Some(2));
        assert_eq!(
            parse_retry_after(Some("999999999999")),
            Some(MAX_RETRY_AFTER_SECS)
        );
        assert_eq!(parse_retry_after(None), None);
        assert_eq!(parse_retry_after(Some("")), None);
        assert_eq!(parse_retry_after(Some("soon")), None);
        assert_eq!(parse_retry_after(Some("-4")), None);
        assert_eq!(parse_retry_after(Some("NaN")), None);
        assert_eq!(
            parse_retry_after(Some("Wed, 21 Oct 2026 07:28:00 GMT")),
            None
        );
    }

    #[test]
    fn quota_reason_detection_tolerates_nesting() {
        for body in [
            r#"{"error":{"status":429,"message":"x","reason":"QUOTA_EXCEEDED"}}"#,
            r#"{"reason":"QUOTA_EXCEEDED"}"#,
            r#"{"error":{"details":[{"info":{"reason":"quota_exceeded"}}]}}"#,
            r#"{"error":{"Reason":" QUOTA_EXCEEDED "}}"#,
            "upstream said QUOTA_EXCEEDED (not json)",
        ] {
            assert!(is_quota_exceeded(body.as_bytes()), "{body}");
        }
        for body in [
            r#"{"error":{"status":429,"message":"API rate limit exceeded"}}"#,
            r#"{"error":{"status":429,"reason":"RATE_LIMITED"}}"#,
            r#"{"error":{"message":"QUOTA_EXCEEDED is only a message here"}}"#,
            r#"{"error":{"reason":null}}"#,
            "",
            "Too many requests",
        ] {
            assert!(!is_quota_exceeded(body.as_bytes()), "{body}");
        }
    }

    #[test]
    fn error_message_extraction() {
        assert_eq!(
            error_message(br#"{"error":{"status":403,"message":"Insufficient client scope"}}"#),
            "Insufficient client scope"
        );
        assert_eq!(
            error_message(
                br#"{"error":"invalid_grant","error_description":"Refresh token revoked"}"#
            ),
            "Refresh token revoked"
        );
        assert_eq!(
            error_message(br#"{"error":"invalid_client"}"#),
            "invalid_client"
        );
        assert_eq!(error_message(br#"{"message":"nope"}"#), "nope");
        assert_eq!(error_message(b"  plain text  "), "plain text");
        assert_eq!(error_message(b""), "");
        let long = "x".repeat(1_000);
        assert_eq!(
            error_message(long.as_bytes()).chars().count(),
            MAX_MESSAGE_CHARS + 1
        );
    }
}
