use std::path::PathBuf;

use thiserror::Error;

/// Errors produced while locating, launching or talking to the Soloist daemon.
#[derive(Debug, Error)]
pub enum SoloistError {
    /// No `soloist` executable at the override / `SOLOIST_BIN` / `PATH` / fallback locations.
    #[error(
        "soloist binary not found (install it on PATH, e.g. ~/.local/bin/soloist, or set SOLOIST_BIN)"
    )]
    BinaryNotFound,
    /// The platform's Soloist data directory could not be derived from the environment.
    #[error("could not determine the soloist data directory")]
    NoDataDir,
    /// The endpoint is not `127.0.0.1` / `::1`. Soloist's WebSocket has no
    /// authentication, so anything else is refused before any connection is made.
    #[error("refusing non-loopback soloist endpoint {0:?} (only 127.0.0.1 and ::1 are allowed)")]
    NonLoopback(String),
    /// `ws.addr` / `ws.port` exists but its content is unusable.
    #[error("invalid soloist endpoint file {file}: {reason}")]
    InvalidEndpoint { file: &'static str, reason: String },
    #[error("i/o error on {}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not connect to soloist at {addr}: {source}")]
    Connect {
        addr: std::net::SocketAddr,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to spawn soloist: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("websocket error: {0}")]
    WebSocket(#[source] Box<tokio_tungstenite::tungstenite::Error>),
    /// The daemon could not be asked to stop.
    #[error("could not stop soloist: {0}")]
    Stop(String),
    #[error("timed out {0}")]
    Timeout(&'static str),
    /// An inbound frame was not a JSON object with a string `"type"`.
    #[error("malformed soloist frame: {0}")]
    Frame(#[from] serde_json::Error),
}

impl From<tokio_tungstenite::tungstenite::Error> for SoloistError {
    fn from(error: tokio_tungstenite::tungstenite::Error) -> Self {
        Self::WebSocket(Box::new(error))
    }
}
