//! Cover images: fetched from Spotify's image host and kept on disk.

use std::path::PathBuf;
use std::time::Duration;

use url::Url;

/// Spotify's image hosts: album and artist art, playlist mosaics, and
/// user-uploaded playlist covers. An image address comes from the playback
/// engine or the Web API; anything pointing elsewhere is refused.
const IMAGE_HOSTS: [&str; 3] = ["i.scdn.co", "mosaic.scdn.co", "image-cdn-ak.spotifycdn.com"];
const IMAGE_HOST_SUFFIX: &str = ".spotifycdn.com";
const TIMEOUT: Duration = Duration::from_secs(15);
/// Larger than any cover Spotify serves; a guard, not a quota.
const MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Covers {
    http: reqwest::Client,
    dir: Option<PathBuf>,
}

/// A file name for an image address we are willing to fetch: its path with
/// everything but letters and digits replaced, prefixed by the host.
fn image_id(url: &str) -> Option<String> {
    // Refused before parsing, which would quietly resolve the dots away.
    if url.contains("..") {
        return None;
    }
    let url = Url::parse(url).ok()?;
    let host = url.host_str()?;
    let allowed = IMAGE_HOSTS.contains(&host)
        || (host.ends_with(IMAGE_HOST_SUFFIX) && host.starts_with("image-cdn-"));
    if url.scheme() != "https" || !allowed {
        return None;
    }
    let path = url.path().trim_matches('/');
    if path.is_empty() || path.len() > 200 || path.split('/').any(|part| part == "..") {
        return None;
    }
    let name: String = format!("{host}_{path}")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    Some(name)
}

impl Covers {
    /// `dir` is where images are kept; `None` fetches without keeping.
    pub fn new(dir: Option<PathBuf>) -> Result<Self, reqwest::Error> {
        let http = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self { http, dir })
    }

    /// The image bytes for `url`, from disk when we have them.
    pub async fn fetch(&self, url: &str) -> Result<Vec<u8>, String> {
        let id = image_id(url).ok_or_else(|| "not a Spotify image address".to_string())?;
        let file = self.dir.as_ref().map(|dir| dir.join(&id));
        if let Some(file) = &file
            && let Ok(bytes) = tokio::fs::read(file).await
        {
            return Ok(bytes);
        }
        let response = self.http.get(url).send().await.map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("cover download answered {}", response.status()));
        }
        let bytes = response.bytes().await.map_err(|e| e.to_string())?;
        if bytes.len() > MAX_BYTES {
            return Err("cover image is implausibly large".into());
        }
        if let Some(file) = &file {
            if let Some(dir) = file.parent() {
                let _ = tokio::fs::create_dir_all(dir).await;
            }
            if let Err(error) = tokio::fs::write(file, &bytes).await {
                tracing::warn!(%error, "could not keep a cover image");
            }
        }
        Ok(bytes.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_ids_on_the_image_host_are_accepted() {
        assert_eq!(
            image_id("https://i.scdn.co/image/ab67616d00004851abcdef").as_deref(),
            Some("i_scdn_co_image_ab67616d00004851abcdef")
        );
        assert!(image_id("https://mosaic.scdn.co/300/ab67ab67").is_some());
        assert!(image_id("https://image-cdn-fa.spotifycdn.com/image/ab67").is_some());
        for refused in [
            "http://i.scdn.co/image/ab67",
            "https://example.com/image/ab67",
            "https://i.scdn.co.evil.test/image/ab67",
            "https://i.scdn.co/image/../../etc/passwd",
            "https://i.scdn.co/",
            "https://evil-spotifycdn.com/image/ab67",
            "https://x.spotifycdn.com/image/ab67",
            "file:///etc/passwd",
            "nonsense",
        ] {
            assert_eq!(image_id(refused), None, "{refused}");
        }
    }

    #[tokio::test]
    async fn a_kept_image_is_served_without_the_network() {
        let dir = std::env::temp_dir().join(format!("sp-covers-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("i_scdn_co_image_abc123"), b"bytes").unwrap();
        let covers = Covers::new(Some(dir.clone())).unwrap();
        assert_eq!(
            covers
                .fetch("https://i.scdn.co/image/abc123")
                .await
                .unwrap(),
            b"bytes"
        );
        assert!(
            covers
                .fetch("https://example.com/image/abc123")
                .await
                .is_err()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
