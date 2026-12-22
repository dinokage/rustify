use std::path::PathBuf;
use std::time::Duration;

use tokio::sync::mpsc;

/// Value passed to `soloist --integrator-name`.
pub const INTEGRATOR_NAME: &str = "spotify-rust";
/// Soloist's exit code for an expired (90-day) build.
pub const EXIT_CODE_EXPIRED: i32 = 10;

/// How the supervisor finds, launches and talks to Soloist.
#[derive(Debug, Clone)]
pub struct SoloistConfig {
    /// Spotify Connect device name (`--device-name`) for a daemon we spawn.
    pub device_name: String,
    /// Explicit `soloist` executable. `None`: `SOLOIST_BIN` → `PATH` → fallbacks.
    pub binary: Option<PathBuf>,
    /// Explicit Soloist data directory (where `ws.addr` / `ws.port` live).
    /// `None`: the platform default. When set, it is also passed to a spawned
    /// daemon as `--data-dir`.
    pub data_dir: Option<PathBuf>,
    /// Spawn the daemon when no running one is discovered. When `false` the
    /// supervisor only ever attaches and keeps retrying until one appears.
    pub spawn_if_missing: bool,
    /// Leave a daemon we spawned running when this backend shuts down, so
    /// other frontends attached to it keep playing. The daemon is started in
    /// its own process group and is stopped explicitly with
    /// [`stop_daemon`](crate::stop_daemon). When `false` the daemon is a
    /// plain child that is killed on shutdown.
    pub keep_daemon_running: bool,
    /// File a spawned daemon's stdout and stderr are appended to. `None`
    /// discards the output.
    pub log_file: Option<PathBuf>,
    /// File remembering the last volume seen, passed back to a daemon we
    /// spawn as `--initial-volume` (Soloist itself starts at 40 every time).
    pub volume_file: Option<PathBuf>,
    /// Run `soloist --version` once at start-up and report when the build
    /// expires as [`PlayerEvent::BuildExpiry`](sp_core::PlayerEvent).
    pub report_build_expiry: bool,
    /// Extra arguments appended to the spawn command line.
    pub extra_args: Vec<String>,
    /// Debug tap receiving every inbound text frame verbatim (for
    /// `watch --raw`). Frames are dropped, never queued, when it is full.
    pub raw_frames: Option<mpsc::Sender<String>>,
    /// How long to wait for a spawned daemon to publish a connectable
    /// `ws.port` per attempt.
    pub port_wait_timeout: Duration,
    /// Interval between `ws.port` checks while waiting.
    pub port_poll_interval: Duration,
    /// TCP probe timeout used during discovery.
    pub probe_timeout: Duration,
    /// TCP connect + WebSocket handshake timeout.
    pub connect_timeout: Duration,
    /// Delay before the first reconnect attempt; doubles per consecutive failure.
    pub backoff_initial: Duration,
    /// Upper bound for the reconnect delay.
    pub backoff_max: Duration,
    /// Give up with `SoloistStatus::Failed` after this many consecutive failed
    /// attempts. `None`: retry forever.
    pub max_reconnect_attempts: Option<u32>,
    /// Capacity of the [`PlayerCommand`](sp_core::PlayerCommand) channel.
    pub command_buffer: usize,
    /// Capacity of the [`PlayerEvent`](sp_core::PlayerEvent) channel.
    pub event_buffer: usize,
}

impl Default for SoloistConfig {
    fn default() -> Self {
        Self {
            device_name: sp_core::APP_NAME.to_string(),
            binary: None,
            data_dir: None,
            spawn_if_missing: true,
            keep_daemon_running: true,
            log_file: None,
            volume_file: None,
            report_build_expiry: true,
            extra_args: Vec::new(),
            raw_frames: None,
            port_wait_timeout: Duration::from_secs(3),
            port_poll_interval: Duration::from_millis(50),
            probe_timeout: Duration::from_millis(500),
            connect_timeout: Duration::from_secs(3),
            backoff_initial: Duration::from_millis(500),
            backoff_max: Duration::from_secs(30),
            max_reconnect_attempts: None,
            command_buffer: 64,
            event_buffer: 256,
        }
    }
}

impl SoloistConfig {
    /// Reconnect delay before attempt number `attempt` (1-based):
    /// `min(backoff_initial * 2^(attempt-1), backoff_max)`.
    pub fn backoff_delay(&self, attempt: u32) -> Duration {
        let doublings = attempt.saturating_sub(1).min(31);
        self.backoff_initial
            .saturating_mul(1u32 << doublings)
            .min(self.backoff_max)
    }

    /// The exact argument list a spawned daemon gets.
    pub fn spawn_args(&self) -> Vec<std::ffi::OsString> {
        let mut args: Vec<std::ffi::OsString> = vec![
            "--device-name".into(),
            self.device_name.clone().into(),
            "--ws".into(),
            "127.0.0.1:0".into(),
            "--integrator-name".into(),
            INTEGRATOR_NAME.into(),
        ];
        if let Some(dir) = &self.data_dir {
            args.push("--data-dir".into());
            args.push(dir.clone().into_os_string());
        }
        args.extend(self.extra_args.iter().map(Into::into));
        args
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let config = SoloistConfig::default();
        assert_eq!(config.device_name, "spotify-rust");
        assert!(config.spawn_if_missing);
        assert!(config.keep_daemon_running);
        assert_eq!(config.log_file, None);
        assert_eq!(config.binary, None);
        assert_eq!(config.data_dir, None);
        assert_eq!(config.port_wait_timeout, Duration::from_secs(3));
        assert!(config.raw_frames.is_none());
    }

    #[test]
    fn backoff_is_exponential_and_capped() {
        let config = SoloistConfig {
            backoff_initial: Duration::from_millis(500),
            backoff_max: Duration::from_secs(30),
            ..Default::default()
        };
        let delays: Vec<u64> = (1..=8)
            .map(|n| config.backoff_delay(n).as_millis() as u64)
            .collect();
        assert_eq!(
            delays,
            [500, 1_000, 2_000, 4_000, 8_000, 16_000, 30_000, 30_000]
        );
        assert_eq!(config.backoff_delay(0), Duration::from_millis(500));
        assert_eq!(config.backoff_delay(u32::MAX), Duration::from_secs(30));
    }

    #[test]
    fn spawn_command_line() {
        let config = SoloistConfig::default();
        assert_eq!(
            config.spawn_args(),
            [
                "--device-name",
                "spotify-rust",
                "--ws",
                "127.0.0.1:0",
                "--integrator-name",
                "spotify-rust"
            ]
        );
        let config = SoloistConfig {
            device_name: "Living Room".into(),
            data_dir: Some("/tmp/sol".into()),
            extra_args: vec!["--verbose".into()],
            ..Default::default()
        };
        assert_eq!(
            config.spawn_args(),
            [
                "--device-name",
                "Living Room",
                "--ws",
                "127.0.0.1:0",
                "--integrator-name",
                "spotify-rust",
                "--data-dir",
                "/tmp/sol",
                "--verbose"
            ]
        );
    }
}
