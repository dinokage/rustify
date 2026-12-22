//! PKCE (RFC 7636) helpers.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngExt as _;
use sha2::{Digest as _, Sha256};

/// RFC 3986 unreserved characters, the alphabet allowed for a `code_verifier`.
const UNRESERVED: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";

/// Length of generated verifiers (RFC 7636 allows 43–128).
pub const VERIFIER_LEN: usize = 96;
/// Length of the generated `state` parameter.
pub const STATE_LEN: usize = 32;

/// Random string over the unreserved set, drawn from the thread-local CSPRNG.
pub(crate) fn random_unreserved(len: usize) -> String {
    let mut rng = rand::rng();
    (0..len)
        .map(|_| char::from(UNRESERVED[rng.random_range(0..UNRESERVED.len())]))
        .collect()
}

/// Generates a fresh `code_verifier`.
pub fn generate_verifier() -> String {
    random_unreserved(VERIFIER_LEN)
}

/// Generates a fresh anti-CSRF `state` value.
pub fn generate_state() -> String {
    random_unreserved(STATE_LEN)
}

/// `S256` challenge: base64url-without-padding of SHA-256(verifier).
pub fn challenge_s256(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Length-independent-time string comparison for the `state` check.
pub(crate) fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc7636_appendix_b_vector() {
        assert_eq!(
            challenge_s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn verifier_charset_and_length() {
        for _ in 0..200 {
            let verifier = generate_verifier();
            assert!(
                (43..=128).contains(&verifier.len()),
                "len {}",
                verifier.len()
            );
            assert!(verifier.bytes().all(|b| UNRESERVED.contains(&b)));
            let challenge = challenge_s256(&verifier);
            assert_eq!(challenge.len(), 43);
            assert!(
                !challenge.contains('=') && !challenge.contains('+') && !challenge.contains('/')
            );
        }
    }

    #[test]
    fn values_are_random() {
        assert_ne!(generate_verifier(), generate_verifier());
        assert_ne!(generate_state(), generate_state());
        assert_eq!(generate_state().len(), STATE_LEN);
    }

    #[test]
    fn constant_time_eq_works() {
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "abcd"));
        assert!(constant_time_eq("", ""));
    }
}
