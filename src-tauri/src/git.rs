//! The only place refrail spawns git.
//!
//! Every call runs without prompts (background work must never pop a credential
//! dialog) and without a console window on Windows. Callers must keep to the
//! refs-only invariant in CLAUDE.md: nothing here may write a working tree.

use std::path::Path;
use std::process::{Command, Output};

use serde::Serialize;

/// Oldest git that has `git replay`, which the rebase operations rely on.
const REPLAY_MIN: (u32, u32) = (2, 44);

/// Runs `git <args>` in `cwd` (or the current directory) and returns its raw output.
pub fn run(cwd: Option<&Path>, args: &[&str]) -> Result<Output, String> {
    let mut cmd = Command::new("git");
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("LC_ALL", "C");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.output().map_err(|e| format!("cannot run git: {e}"))
}

#[derive(Debug, Serialize)]
pub struct GitInfo {
    /// Version as git prints it, e.g. `2.56.1.windows.1`.
    pub version: String,
    pub major: u32,
    pub minor: u32,
    /// Whether the replay-based operations (rebase onto dev) are available.
    pub replay_supported: bool,
}

pub fn info() -> Result<GitInfo, String> {
    let out = run(None, &["--version"])?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    parse_version(&text).ok_or_else(|| format!("unexpected `git --version` output: {text}"))
}

fn parse_version(text: &str) -> Option<GitInfo> {
    let version = text.strip_prefix("git version ")?;
    let mut parts = version.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next()?.parse().ok()?;
    Some(GitInfo {
        version: version.to_string(),
        major,
        minor,
        replay_supported: (major, minor) >= REPLAY_MIN,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_git_for_windows() {
        let info = parse_version("git version 2.56.1.windows.1").unwrap();
        assert_eq!((info.major, info.minor), (2, 56));
        assert_eq!(info.version, "2.56.1.windows.1");
        assert!(info.replay_supported);
    }

    #[test]
    fn parses_apple_git_and_flags_old_versions() {
        let info = parse_version("git version 2.39.5 (Apple Git-154)").unwrap();
        assert_eq!((info.major, info.minor), (2, 39));
        assert!(!info.replay_supported);
    }

    #[test]
    fn rejects_unexpected_output() {
        assert!(parse_version("not git").is_none());
        assert!(parse_version("git version x.y").is_none());
    }

    #[test]
    fn runs_the_installed_git() {
        let info = info().expect("git must be on PATH to build refrail");
        assert!(info.major >= 2);
    }
}
