//! Minimal `.env` reader for the one value the CLI needs (the client id).
//!
//! Values are looked up, never exported into the process environment, so
//! anything else a user keeps in the file (a client secret, a Soloist API
//! key) is never read into a variable, logged, or inherited by child processes.

use std::path::{Path, PathBuf};

/// File name looked for in the working directory and the config directory.
pub const FILE_NAME: &str = ".env";

/// Returns the value of `key` in `.env` text: `KEY=value`, optional
/// `export ` prefix, optional matching quotes, `#` comment lines. Blank
/// values count as absent. The last assignment wins.
pub fn lookup(text: &str, key: &str) -> Option<String> {
    let mut found = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if name.trim() != key {
            continue;
        }
        let value = unquote(value.trim());
        found = (!value.is_empty()).then(|| value.to_string());
    }
    found
}

fn unquote(value: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|v| v.strip_suffix(quote))
        {
            return inner.trim();
        }
    }
    // Unquoted values may carry a trailing comment.
    match value.find(" #") {
        Some(at) => value[..at].trim_end(),
        None => value,
    }
}

/// Candidate files, highest priority first: `./.env`, then `<config_dir>/.env`.
pub fn candidates(config_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = vec![PathBuf::from(FILE_NAME)];
    if let Some(dir) = config_dir {
        paths.push(dir.join(FILE_NAME));
    }
    paths
}

/// Looks `key` up in the first candidate file that defines it.
pub async fn find(key: &str, config_dir: Option<&Path>) -> Option<String> {
    for path in candidates(config_dir) {
        if let Ok(text) = tokio::fs::read_to_string(&path).await
            && let Some(value) = lookup(&text, key)
        {
            tracing::debug!(file = %path.display(), key, "value taken from .env");
            return Some(value);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_forms() {
        let text =
            "# comment\n\nA=1\nexport B = \"two words\"\nC='x'\nD=bare # note\nE=\nnot a pair\n";
        assert_eq!(lookup(text, "A").as_deref(), Some("1"));
        assert_eq!(lookup(text, "B").as_deref(), Some("two words"));
        assert_eq!(lookup(text, "C").as_deref(), Some("x"));
        assert_eq!(lookup(text, "D").as_deref(), Some("bare"));
        assert_eq!(lookup(text, "E"), None);
        assert_eq!(lookup(text, "MISSING"), None);
    }

    #[test]
    fn last_assignment_wins_and_blank_clears() {
        assert_eq!(lookup("A=1\nA=2\n", "A").as_deref(), Some("2"));
        assert_eq!(lookup("A=1\nA=\n", "A"), None);
    }

    #[test]
    fn candidate_order() {
        let paths = candidates(Some(Path::new("/cfg")));
        assert_eq!(paths, [PathBuf::from(".env"), PathBuf::from("/cfg/.env")]);
    }
}
