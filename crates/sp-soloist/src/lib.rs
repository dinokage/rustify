//! Bridge to the user-installed `soloist` daemon (Spotify's official headless
//! playback engine).
//!
//! [`spawn`] starts a supervisor that attaches to a running daemon (found via
//! `<data-dir>/ws.addr` + `ws.port`) or launches one, speaks its
//! loopback-only WebSocket JSON protocol, and exposes it as the domain-level
//! channels `sp-core` expects: [`PlayerCommand`](sp_core::PlayerCommand) in,
//! [`PlayerEvent`](sp_core::PlayerEvent) out.
//!
//! ```no_run
//! # async fn demo() {
//! let backend = sp_soloist::spawn(sp_soloist::SoloistConfig::default());
//! let (actor, handle) = sp_core::CoreActor::new(backend.events, backend.commands);
//! tokio::spawn(actor.run());
//! # let _ = handle;
//! # }
//! ```

pub mod build;
pub mod client;
pub mod config;
pub mod daemon;
pub mod discovery;
pub mod error;
pub mod paths;
pub mod protocol;
pub mod supervisor;

pub use build::{BUILD_LIFETIME, build_expiry_ms, expiry_from_version, parse_build_timestamp};
pub use config::{EXIT_CODE_EXPIRED, INTEGRATOR_NAME, SoloistConfig};
pub use daemon::{PID_FILE, StopOutcome, read_pid, stop_daemon};
pub use discovery::{
    WS_ADDR_FILE, WS_PORT_FILE, discover, discover_with_timeout, ensure_loopback,
    ensure_loopback_addr, parse_ws_addr, parse_ws_port, probe, read_endpoint,
};
pub use error::SoloistError;
pub use paths::{default_data_dir, resolve_binary, resolve_data_dir};
pub use protocol::{InboundFrame, decode_frame, encode_command};
pub use supervisor::{SoloistBackend, spawn};
