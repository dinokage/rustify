//! Secret storage abstraction: OS keyring in production, memory in tests.

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use crate::error::AuthError;

/// Key under which the refresh token is stored.
pub const REFRESH_TOKEN_KEY: &str = "refresh_token";

/// Blocking secret storage. Implementations may block (the OS keyring does),
/// so [`crate::AuthManager`] always calls them via `spawn_blocking`.
pub trait SecretStore: Send + Sync {
    /// Returns the secret stored under `key`, or `None` if there is none.
    fn get(&self, key: &str) -> Result<Option<String>, AuthError>;
    /// Stores (or replaces) the secret under `key`.
    fn set(&self, key: &str, secret: &str) -> Result<(), AuthError>;
    /// Deletes the secret under `key`; deleting a missing secret is not an error.
    fn delete(&self, key: &str) -> Result<(), AuthError>;
}

/// OS keyring store (macOS Keychain, Linux Secret Service, Windows Credential
/// Manager) under service [`sp_core::APP_NAME`]. Nothing touches the keyring
/// until the first `get`/`set`/`delete`.
#[derive(Debug, Clone)]
pub struct KeyringStore {
    service: String,
}

impl KeyringStore {
    /// Store using service `"spotify-rust"`.
    pub fn new() -> Self {
        Self::with_service(sp_core::APP_NAME)
    }

    /// Store using a custom service name.
    pub fn with_service(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    fn entry(&self, key: &str) -> Result<keyring::Entry, AuthError> {
        keyring::Entry::new(&self.service, key).map_err(keyring_error)
    }
}

impl Default for KeyringStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Converts a keyring error to a message that can never contain secret bytes
/// (some keyring variants carry the raw stored blob).
fn keyring_error(error: keyring::Error) -> AuthError {
    let message = match &error {
        keyring::Error::BadEncoding(_) => "stored secret is not valid UTF-8".to_string(),
        keyring::Error::BadDataFormat(..) => "stored secret has an unexpected format".to_string(),
        keyring::Error::Ambiguous(_) => "more than one matching credential found".to_string(),
        other => other.to_string(),
    };
    AuthError::Keyring(message)
}

impl SecretStore for KeyringStore {
    fn get(&self, key: &str) -> Result<Option<String>, AuthError> {
        match self.entry(key)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(keyring_error(e)),
        }
    }

    fn set(&self, key: &str, secret: &str) -> Result<(), AuthError> {
        self.entry(key)?.set_password(secret).map_err(keyring_error)
    }

    fn delete(&self, key: &str) -> Result<(), AuthError> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(keyring_error(e)),
        }
    }
}

/// In-memory store for tests and ephemeral sessions. `Debug` never prints
/// the stored values.
#[derive(Default)]
pub struct MemoryStore {
    secrets: Mutex<HashMap<String, String>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        // A poisoned lock only means another thread panicked mid-operation;
        // the map itself is still usable.
        self.secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryStore")
            .field("entries", &self.lock().len())
            .finish()
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, key: &str) -> Result<Option<String>, AuthError> {
        Ok(self.lock().get(key).cloned())
    }

    fn set(&self, key: &str, secret: &str) -> Result<(), AuthError> {
        self.lock().insert(key.to_string(), secret.to_string());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), AuthError> {
        self.lock().remove(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_roundtrip() {
        let store = MemoryStore::new();
        assert_eq!(store.get(REFRESH_TOKEN_KEY).unwrap(), None);
        store.set(REFRESH_TOKEN_KEY, "s3cret").unwrap();
        assert_eq!(
            store.get(REFRESH_TOKEN_KEY).unwrap().as_deref(),
            Some("s3cret")
        );
        store.set(REFRESH_TOKEN_KEY, "other").unwrap();
        assert_eq!(
            store.get(REFRESH_TOKEN_KEY).unwrap().as_deref(),
            Some("other")
        );
        store.delete(REFRESH_TOKEN_KEY).unwrap();
        store.delete(REFRESH_TOKEN_KEY).unwrap();
        assert_eq!(store.get(REFRESH_TOKEN_KEY).unwrap(), None);
    }

    #[test]
    fn memory_store_debug_redacts() {
        let store = MemoryStore::new();
        store.set(REFRESH_TOKEN_KEY, "s3cret").unwrap();
        let debug = format!("{store:?}");
        assert!(!debug.contains("s3cret"));
    }

    #[test]
    fn keyring_errors_never_carry_secret_bytes() {
        let err = keyring_error(keyring::Error::BadEncoding(b"s3cret-bytes".to_vec()));
        let text = format!("{err} {err:?}");
        assert!(!text.contains("s3cret"));
        assert!(!text.contains("115, 51")); // no raw byte dump either
    }
}
