//! Guards against re-introducing endpoints removed from the Personal tier.

use std::fs;
use std::path::{Path, PathBuf};

/// Path fragments of removed endpoints. None of them may appear anywhere in
/// `src/` (code, strings or comments).
const REMOVED: &[&str] = &[
    "/recommendations",
    "recommendations?",
    "/audio-features",
    "audio-features",
    "/audio-analysis",
    "audio-analysis",
    "/related-artists",
    "related-artists",
    "/browse/featured-playlists",
    "featured-playlists",
    "/browse/categories",
    "/browse/new-releases",
    "new-releases",
    "/browse/",
    "/top-tracks",
    "top-tracks",
    "/users/",
    "\"/users",
    "/markets",
    "\"markets",
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn src_never_mentions_removed_endpoints() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    assert!(
        files.len() >= 5,
        "expected to scan the crate sources, found {files:?}"
    );

    let mut violations = Vec::new();
    for file in &files {
        let text = fs::read_to_string(file).unwrap();
        for (number, line) in text.lines().enumerate() {
            let lower = line.to_ascii_lowercase();
            for fragment in REMOVED {
                if lower.contains(fragment) {
                    violations.push(format!(
                        "{}:{}: {fragment:?} in {:?}",
                        file.display(),
                        number + 1,
                        line.trim()
                    ));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "removed Personal-tier endpoints referenced:\n{}",
        violations.join("\n")
    );
}

#[test]
fn src_never_polls_the_player_state() {
    // `PUT /me/player` (transfer) and the devices / recently-played sub-resources
    // are fine; a GET of the bare player resource is not offered at all.
    let client =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/client.rs")).unwrap();
    let bare_player_uses: Vec<&str> = client
        .lines()
        .filter(|line| line.contains("\"/me/player\""))
        .collect();
    assert_eq!(bare_player_uses.len(), 1, "{bare_player_uses:?}");
    assert!(
        bare_player_uses[0].contains("Method::PUT"),
        "{bare_player_uses:?}"
    );
    for banned in ["tokio::time::interval", "sleep("] {
        assert!(
            !client.contains(banned),
            "client must not contain timers ({banned})"
        );
    }
}

#[test]
fn scanner_detects_a_planted_fragment() {
    // Sanity check of the matcher itself.
    let planted = "let path = format!(\"/artists/{id}/top-tracks\");".to_ascii_lowercase();
    assert!(REMOVED.iter().any(|fragment| planted.contains(fragment)));
    let fine = "pub available_markets: Option<Vec<String>>, // GET /artists/{id}/albums"
        .to_ascii_lowercase();
    assert!(!REMOVED.iter().any(|fragment| fine.contains(fragment)));
}
