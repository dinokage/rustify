//! Soloist binary and data-directory resolution.
//!
//! The `*_with` functions are pure: the environment, target OS and the
//! "is this an executable file" check are passed in, so the resolution order
//! is unit-testable. The thin wrappers read the real process environment.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::error::SoloistError;

/// Environment variable overriding binary lookup.
pub const SOLOIST_BIN_ENV: &str = "SOLOIST_BIN";

/// Target platform family, as far as Soloist's default paths are concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    MacOs,
    Windows,
}

impl Os {
    /// The platform this crate was compiled for (non-macOS Unixes count as Linux).
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    fn binary_name(self) -> &'static str {
        match self {
            Self::Windows => "soloist.exe",
            Self::Linux | Self::MacOs => "soloist",
        }
    }
}

/// The environment variables path resolution depends on. Empty values count as unset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathEnv {
    /// `SOLOIST_BIN`
    pub soloist_bin: Option<OsString>,
    /// `PATH`
    pub path: Option<OsString>,
    /// `HOME` (`USERPROFILE` on Windows)
    pub home: Option<PathBuf>,
    /// `STATE_DIRECTORY` (set by systemd units with `StateDirectory=`)
    pub state_directory: Option<OsString>,
    /// `XDG_DATA_HOME`
    pub xdg_data_home: Option<OsString>,
    /// `LOCALAPPDATA`
    pub local_app_data: Option<OsString>,
}

impl PathEnv {
    /// Snapshot of the real process environment.
    pub fn from_process() -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        let home = if cfg!(windows) {
            var("USERPROFILE").or_else(|| var("HOME"))
        } else {
            var("HOME")
        };
        Self {
            soloist_bin: var(SOLOIST_BIN_ENV),
            path: var("PATH"),
            home: home.map(PathBuf::from),
            state_directory: var("STATE_DIRECTORY"),
            xdg_data_home: var("XDG_DATA_HOME"),
            local_app_data: var("LOCALAPPDATA"),
        }
    }
}

fn non_empty(value: &Option<OsString>) -> Option<&OsString> {
    value.as_ref().filter(|v| !v.is_empty())
}

/// Resolution order: explicit `override_path` → `SOLOIST_BIN` → each `PATH`
/// entry → `$HOME/.local/bin/soloist` → `/usr/local/bin/soloist`.
///
/// An explicit override or `SOLOIST_BIN` is authoritative: if it does not
/// point at an executable, nothing else is tried (a typo must not silently
/// launch a different binary).
pub fn resolve_binary_with(
    override_path: Option<&Path>,
    env: &PathEnv,
    os: Os,
    is_executable: &dyn Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if let Some(path) = override_path {
        return is_executable(path).then(|| path.to_path_buf());
    }
    if let Some(bin) = non_empty(&env.soloist_bin) {
        let path = PathBuf::from(bin);
        return is_executable(&path).then_some(path);
    }
    let name = os.binary_name();
    if let Some(path_var) = non_empty(&env.path) {
        for dir in std::env::split_paths(path_var) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let candidate = dir.join(name);
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    let mut fallbacks = Vec::new();
    if let Some(home) = &env.home {
        fallbacks.push(home.join(".local").join("bin").join(name));
    }
    if os != Os::Windows {
        fallbacks.push(PathBuf::from("/usr/local/bin").join(name));
    }
    fallbacks
        .into_iter()
        .find(|candidate| is_executable(candidate))
}

/// Soloist's default data directory (where it writes `ws.addr` / `ws.port`):
/// - Linux: `$STATE_DIRECTORY`, else `$XDG_DATA_HOME/soloist`, else `~/.local/share/soloist`
/// - macOS: `~/Library/Application Support/soloist`
/// - Windows: `%LOCALAPPDATA%\\soloist\\data`
pub fn data_dir_with(env: &PathEnv, os: Os) -> Option<PathBuf> {
    match os {
        Os::Linux => {
            if let Some(state) = non_empty(&env.state_directory) {
                // systemd may pass several colon-separated directories; the first is ours.
                if let Some(first) =
                    std::env::split_paths(state).find(|p| !p.as_os_str().is_empty())
                {
                    return Some(first);
                }
            }
            if let Some(xdg) = non_empty(&env.xdg_data_home) {
                return Some(PathBuf::from(xdg).join("soloist"));
            }
            env.home
                .as_ref()
                .map(|home| home.join(".local").join("share").join("soloist"))
        }
        Os::MacOs => env.home.as_ref().map(|home| {
            home.join("Library")
                .join("Application Support")
                .join("soloist")
        }),
        Os::Windows => non_empty(&env.local_app_data)
            .map(|base| PathBuf::from(base).join("soloist").join("data")),
    }
}

/// True for a regular file that (on Unix) has an execute bit set.
///
/// Touches the filesystem; call it off the async runtime.
pub fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Resolves the `soloist` executable using the real environment and filesystem.
///
/// Touches the filesystem; call it off the async runtime.
pub fn resolve_binary(override_path: Option<&Path>) -> Result<PathBuf, SoloistError> {
    resolve_binary_with(
        override_path,
        &PathEnv::from_process(),
        Os::current(),
        &is_executable_file,
    )
    .ok_or(SoloistError::BinaryNotFound)
}

/// Soloist's default data directory for the current platform and environment.
pub fn default_data_dir() -> Result<PathBuf, SoloistError> {
    data_dir_with(&PathEnv::from_process(), Os::current()).ok_or(SoloistError::NoDataDir)
}

/// `override_dir` if given, else [`default_data_dir`].
pub fn resolve_data_dir(override_dir: Option<&Path>) -> Result<PathBuf, SoloistError> {
    match override_dir {
        Some(dir) => Ok(dir.to_path_buf()),
        None => default_data_dir(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> PathEnv {
        PathEnv {
            soloist_bin: None,
            path: Some(std::env::join_paths(["/opt/a", "/opt/b"]).unwrap()),
            home: Some(PathBuf::from("/home/u")),
            ..Default::default()
        }
    }

    fn only(existing: &'static [&'static str]) -> impl Fn(&Path) -> bool {
        move |p: &Path| existing.iter().any(|e| Path::new(e) == p)
    }

    const ALL: &[&str] = &[
        "/custom/soloist",
        "/env/soloist",
        "/opt/a/soloist",
        "/opt/b/soloist",
        "/home/u/.local/bin/soloist",
        "/usr/local/bin/soloist",
    ];

    #[test]
    fn binary_resolution_order() {
        let mut e = env();
        e.soloist_bin = Some("/env/soloist".into());
        let resolve = |over: Option<&str>, e: &PathEnv, existing: &'static [&'static str]| {
            resolve_binary_with(over.map(Path::new), e, Os::Linux, &only(existing))
        };
        // 1. explicit override beats everything
        assert_eq!(
            resolve(Some("/custom/soloist"), &e, ALL),
            Some("/custom/soloist".into())
        );
        // 2. SOLOIST_BIN
        assert_eq!(resolve(None, &e, ALL), Some("/env/soloist".into()));
        // 3. PATH, in order
        let e = env();
        assert_eq!(resolve(None, &e, ALL), Some("/opt/a/soloist".into()));
        assert_eq!(resolve(None, &e, &ALL[3..]), Some("/opt/b/soloist".into()));
        // 4. ~/.local/bin, then /usr/local/bin
        assert_eq!(
            resolve(None, &e, &ALL[4..]),
            Some("/home/u/.local/bin/soloist".into())
        );
        assert_eq!(
            resolve(None, &e, &ALL[5..]),
            Some("/usr/local/bin/soloist".into())
        );
        assert_eq!(resolve(None, &e, &[]), None);
    }

    #[test]
    fn overrides_are_authoritative() {
        let mut e = env();
        // A missing explicit override never falls through to PATH.
        assert_eq!(
            resolve_binary_with(Some(Path::new("/nope")), &e, Os::Linux, &only(ALL)),
            None
        );
        e.soloist_bin = Some("/also/nope".into());
        assert_eq!(resolve_binary_with(None, &e, Os::Linux, &only(ALL)), None);
        // An empty SOLOIST_BIN counts as unset.
        e.soloist_bin = Some("".into());
        assert_eq!(
            resolve_binary_with(None, &e, Os::Linux, &only(ALL)),
            Some("/opt/a/soloist".into())
        );
    }

    #[test]
    fn stripped_gui_path_uses_fallbacks() {
        let e = PathEnv {
            home: Some("/home/u".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_binary_with(None, &e, Os::MacOs, &only(ALL)),
            Some("/home/u/.local/bin/soloist".into())
        );
        let no_home = PathEnv::default();
        assert_eq!(
            resolve_binary_with(None, &no_home, Os::MacOs, &only(ALL)),
            Some("/usr/local/bin/soloist".into())
        );
    }

    #[test]
    fn windows_uses_exe_name_and_no_unix_fallback() {
        let e = PathEnv {
            path: Some("/opt/a".into()),
            home: Some("/home/u".into()),
            ..Default::default()
        };
        let exists = |p: &Path| p == Path::new("/opt/a").join("soloist.exe");
        assert_eq!(
            resolve_binary_with(None, &e, Os::Windows, &exists),
            Some(Path::new("/opt/a").join("soloist.exe"))
        );
        let unix_only = |p: &Path| {
            p == Path::new("/usr/local/bin/soloist.exe") || p == Path::new("/usr/local/bin/soloist")
        };
        assert_eq!(resolve_binary_with(None, &e, Os::Windows, &unix_only), None);
    }

    #[test]
    fn data_dir_per_os() {
        let home = PathEnv {
            home: Some("/home/u".into()),
            ..Default::default()
        };
        assert_eq!(
            data_dir_with(&home, Os::MacOs),
            Some(PathBuf::from("/home/u/Library/Application Support/soloist"))
        );
        assert_eq!(
            data_dir_with(&home, Os::Linux),
            Some(PathBuf::from("/home/u/.local/share/soloist"))
        );
        assert_eq!(data_dir_with(&home, Os::Windows), None);

        let xdg = PathEnv {
            xdg_data_home: Some("/xdg".into()),
            ..home.clone()
        };
        assert_eq!(
            data_dir_with(&xdg, Os::Linux),
            Some(PathBuf::from("/xdg/soloist"))
        );
        // XDG is a Linux concept only.
        assert_eq!(
            data_dir_with(&xdg, Os::MacOs),
            Some(PathBuf::from("/home/u/Library/Application Support/soloist"))
        );

        let state = PathEnv {
            state_directory: Some(
                std::env::join_paths(["/var/lib/soloist", "/var/lib/other"]).unwrap(),
            ),
            ..xdg.clone()
        };
        assert_eq!(
            data_dir_with(&state, Os::Linux),
            Some(PathBuf::from("/var/lib/soloist"))
        );

        let win = PathEnv {
            local_app_data: Some("C:/Users/u/AppData/Local".into()),
            ..Default::default()
        };
        assert_eq!(
            data_dir_with(&win, Os::Windows),
            Some(
                Path::new("C:/Users/u/AppData/Local")
                    .join("soloist")
                    .join("data")
            )
        );
        assert_eq!(data_dir_with(&PathEnv::default(), Os::Linux), None);
        assert_eq!(data_dir_with(&PathEnv::default(), Os::MacOs), None);
    }

    #[test]
    fn resolve_data_dir_prefers_override() {
        assert_eq!(
            resolve_data_dir(Some(Path::new("/x/y"))).unwrap(),
            PathBuf::from("/x/y")
        );
    }

    #[cfg(unix)]
    #[test]
    fn executable_check_requires_file_with_exec_bit() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("sp-soloist-paths-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("soloist");
        std::fs::write(&file, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!is_executable_file(&file));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(is_executable_file(&file));
        assert!(!is_executable_file(&dir), "directories are not binaries");
        assert!(!is_executable_file(&dir.join("missing")));
        assert_eq!(
            resolve_binary_with(
                Some(&file),
                &PathEnv::default(),
                Os::current(),
                &is_executable_file
            ),
            Some(file)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
