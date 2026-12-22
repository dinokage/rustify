//! Discovery of an already-running Soloist daemon via `<data-dir>/ws.addr`
//! and `<data-dir>/ws.port`, plus the loopback-only guard.

use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use tokio::net::TcpStream;

use crate::error::SoloistError;

/// File holding the daemon's WebSocket bind address (e.g. `127.0.0.1`).
pub const WS_ADDR_FILE: &str = "ws.addr";
/// File holding the daemon's WebSocket port (e.g. `52403`).
pub const WS_PORT_FILE: &str = "ws.port";
/// TCP probe timeout used by [`discover`].
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_millis(500);

/// The security invariant: only the literal addresses `127.0.0.1` and `::1`
/// are accepted. Hostnames (including `localhost`, which would need a DNS
/// lookup), wildcard and LAN addresses are all rejected.
pub fn ensure_loopback(host: &str) -> Result<IpAddr, SoloistError> {
    let trimmed = host.trim();
    let bare = trimmed
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(trimmed);
    match bare.parse::<IpAddr>() {
        Ok(ip) if is_allowed_ip(ip) => Ok(ip),
        _ => Err(SoloistError::NonLoopback(host.to_string())),
    }
}

/// [`ensure_loopback`] for an already-parsed socket address.
pub fn ensure_loopback_addr(addr: SocketAddr) -> Result<SocketAddr, SoloistError> {
    if is_allowed_ip(addr.ip()) {
        Ok(addr)
    } else {
        Err(SoloistError::NonLoopback(addr.to_string()))
    }
}

fn is_allowed_ip(ip: IpAddr) -> bool {
    ip == IpAddr::V4(Ipv4Addr::LOCALHOST) || ip == IpAddr::V6(Ipv6Addr::LOCALHOST)
}

/// First whitespace/NUL-delimited token of an endpoint file.
fn first_token(contents: &str) -> Option<&str> {
    contents
        .split(|c: char| c.is_whitespace() || c == '\0')
        .find(|token| !token.is_empty())
}

/// Parses `ws.addr`. Accepts `127.0.0.1`, `::1`, `[::1]` and the
/// `host:port` forms; surrounding whitespace and anything after the first
/// token are ignored. Non-loopback hosts fail with [`SoloistError::NonLoopback`].
pub fn parse_ws_addr(contents: &str) -> Result<IpAddr, SoloistError> {
    let token = first_token(contents).ok_or_else(|| SoloistError::InvalidEndpoint {
        file: WS_ADDR_FILE,
        reason: "file is empty".to_string(),
    })?;
    if let Ok(socket) = token.parse::<SocketAddr>() {
        return ensure_loopback_addr(socket).map(|addr| addr.ip());
    }
    ensure_loopback(token)
}

/// Parses `ws.port`: the first token must be a decimal port in `1..=65535`.
/// Surrounding whitespace and anything after the first token are ignored.
pub fn parse_ws_port(contents: &str) -> Result<u16, SoloistError> {
    let invalid = |reason: String| SoloistError::InvalidEndpoint {
        file: WS_PORT_FILE,
        reason,
    };
    let token = first_token(contents).ok_or_else(|| invalid("file is empty".to_string()))?;
    match token.parse::<u16>() {
        Ok(0) => Err(invalid("port 0 is not connectable".to_string())),
        Ok(port) => Ok(port),
        Err(_) => Err(invalid(format!(
            "{:?} is not a port number",
            truncate(token, 32)
        ))),
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn endpoint_from(
    addr: Option<String>,
    port: Option<String>,
) -> Result<Option<SocketAddr>, SoloistError> {
    let (Some(addr), Some(port)) = (addr, port) else {
        return Ok(None);
    };
    // A file caught mid-write looks empty; treat that as "not there yet".
    if first_token(&addr).is_none() || first_token(&port).is_none() {
        return Ok(None);
    }
    Ok(Some(SocketAddr::new(
        parse_ws_addr(&addr)?,
        parse_ws_port(&port)?,
    )))
}

fn io_error(path: &Path, source: std::io::Error) -> SoloistError {
    SoloistError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// Reads `ws.addr` + `ws.port` from `data_dir` (blocking file I/O).
///
/// `Ok(None)` when either file is missing or still empty. No connection is
/// attempted; the result has already passed the loopback guard.
pub fn read_endpoint(data_dir: &Path) -> Result<Option<SocketAddr>, SoloistError> {
    let read = |name: &str| -> Result<Option<String>, SoloistError> {
        let path = data_dir.join(name);
        match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_error(&path, e)),
        }
    };
    endpoint_from(read(WS_ADDR_FILE)?, read(WS_PORT_FILE)?)
}

/// Async variant of [`read_endpoint`] that keeps file I/O off the runtime threads.
pub async fn read_endpoint_async(data_dir: &Path) -> Result<Option<SocketAddr>, SoloistError> {
    async fn read(data_dir: &Path, name: &str) -> Result<Option<String>, SoloistError> {
        let path = data_dir.join(name);
        match tokio::fs::read(&path).await {
            Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_error(&path, e)),
        }
    }
    endpoint_from(
        read(data_dir, WS_ADDR_FILE).await?,
        read(data_dir, WS_PORT_FILE).await?,
    )
}

/// True if something accepts TCP connections on `addr` within `timeout`.
/// Never dials a non-loopback address.
pub async fn probe(addr: SocketAddr, timeout: Duration) -> bool {
    if ensure_loopback_addr(addr).is_err() {
        return false;
    }
    matches!(
        tokio::time::timeout(timeout, TcpStream::connect(addr)).await,
        Ok(Ok(_))
    )
}

/// Finds a running Soloist daemon: reads the endpoint files and TCP-probes the
/// address. `Ok(None)` when no live daemon is advertised (files missing, or
/// stale files nobody listens behind).
pub async fn discover(data_dir: &Path) -> Result<Option<SocketAddr>, SoloistError> {
    discover_with_timeout(data_dir, DEFAULT_PROBE_TIMEOUT).await
}

/// [`discover`] with an explicit TCP probe timeout.
pub async fn discover_with_timeout(
    data_dir: &Path,
    probe_timeout: Duration,
) -> Result<Option<SocketAddr>, SoloistError> {
    match read_endpoint_async(data_dir).await? {
        Some(addr) if probe(addr, probe_timeout).await => Ok(Some(addr)),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_guard_accepts_only_literal_loopback() {
        assert_eq!(
            ensure_loopback("127.0.0.1").unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        );
        assert_eq!(
            ensure_loopback("::1").unwrap(),
            IpAddr::V6(Ipv6Addr::LOCALHOST)
        );
        assert_eq!(
            ensure_loopback("[::1]").unwrap(),
            IpAddr::V6(Ipv6Addr::LOCALHOST)
        );
        assert_eq!(
            ensure_loopback(" 127.0.0.1\n").unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        );
        for bad in [
            "0.0.0.0",
            "192.168.1.10",
            "10.0.0.1",
            "127.0.0.2",
            "localhost",
            "example.com",
            "::",
            "::ffff:127.0.0.1",
            "fe80::1",
            "",
            "127.0.0.1.evil.example",
        ] {
            assert!(
                matches!(ensure_loopback(bad), Err(SoloistError::NonLoopback(_))),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn loopback_guard_on_socket_addrs() {
        assert!(ensure_loopback_addr("127.0.0.1:1234".parse().unwrap()).is_ok());
        assert!(ensure_loopback_addr("[::1]:1234".parse().unwrap()).is_ok());
        assert!(ensure_loopback_addr("0.0.0.0:1234".parse().unwrap()).is_err());
        assert!(ensure_loopback_addr("192.168.0.4:1234".parse().unwrap()).is_err());
    }

    #[test]
    fn ws_addr_parsing() {
        let v4 = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let v6 = IpAddr::V6(Ipv6Addr::LOCALHOST);
        assert_eq!(parse_ws_addr("127.0.0.1").unwrap(), v4);
        assert_eq!(parse_ws_addr("127.0.0.1\n").unwrap(), v4);
        assert_eq!(parse_ws_addr("  127.0.0.1 \r\n\0").unwrap(), v4);
        assert_eq!(parse_ws_addr("127.0.0.1 trailing garbage").unwrap(), v4);
        assert_eq!(parse_ws_addr("127.0.0.1:52403\n").unwrap(), v4);
        assert_eq!(parse_ws_addr("::1\n").unwrap(), v6);
        assert_eq!(parse_ws_addr("[::1]:52403").unwrap(), v6);
        assert!(matches!(
            parse_ws_addr(""),
            Err(SoloistError::InvalidEndpoint {
                file: WS_ADDR_FILE,
                ..
            })
        ));
        assert!(matches!(
            parse_ws_addr(" \n"),
            Err(SoloistError::InvalidEndpoint { .. })
        ));
        for bad in [
            "0.0.0.0",
            "192.168.1.5\n",
            "localhost",
            "0.0.0.0:80",
            "garbage",
        ] {
            assert!(
                matches!(parse_ws_addr(bad), Err(SoloistError::NonLoopback(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn ws_port_parsing() {
        assert_eq!(parse_ws_port("52403").unwrap(), 52403);
        assert_eq!(parse_ws_port("52403\n").unwrap(), 52403);
        assert_eq!(parse_ws_port(" \t52403 \r\n").unwrap(), 52403);
        assert_eq!(parse_ws_port("52403\0\0").unwrap(), 52403);
        assert_eq!(
            parse_ws_port("52403\nleftover from an older write").unwrap(),
            52403
        );
        for bad in [
            "", "  \n", "0", "65536", "-1", "abc", "52403abc", "5 2", "0x1f", "+80x",
        ] {
            let result = parse_ws_port(bad);
            if bad == "5 2" {
                // Only the first token counts.
                assert_eq!(result.unwrap(), 5);
            } else {
                assert!(
                    matches!(
                        result,
                        Err(SoloistError::InvalidEndpoint {
                            file: WS_PORT_FILE,
                            ..
                        })
                    ),
                    "{bad:?} must be rejected"
                );
            }
        }
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sp-soloist-disc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn read_endpoint_from_files() {
        let dir = temp_dir("read");
        assert_eq!(read_endpoint(&dir).unwrap(), None);
        std::fs::write(dir.join(WS_PORT_FILE), "52403").unwrap();
        assert_eq!(read_endpoint(&dir).unwrap(), None, "ws.addr still missing");
        std::fs::write(dir.join(WS_ADDR_FILE), "").unwrap();
        assert_eq!(read_endpoint(&dir).unwrap(), None, "ws.addr mid-write");
        std::fs::write(dir.join(WS_ADDR_FILE), "127.0.0.1").unwrap();
        assert_eq!(
            read_endpoint(&dir).unwrap(),
            Some("127.0.0.1:52403".parse().unwrap())
        );
        std::fs::write(dir.join(WS_ADDR_FILE), "::1\n").unwrap();
        assert_eq!(
            read_endpoint(&dir).unwrap(),
            Some("[::1]:52403".parse().unwrap())
        );
        std::fs::write(dir.join(WS_ADDR_FILE), "0.0.0.0\n").unwrap();
        assert!(matches!(
            read_endpoint(&dir),
            Err(SoloistError::NonLoopback(_))
        ));
        std::fs::write(dir.join(WS_ADDR_FILE), "127.0.0.1").unwrap();
        std::fs::write(dir.join(WS_PORT_FILE), "nope").unwrap();
        assert!(matches!(
            read_endpoint(&dir),
            Err(SoloistError::InvalidEndpoint { .. })
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn discover_probes_the_advertised_port() {
        let dir = temp_dir("probe");
        assert_eq!(discover(&dir).await.unwrap(), None);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        std::fs::write(dir.join(WS_ADDR_FILE), "127.0.0.1\n").unwrap();
        std::fs::write(dir.join(WS_PORT_FILE), format!("{}\n", addr.port())).unwrap();
        assert_eq!(discover(&dir).await.unwrap(), Some(addr));
        assert_eq!(read_endpoint_async(&dir).await.unwrap(), Some(addr));

        // Stale files: nobody listens any more.
        drop(listener);
        assert_eq!(
            discover_with_timeout(&dir, Duration::from_millis(200))
                .await
                .unwrap(),
            None
        );

        std::fs::write(dir.join(WS_ADDR_FILE), "192.168.1.2").unwrap();
        assert!(matches!(
            discover(&dir).await,
            Err(SoloistError::NonLoopback(_))
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn probe_never_dials_non_loopback() {
        assert!(!probe("192.0.2.1:9".parse().unwrap(), Duration::from_secs(5)).await);
    }
}
