//! Lyrics from [LRCLIB](https://lrclib.net), a free community service.
//!
//! A lookup sends the track's title, first artist, album and length to
//! lrclib.net and nothing else: no account, no token, no Spotify id.

use std::time::Duration;

use serde::Deserialize;
use sp_core::{LyricLine, Lyrics};
use thiserror::Error;
use url::Url;

pub const DEFAULT_BASE_URL: &str = "https://lrclib.net/api/";
// Deliberately generic: the service has no need to know which app asks.
const USER_AGENT: &str = concat!("sp-lyrics/", env!("CARGO_PKG_VERSION"));
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Error)]
pub enum LyricsError {
    #[error("lyrics service: {0}")]
    Http(#[from] reqwest::Error),
    #[error("lyrics service answered {0}")]
    Status(u16),
    #[error("invalid lyrics service address: {0}")]
    BaseUrl(String),
}

/// What a track is called; all a lookup needs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LyricsQuery {
    pub track_uri: String,
    pub name: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
struct Record {
    #[serde(default)]
    instrumental: Option<bool>,
    #[serde(default, rename = "syncedLyrics")]
    synced: Option<String>,
    #[serde(default, rename = "plainLyrics")]
    plain: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LyricsClient {
    http: reqwest::Client,
    base: Url,
}

impl LyricsClient {
    pub fn new() -> Result<Self, LyricsError> {
        Self::with_base_url(DEFAULT_BASE_URL)
    }

    /// `base` must end in a slash; for tests against a local server.
    pub fn with_base_url(base: &str) -> Result<Self, LyricsError> {
        let base = Url::parse(base).map_err(|e| LyricsError::BaseUrl(e.to_string()))?;
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(REQUEST_TIMEOUT)
            .build()?;
        Ok(Self { http, base })
    }

    fn url(&self, path: &str, params: &[(&str, String)]) -> Result<Url, LyricsError> {
        let mut url = self
            .base
            .join(path)
            .map_err(|e| LyricsError::BaseUrl(e.to_string()))?;
        url.query_pairs_mut().extend_pairs(params);
        Ok(url)
    }

    async fn get<D: serde::de::DeserializeOwned>(
        &self,
        url: Url,
    ) -> Result<Option<D>, LyricsError> {
        let response = self.http.get(url).send().await?;
        match response.status().as_u16() {
            200 => Ok(Some(response.json().await?)),
            404 => Ok(None),
            status => Err(LyricsError::Status(status)),
        }
    }

    /// Looks the track up exactly, then by search. A track nobody has
    /// written lyrics for comes back with no lines, not as an error.
    pub async fn fetch(&self, query: &LyricsQuery) -> Result<Lyrics, LyricsError> {
        let mut params = vec![
            ("track_name", query.name.clone()),
            ("artist_name", query.artist.clone()),
        ];
        let mut exact = params.clone();
        if let Some(album) = &query.album {
            exact.push(("album_name", album.clone()));
        }
        if let Some(duration) = query.duration_ms {
            exact.push(("duration", (duration / 1000).to_string()));
        }
        let mut record: Option<Record> = self.get(self.url("get", &exact)?).await?;
        if record.is_none() {
            params.truncate(2);
            let found: Option<Vec<Record>> = self.get(self.url("search", &params)?).await?;
            let mut found = found.unwrap_or_default();
            // Prefer a result that has timestamps.
            let best = found
                .iter()
                .position(|r| r.synced.as_deref().is_some_and(|s| !s.trim().is_empty()))
                .unwrap_or(0);
            record = (!found.is_empty()).then(|| found.swap_remove(best));
        }
        let record = record.unwrap_or_default();
        let lines = match (&record.synced, &record.plain) {
            (Some(synced), _) if !synced.trim().is_empty() => parse_lrc(synced),
            (_, Some(plain)) => plain
                .lines()
                .map(|line| LyricLine {
                    time_ms: None,
                    text: line.trim().to_string(),
                })
                .collect(),
            _ => Vec::new(),
        };
        Ok(Lyrics {
            track_uri: query.track_uri.clone(),
            instrumental: record.instrumental == Some(true),
            lines,
        })
    }
}

/// `[mm:ss.xx]` at the start of a line, as milliseconds, and the rest.
fn timestamp(line: &str) -> Option<(u64, &str)> {
    let rest = line.strip_prefix('[')?;
    let (stamp, text) = rest.split_once(']')?;
    let (minutes, seconds) = stamp.split_once(':')?;
    let minutes: u64 = minutes.trim().parse().ok()?;
    let seconds: f64 = seconds.trim().parse().ok()?;
    if !seconds.is_finite() || !(0.0..60.0).contains(&seconds) {
        return None;
    }
    Some((minutes * 60_000 + (seconds * 1000.0).round() as u64, text))
}

/// Parses LRC text. A line may carry several timestamps (a repeated line);
/// metadata tags such as `[ar:…]` and anything without a timestamp are
/// skipped. The result is ordered by time.
pub fn parse_lrc(text: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut times = Vec::new();
        while let Some((time, after)) = timestamp(rest) {
            times.push(time);
            rest = after.trim_start();
        }
        for time in times {
            lines.push(LyricLine {
                time_ms: Some(time),
                text: rest.trim().to_string(),
            });
        }
    }
    lines.sort_by_key(|line| line.time_ms);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc_lines_are_timed_ordered_and_tags_are_skipped() {
        let lines = parse_lrc(
            "[ar: Someone]\n[00:12.50] second\n[00:01.00]first\n[01:02.03][00:30] twice\n\nno stamp\n[xx:yy] junk\n[00:75.00] bad seconds\n[00:40.00]",
        );
        let got: Vec<(u64, &str)> = lines
            .iter()
            .map(|l| (l.time_ms.unwrap(), l.text.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                (1_000, "first"),
                (12_500, "second"),
                (30_000, "twice"),
                (40_000, ""),
                (62_030, "twice"),
            ]
        );
    }

    #[test]
    fn the_line_being_sung_follows_the_position() {
        let lyrics = Lyrics {
            track_uri: "spotify:track:x".into(),
            instrumental: false,
            lines: parse_lrc("[00:05.00]a\n[00:10.00]b"),
        };
        assert!(lyrics.is_synced());
        assert_eq!(lyrics.current_line(0), None);
        assert_eq!(lyrics.current_line(5_000), Some(0));
        assert_eq!(lyrics.current_line(9_999), Some(0));
        assert_eq!(lyrics.current_line(60_000), Some(1));
    }

    /// One-shot HTTP server answering each request with the next response.
    async fn serve(
        responses: Vec<(u16, &'static str)>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut seen = Vec::new();
            for (status, body) in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buffer = vec![0u8; 4096];
                let n = socket.read(&mut buffer).await.unwrap();
                let request = String::from_utf8_lossy(&buffer[..n]).to_string();
                seen.push(request.lines().next().unwrap_or_default().to_string());
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
            seen
        });
        (base, task)
    }

    fn query() -> LyricsQuery {
        LyricsQuery {
            track_uri: "spotify:track:x".into(),
            name: "A Song".into(),
            artist: "Some & One".into(),
            album: Some("LP".into()),
            duration_ms: Some(61_900),
        }
    }

    #[tokio::test]
    async fn an_exact_match_is_used_and_only_names_are_sent() {
        let (base, server) = serve(vec![(
            200,
            r#"{"instrumental":false,"syncedLyrics":"[00:01.00]hello","plainLyrics":"hello"}"#,
        )])
        .await;
        let lyrics = LyricsClient::with_base_url(&base)
            .unwrap()
            .fetch(&query())
            .await
            .unwrap();
        assert_eq!(lyrics.track_uri, "spotify:track:x");
        assert_eq!(lyrics.lines.len(), 1);
        assert_eq!(lyrics.lines[0].time_ms, Some(1_000));
        let seen = server.await.unwrap();
        assert_eq!(
            seen,
            vec![
                "GET /api/get?track_name=A+Song&artist_name=Some+%26+One&album_name=LP&duration=61 HTTP/1.1"
            ]
        );
    }

    #[tokio::test]
    async fn a_miss_falls_back_to_search_and_plain_text() {
        let (base, server) = serve(vec![
            (404, r#"{"code":404}"#),
            (200, r#"[{"plainLyrics":"one\ntwo"},{"syncedLyrics":"  "}]"#),
        ])
        .await;
        let client = LyricsClient::with_base_url(&base).unwrap();
        let lyrics = client.fetch(&query()).await.unwrap();
        assert!(!lyrics.is_synced());
        assert_eq!(lyrics.lines.len(), 2);
        let seen = server.await.unwrap();
        assert!(seen[1].starts_with("GET /api/search?track_name=A+Song&artist_name=Some+%26+One "));

        // Nothing anywhere: no lines, not an error. A server error is one.
        let (base, _server) = serve(vec![(404, "{}"), (200, "[]")]).await;
        let none = LyricsClient::with_base_url(&base)
            .unwrap()
            .fetch(&query())
            .await
            .unwrap();
        assert!(none.lines.is_empty());
        let (base, _server) = serve(vec![(500, "{}")]).await;
        let error = LyricsClient::with_base_url(&base)
            .unwrap()
            .fetch(&query())
            .await;
        assert!(matches!(error, Err(LyricsError::Status(500))));
    }
}
