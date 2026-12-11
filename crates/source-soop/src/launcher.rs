//! Finding and starting the SOOP launcher (`SOOPLiveLauncher.exe`).
//!
//! The launcher listens on [`PACKAGE_PORT`](crate::grid::PACKAGE_PORT) and
//! starts the Grid agent on request. It normally runs from Windows startup,
//! but when it is not running crewcam finds the install and starts it.
//!
//! Lookup order:
//! 1. `CREWCAM_SOOP_LAUNCHER` (full path to the exe)
//! 2. the startup entry `HKCU\…\Run\SOOPLiveLauncher`
//! 3. the uninstall entry `…\Uninstall\SOOP` (`DisplayIcon` / `UninstallString`)
//! 4. the `sooplive://` protocol handler
//! 5. `%LOCALAPPDATA%\SOOP`, `%ProgramFiles%\SOOP`, `%ProgramFiles(x86)%\SOOP`

use crate::grid::{GridError, PACKAGE_PORT};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const LAUNCHER_EXE: &str = "SOOPLiveLauncher.exe";

/// Where SOOP's installer page is, for "not installed" messages.
pub const INSTALL_URL: &str = "https://www.sooplive.co.kr";

/// Pulls the executable path out of a registry command line such as
/// `"C:\…\SOOPLiveLauncher.exe" "%1"`, `C:\…\Uninstall.exe` or
/// `C:\…\SOOPLiveLauncher.exe,0` (icon reference).
pub fn command_exe(command: &str) -> Option<PathBuf> {
    let s = command.trim();
    let raw = if let Some(rest) = s.strip_prefix('"') {
        &rest[..rest.find('"')?]
    } else {
        // Unquoted: the path runs up to ".exe".
        let end = s.to_ascii_lowercase().find(".exe")? + 4;
        &s[..end]
    };
    let raw = raw.split(',').next()?.trim();
    (!raw.is_empty()).then(|| PathBuf::from(raw))
}

/// The launcher next to `exe` (any file of the SOOP install).
fn sibling_launcher(exe: &Path) -> PathBuf {
    if exe
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case(LAUNCHER_EXE))
    {
        exe.to_path_buf()
    } else {
        exe.with_file_name(LAUNCHER_EXE)
    }
}

/// Candidate launcher paths in lookup order (may not exist).
fn candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(p) = std::env::var_os("CREWCAM_SOOP_LAUNCHER") {
        out.push(PathBuf::from(p));
    }
    #[cfg(windows)]
    out.extend(registry_candidates());
    for (var, sub) in [
        ("LOCALAPPDATA", "SOOP"),
        ("ProgramFiles", "SOOP"),
        ("ProgramFiles(x86)", "SOOP"),
    ] {
        if let Some(base) = std::env::var_os(var) {
            out.push(PathBuf::from(base).join(sub).join(LAUNCHER_EXE));
        }
    }
    out
}

#[cfg(windows)]
fn registry_candidates() -> Vec<PathBuf> {
    use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};
    let read = |root: &Key, path: &str, name: &str| -> Option<String> {
        root.open(path).ok()?.get_string(name).ok()
    };
    let mut out = Vec::new();
    let mut push = |cmd: Option<String>| {
        if let Some(exe) = cmd.as_deref().and_then(command_exe) {
            out.push(sibling_launcher(&exe));
        }
    };
    push(read(
        CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Run",
        "SOOPLiveLauncher",
    ));
    for root in [CURRENT_USER, LOCAL_MACHINE] {
        for base in [
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\SOOP",
            r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\SOOP",
        ] {
            push(read(root, base, "DisplayIcon"));
            push(read(root, base, "UninstallString"));
        }
    }
    push(read(
        CURRENT_USER,
        r"Software\Classes\sooplive\shell\open\command",
        "",
    ));
    out
}

/// Path of the installed launcher, if any.
pub fn find_launcher() -> Option<PathBuf> {
    candidates().into_iter().find(|p| p.is_file())
}

/// Whether something is listening on the launcher port.
pub fn launcher_listening() -> bool {
    TcpStream::connect_timeout(
        &([127, 0, 0, 1], PACKAGE_PORT).into(),
        Duration::from_millis(300),
    )
    .is_ok()
}

/// How [`ensure_launcher`] got the launcher going.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LauncherState {
    AlreadyRunning,
    Started(PathBuf),
}

/// Makes sure the launcher is listening, starting it if needed, and waits up
/// to `timeout` for it to come up.
pub fn ensure_launcher(timeout: Duration) -> Result<LauncherState, GridError> {
    if launcher_listening() {
        return Ok(LauncherState::AlreadyRunning);
    }
    let exe = find_launcher().ok_or(GridError::NotInstalled)?;
    std::process::Command::new(&exe)
        .current_dir(exe.parent().unwrap_or(Path::new(".")))
        .spawn()
        .map_err(|e| GridError::LauncherUnavailable(format!("{}: {e}", exe.display())))?;
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(250));
        if launcher_listening() {
            return Ok(LauncherState::Started(exe));
        }
    }
    Err(GridError::LauncherUnavailable(format!(
        "{}를 실행했지만 응답이 없어요",
        exe.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_registry_command_lines() {
        let p = |s: &str| command_exe(s).map(|p| p.to_string_lossy().into_owned());
        assert_eq!(
            p(r#""C:\Users\a\AppData\Local\SOOP\SOOPLiveLauncher.exe" "%1""#).as_deref(),
            Some(r"C:\Users\a\AppData\Local\SOOP\SOOPLiveLauncher.exe")
        );
        assert_eq!(
            p(r"C:\Program Files\SOOP\Uninstall.exe /S").as_deref(),
            Some(r"C:\Program Files\SOOP\Uninstall.exe")
        );
        assert_eq!(
            p(r"C:\SOOP\SOOPLiveLauncher.exe,0").as_deref(),
            Some(r"C:\SOOP\SOOPLiveLauncher.exe")
        );
        assert_eq!(p(""), None);
        assert_eq!(p(r#""unterminated"#), None);
    }

    #[test]
    #[cfg(windows)]
    fn maps_install_files_to_the_launcher() {
        assert_eq!(
            sibling_launcher(Path::new(r"C:\SOOP\Uninstall.exe")),
            PathBuf::from(r"C:\SOOP\SOOPLiveLauncher.exe")
        );
        assert_eq!(
            sibling_launcher(Path::new(r"C:\SOOP\soopliveLauncher.EXE")),
            PathBuf::from(r"C:\SOOP\soopliveLauncher.EXE")
        );
    }
}
