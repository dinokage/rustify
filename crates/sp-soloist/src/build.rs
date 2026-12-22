//! Reading the Soloist build date, from which its expiry follows.
//!
//! `soloist --version` prints e.g.
//! `soloist 2.1.1.4 build 1797897691 (20261222) (gf827bc67b2) (macos/aarch64)`;
//! the number after `build` is the build time in Unix seconds, and a build
//! stops working 90 days later (exit code 10).

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

/// How long a Soloist build works after it was made.
pub const BUILD_LIFETIME: Duration = Duration::from_secs(90 * 24 * 60 * 60);

/// Extracts the build time (Unix seconds) from `soloist --version` output.
pub fn parse_build_timestamp(version_output: &str) -> Option<u64> {
    let mut words = version_output.split_ascii_whitespace();
    words.find(|word| *word == "build")?;
    // Plausibility window: 2020-01-01 .. 2100-01-01.
    words
        .next()?
        .parse::<u64>()
        .ok()
        .filter(|secs| (1_577_836_800..4_102_444_800).contains(secs))
}

/// Expiry time (Unix ms) implied by `soloist --version` output.
pub fn expiry_from_version(version_output: &str) -> Option<u64> {
    let built = parse_build_timestamp(version_output)?;
    Some(
        built
            .saturating_add(BUILD_LIFETIME.as_secs())
            .saturating_mul(1000),
    )
}

/// Runs `<binary> --version` and returns the build's expiry time (Unix ms).
/// `None` if the binary cannot be run, is too slow, or prints something else.
pub async fn build_expiry_ms(binary: &Path, timeout: Duration) -> Option<u64> {
    let run = Command::new(binary)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(timeout, run).await.ok()?.ok()?;
    expiry_from_version(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str =
        "soloist 2.1.1.4 build 1797897691 (20261222) (gf827bc67b2) (macos/aarch64)\n";

    #[test]
    fn parses_the_real_version_line() {
        assert_eq!(parse_build_timestamp(LINE), Some(1_797_897_691));
        assert_eq!(
            expiry_from_version(LINE),
            Some((1_797_897_691 + 90 * 86_400) * 1000)
        );
    }

    #[test]
    fn rejects_other_output() {
        for text in [
            "",
            "soloist 2.1",
            "build",
            "build soon",
            "build 12",
            "x build 99999999999",
        ] {
            assert_eq!(parse_build_timestamp(text), None, "{text:?}");
        }
    }
}
