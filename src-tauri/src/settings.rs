//! Settings. Mostly hard-coded; a few environment variables override them, and the root folders
//! can be set in the app (kept in the store).

use std::path::PathBuf;
use std::time::Duration;

use crate::discovery::ScanOptions;
use crate::graph::LayoutOptions;

/// How often the background fetch runs unless `REFRAIL_FETCH_MINUTES` says otherwise.
pub const FETCH_EVERY: Duration = Duration::from_secs(10 * 60);

/// The first background fetch waits this long after the repos are found, so the window opens
/// and the log loads before 24 fetches start.
pub const FIRST_FETCH_AFTER: Duration = Duration::from_secs(10);

pub struct Settings {
    /// Folders scanned for repos: `REFRAIL_ROOTS` (a PATH-style list), else the default
    /// (`C:\dev` on Windows, `~/dev` elsewhere). Folders saved in the app replace the default.
    pub roots: Vec<PathBuf>,
    /// `REFRAIL_ROOTS` set the roots: the app cannot change them.
    pub roots_from_env: bool,
    pub scan: ScanOptions,
    pub layout: LayoutOptions,
    /// How often every repo is fetched in the background; None turns it off.
    /// `REFRAIL_FETCH_MINUTES` overrides the 10 minutes (0 turns it off).
    pub fetch_every: Option<Duration>,
    /// Where the SQLite store lives: `REFRAIL_DATA`, or the app data directory when None.
    pub data_dir: Option<PathBuf>,
}

impl Settings {
    pub fn load() -> Settings {
        let env = roots_from_env();
        Settings {
            roots_from_env: env.is_some(),
            roots: env.unwrap_or_else(default_roots),
            scan: ScanOptions::default(),
            layout: LayoutOptions::default(),
            fetch_every: fetch_every(std::env::var("REFRAIL_FETCH_MINUTES").ok().as_deref()),
            data_dir: std::env::var_os("REFRAIL_DATA")
                .filter(|d| !d.is_empty())
                .map(PathBuf::from),
        }
    }
}

fn fetch_every(minutes: Option<&str>) -> Option<Duration> {
    match minutes.map(|m| m.trim().parse::<f64>()) {
        Some(Ok(m)) if m <= 0.0 => None,
        Some(Ok(m)) => Some(Duration::from_secs_f64(m * 60.0)),
        _ => Some(FETCH_EVERY),
    }
}

fn roots_from_env() -> Option<Vec<PathBuf>> {
    let list = std::env::var_os("REFRAIL_ROOTS")?;
    let roots: Vec<PathBuf> = std::env::split_paths(&list)
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    (!roots.is_empty()).then_some(roots)
}

/// `C:\dev` on Windows, `~/dev` elsewhere.
pub fn default_roots() -> Vec<PathBuf> {
    if cfg!(windows) {
        vec![PathBuf::from(r"C:\dev")]
    } else {
        std::env::var_os("HOME")
            .map(|home| vec![PathBuf::from(home).join("dev")])
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_fetch_period() {
        assert_eq!(fetch_every(None), Some(FETCH_EVERY));
        assert_eq!(fetch_every(Some("0")), None);
        assert_eq!(fetch_every(Some("2")), Some(Duration::from_secs(120)));
        assert_eq!(fetch_every(Some("0.5")), Some(Duration::from_secs(30)));
        assert_eq!(fetch_every(Some("soon")), Some(FETCH_EVERY));
    }
}
