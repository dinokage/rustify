use thiserror::Error;

/// Errors produced by the pure domain layer.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CoreError {
    #[error("invalid Spotify URI or URL: {0:?}")]
    InvalidUri(String),
    #[error("unsupported Spotify entity type: {0:?}")]
    UnsupportedEntity(String),
    #[error("invalid repeat mode {0:?} (expected off, context or track)")]
    InvalidRepeatMode(String),
    #[error("invalid config: {0}")]
    InvalidConfig(String),
    #[error("could not determine a home directory for application paths")]
    NoHomeDirectory,
}
