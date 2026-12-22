//! Spotify URI parsing. Lives here so frontends never parse URIs themselves.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::model::EntityKind;

/// A validated `spotify:<kind>:<id>` URI.
///
/// Accepts both the canonical URI form and `https://open.spotify.com/...` share
/// links (including `/intl-xx/` prefixes and `?si=` query strings).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SpotifyUri {
    kind: EntityKind,
    id: String,
}

impl SpotifyUri {
    pub fn new(kind: EntityKind, id: impl Into<String>) -> Result<Self, CoreError> {
        let id = id.into();
        if kind == EntityKind::Unknown {
            return Err(CoreError::UnsupportedEntity(id));
        }
        if !is_valid_id(&id) {
            return Err(CoreError::InvalidUri(id));
        }
        Ok(Self { kind, id })
    }

    pub fn kind(&self) -> EntityKind {
        self.kind
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Whether Soloist can start playback from this URI.
    pub fn is_playable(&self) -> bool {
        matches!(
            self.kind,
            EntityKind::Track
                | EntityKind::Album
                | EntityKind::Artist
                | EntityKind::Playlist
                | EntityKind::Show
                | EntityKind::Episode
                | EntityKind::Audiobook
        )
    }

    pub fn is_track(&self) -> bool {
        self.kind == EntityKind::Track
    }
}

fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
        // Dot-only ids ("." / "..") would act as path segments when put in a URL.
        && id.bytes().any(|b| b != b'.')
}

impl fmt::Display for SpotifyUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "spotify:{}:{}", self.kind.as_str(), self.id)
    }
}

impl From<SpotifyUri> for String {
    fn from(uri: SpotifyUri) -> Self {
        uri.to_string()
    }
}

impl TryFrom<String> for SpotifyUri {
    type Error = CoreError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl FromStr for SpotifyUri {
    type Err = CoreError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let s = input.trim();
        let invalid = || CoreError::InvalidUri(input.to_string());

        if let Some(rest) = s.strip_prefix("spotify:") {
            let mut parts: Vec<&str> = rest.split(':').collect();
            // Legacy form: spotify:user:<name>:playlist:<id>
            if parts.len() == 4 && parts[0] == "user" && parts[2] == "playlist" {
                parts = vec!["playlist", parts[3]];
            }
            let [kind, id] = parts.as_slice() else {
                return Err(invalid());
            };
            let kind = EntityKind::from_segment(kind)
                .ok_or_else(|| CoreError::UnsupportedEntity((*kind).to_string()))?;
            return Self::new(kind, *id).map_err(|_| invalid());
        }

        let rest = s
            .strip_prefix("https://open.spotify.com/")
            .or_else(|| s.strip_prefix("http://open.spotify.com/"))
            .or_else(|| s.strip_prefix("open.spotify.com/"))
            .ok_or_else(invalid)?;
        let path = rest.split(['?', '#']).next().unwrap_or_default();
        let mut segments: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        if segments.first().is_some_and(|p| p.starts_with("intl-")) {
            segments.remove(0);
        }
        if segments.first() == Some(&"embed") {
            segments.remove(0);
        }
        if segments.len() == 4 && segments[0] == "user" && segments[2] == "playlist" {
            segments = vec!["playlist", segments[3]];
        }
        let [kind, id] = segments.as_slice() else {
            return Err(invalid());
        };
        let kind = EntityKind::from_segment(kind)
            .ok_or_else(|| CoreError::UnsupportedEntity((*kind).to_string()))?;
        Self::new(kind, *id).map_err(|_| invalid())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_canonical_uri() {
        let uri: SpotifyUri = "spotify:track:4io2ZCGuqKnr3MSnDPk5ES".parse().unwrap();
        assert_eq!(uri.kind(), EntityKind::Track);
        assert_eq!(uri.id(), "4io2ZCGuqKnr3MSnDPk5ES");
        assert_eq!(uri.to_string(), "spotify:track:4io2ZCGuqKnr3MSnDPk5ES");
        assert!(uri.is_playable() && uri.is_track());
    }

    #[test]
    fn parses_share_links() {
        for link in [
            "https://open.spotify.com/album/2iatIf3DsNyjb5FgNNzGSD?si=abc123",
            "https://open.spotify.com/intl-de/album/2iatIf3DsNyjb5FgNNzGSD",
            "open.spotify.com/album/2iatIf3DsNyjb5FgNNzGSD/",
            "  https://open.spotify.com/embed/album/2iatIf3DsNyjb5FgNNzGSD#x ",
        ] {
            let uri: SpotifyUri = link.parse().unwrap();
            assert_eq!(
                uri.to_string(),
                "spotify:album:2iatIf3DsNyjb5FgNNzGSD",
                "{link}"
            );
        }
    }

    #[test]
    fn parses_legacy_user_playlist() {
        let uri: SpotifyUri = "spotify:user:someone:playlist:37i9dQZF1DXcBWIGoYBM5M"
            .parse()
            .unwrap();
        assert_eq!(uri.to_string(), "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M");
    }

    #[test]
    fn rejects_garbage() {
        for bad in [
            "",
            "spotify:",
            "spotify:track",
            "spotify:track:",
            "spotify:track:a b",
            "track:abc",
            "https://example.com/track/abc",
            "spotify:track:abc:def",
            "spotify:track:.",
            "spotify:user:..",
        ] {
            assert!(
                bad.parse::<SpotifyUri>().is_err(),
                "{bad:?} should be rejected"
            );
        }
        assert_eq!(
            "spotify:station:abc".parse::<SpotifyUri>(),
            Err(CoreError::UnsupportedEntity("station".into()))
        );
    }

    #[test]
    fn user_is_not_playable() {
        let uri: SpotifyUri = "spotify:user:someone".parse().unwrap();
        assert!(!uri.is_playable());
    }

    #[test]
    fn serde_round_trip() {
        let uri: SpotifyUri = serde_json::from_str("\"spotify:show:abc123\"").unwrap();
        assert_eq!(uri.kind(), EntityKind::Show);
        assert_eq!(
            serde_json::to_string(&uri).unwrap(),
            "\"spotify:show:abc123\""
        );
        assert!(serde_json::from_str::<SpotifyUri>("\"nope\"").is_err());
    }
}
