//! Non-secret auth metadata persisted outside the keyring.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::AuthError;

/// Contents of `auth_meta.json`. Never contains tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthMeta {
    /// When the user last completed the consent flow (Unix epoch ms). The
    /// 180-day refresh-token lifetime counts from here; refreshes and token
    /// rotation do not move it.
    pub authorized_at_ms: u64,
    /// Scopes granted at authorization time.
    #[serde(default)]
    pub scopes: Vec<String>,
}

/// Reads the metadata file; `Ok(None)` when it does not exist.
pub(crate) async fn load(path: &Path) -> Result<Option<AuthMeta>, AuthError> {
    let bytes = match tokio::fs::read(path).await {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(AuthError::Io(e)),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| AuthError::Meta(format!("{} is not valid: {e}", path.display())))
}

/// Writes the metadata atomically (temp file in the same directory + rename).
pub(crate) async fn save(path: &Path, meta: &AuthMeta) -> Result<(), AuthError> {
    let json = serde_json::to_vec_pretty(meta).map_err(|e| AuthError::Meta(e.to_string()))?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        tokio::fs::create_dir_all(parent).await?;
    }
    let mut tmp_name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    tmp_name.push(format!(".{}.tmp", std::process::id()));
    let tmp = path.with_file_name(tmp_name);
    tokio::fs::write(&tmp, &json).await?;
    if let Err(e) = tokio::fs::rename(&tmp, path).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(AuthError::Io(e));
    }
    Ok(())
}

/// Removes the metadata file; a missing file is not an error.
pub(crate) async fn remove(path: &Path) -> Result<(), AuthError> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(AuthError::Io(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir()
            .join(format!("sp-auth-meta-{}-{name}", std::process::id()))
            .join("nested")
            .join("auth_meta.json")
    }

    #[tokio::test]
    async fn roundtrip_overwrite_and_remove() {
        let path = temp_path("roundtrip");
        assert_eq!(load(&path).await.unwrap(), None);
        let meta = AuthMeta {
            authorized_at_ms: 42,
            scopes: vec!["a".into(), "b".into()],
        };
        save(&path, &meta).await.unwrap();
        assert_eq!(load(&path).await.unwrap(), Some(meta));
        let newer = AuthMeta {
            authorized_at_ms: 43,
            scopes: vec![],
        };
        save(&path, &newer).await.unwrap();
        assert_eq!(load(&path).await.unwrap(), Some(newer));
        // No temp files left behind.
        let dir = path.parent().unwrap();
        let names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("auth_meta.json")]);
        remove(&path).await.unwrap();
        remove(&path).await.unwrap();
        assert_eq!(load(&path).await.unwrap(), None);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[tokio::test]
    async fn corrupt_file_is_an_error_and_missing_scopes_default() {
        let path = temp_path("corrupt");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"not json").unwrap();
        assert!(matches!(load(&path).await, Err(AuthError::Meta(_))));
        std::fs::write(&path, br#"{"authorized_at_ms": 7, "future": true}"#).unwrap();
        assert_eq!(
            load(&path).await.unwrap(),
            Some(AuthMeta {
                authorized_at_ms: 7,
                scopes: vec![]
            })
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }
}
