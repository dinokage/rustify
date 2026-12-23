//! A small SQLite store shared by every frontend process.
//!
//! For now it holds one table of text values by key, which the wiring in
//! `sp-app` uses to keep the last answer to slow Web API requests (the
//! library lists, the first page of a collection, lyrics), so that a frontend
//! has something to show before the network answers. All calls block; run
//! them with `tokio::task::spawn_blocking`.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use thiserror::Error;

/// How long a call waits for another process holding the database.
const BUSY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Error)]
pub enum CacheError {
    #[error("cache database: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("cache file: {0}")]
    Io(#[from] std::io::Error),
    #[error("cache lock poisoned")]
    Poisoned,
}

pub struct Cache {
    connection: Mutex<Connection>,
}

impl Cache {
    /// Opens (creating if needed) the database at `path` in WAL mode, so
    /// that several processes can read while one writes. The file is made
    /// readable by its owner only: it names what the user listens to.
    pub fn open(path: &Path) -> Result<Self, CacheError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let cache = Self::prepare(Connection::open(path)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(cache)
    }

    /// A database that lives only as long as the value: for tests.
    pub fn in_memory() -> Result<Self, CacheError> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(connection: Connection) -> Result<Self, CacheError> {
        connection.busy_timeout(BUSY_TIMEOUT)?;
        // In-memory databases answer "memory" here; both are fine.
        let _mode: String =
            connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS responses (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL,
                 stored_at_ms INTEGER NOT NULL
             ) WITHOUT ROWID;",
        )?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    fn connection(&self) -> Result<std::sync::MutexGuard<'_, Connection>, CacheError> {
        self.connection.lock().map_err(|_| CacheError::Poisoned)
    }

    pub fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        Ok(self
            .connection()?
            .query_row(
                "SELECT value FROM responses WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Stores `value` under `key`, replacing what was there.
    pub fn put(&self, key: &str, value: &str, now_ms: u64) -> Result<(), CacheError> {
        self.connection()?.execute(
            "INSERT INTO responses (key, value, stored_at_ms) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, stored_at_ms = excluded.stored_at_ms",
            params![key, value, i64::try_from(now_ms).unwrap_or(i64::MAX)],
        )?;
        Ok(())
    }

    /// Forgets everything, e.g. when the user logs out.
    pub fn clear(&self) -> Result<(), CacheError> {
        self.connection()?.execute("DELETE FROM responses", [])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_stored_replaced_and_cleared() {
        let cache = Cache::in_memory().unwrap();
        assert_eq!(cache.get("a").unwrap(), None);
        cache.put("a", "one", 1).unwrap();
        cache.put("b", "two", 2).unwrap();
        cache.put("a", "three", 3).unwrap();
        assert_eq!(cache.get("a").unwrap().as_deref(), Some("three"));
        assert_eq!(cache.get("b").unwrap().as_deref(), Some("two"));
        cache.clear().unwrap();
        assert_eq!(cache.get("a").unwrap(), None);
    }

    #[test]
    fn two_handles_on_one_file_see_each_others_writes() {
        let dir = std::env::temp_dir().join(format!("sp-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("nested").join("cache.sqlite");
        let first = Cache::open(&path).unwrap();
        let second = Cache::open(&path).unwrap();
        first.put("k", "v", 1).unwrap();
        assert_eq!(second.get("k").unwrap().as_deref(), Some("v"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        drop((first, second));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
