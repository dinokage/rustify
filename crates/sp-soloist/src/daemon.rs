//! Stopping a daemon that was left running on purpose.
//!
//! Soloist writes its process id to `<data_dir>/soloist.pid` and has no
//! shutdown command on its WebSocket, so stopping means signalling that pid.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::error::SoloistError;

/// File in the Soloist data directory holding the daemon's process id.
pub const PID_FILE: &str = "soloist.pid";

/// What [`stop_daemon`] found and did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopOutcome {
    /// No pid file, or the recorded process is gone or is not Soloist.
    NotRunning,
    /// The daemon was asked to terminate and exited.
    Stopped { pid: u32 },
}

/// Parses the contents of `soloist.pid`.
pub fn parse_pid(contents: &str) -> Option<u32> {
    contents.trim().parse::<u32>().ok().filter(|pid| *pid > 1)
}

/// Reads the daemon's pid from `<data_dir>/soloist.pid`, if present and valid.
pub async fn read_pid(data_dir: &Path) -> Result<Option<u32>, SoloistError> {
    let path = data_dir.join(PID_FILE);
    match tokio::fs::read_to_string(&path).await {
        Ok(text) => Ok(parse_pid(&text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(SoloistError::Io { path, source }),
    }
}

/// Asks the Soloist daemon of `data_dir` to terminate and waits up to
/// `timeout` for it to exit.
///
/// The pid is only signalled if that process is alive **and** its command
/// line names `soloist`, so a stale pid file can not hit an unrelated process.
pub async fn stop_daemon(data_dir: &Path, timeout: Duration) -> Result<StopOutcome, SoloistError> {
    let Some(pid) = read_pid(data_dir).await? else {
        return Ok(StopOutcome::NotRunning);
    };
    if !is_soloist(pid).await? {
        return Ok(StopOutcome::NotRunning);
    }
    terminate(pid).await?;
    let deadline = tokio::time::Instant::now() + timeout;
    while is_soloist(pid).await? {
        if tokio::time::Instant::now() >= deadline {
            return Err(SoloistError::Timeout("waiting for soloist to exit"));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(StopOutcome::Stopped { pid })
}

async fn run(program: &str, args: &[&str]) -> Result<(bool, String), SoloistError> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| SoloistError::Stop(format!("{program}: {e}")))?;
    Ok((
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
    ))
}

/// Whether `pid` is a live process whose command line names `soloist`.
#[cfg(unix)]
async fn is_soloist(pid: u32) -> Result<bool, SoloistError> {
    let pid = pid.to_string();
    let (ok, stdout) = run("ps", &["-p", &pid, "-o", "stat=,command="]).await?;
    let line = stdout.trim();
    // A zombie has already exited; it only awaits reaping by its parent.
    Ok(ok && !line.starts_with('Z') && line.contains("soloist"))
}

#[cfg(unix)]
async fn terminate(pid: u32) -> Result<(), SoloistError> {
    let pid = pid.to_string();
    let (ok, _) = run("kill", &["-TERM", &pid]).await?;
    if ok {
        Ok(())
    } else {
        Err(SoloistError::Stop(format!(
            "could not signal process {pid}"
        )))
    }
}

#[cfg(windows)]
async fn is_soloist(pid: u32) -> Result<bool, SoloistError> {
    let filter = format!("PID eq {pid}");
    let (ok, stdout) = run("tasklist", &["/FI", &filter, "/FO", "CSV", "/NH"]).await?;
    Ok(ok && stdout.to_ascii_lowercase().contains("soloist"))
}

#[cfg(windows)]
async fn terminate(pid: u32) -> Result<(), SoloistError> {
    let pid = pid.to_string();
    let (ok, _) = run("taskkill", &["/PID", &pid]).await?;
    if ok {
        Ok(())
    } else {
        Err(SoloistError::Stop(format!(
            "could not terminate process {pid}"
        )))
    }
}

#[cfg(not(any(unix, windows)))]
async fn is_soloist(_pid: u32) -> Result<bool, SoloistError> {
    Ok(false)
}

#[cfg(not(any(unix, windows)))]
async fn terminate(_pid: u32) -> Result<(), SoloistError> {
    Err(SoloistError::Stop("unsupported platform".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pid_parsing() {
        assert_eq!(parse_pid("22195\n"), Some(22195));
        assert_eq!(parse_pid(" 7 "), Some(7));
        assert_eq!(parse_pid("0"), None);
        assert_eq!(parse_pid("1"), None);
        assert_eq!(parse_pid("-4"), None);
        assert_eq!(parse_pid("abc"), None);
        assert_eq!(parse_pid(""), None);
    }
}
