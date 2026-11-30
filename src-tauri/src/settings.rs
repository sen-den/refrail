//! Settings. Phase 1 hard-codes them; a settings screen and a file come later.

use std::path::PathBuf;

use crate::discovery::ScanOptions;
use crate::graph::LayoutOptions;

pub struct Settings {
    /// Folders scanned for repos. `REFRAIL_ROOTS` (a PATH-style list) overrides the default:
    /// `C:\dev` on Windows, `~/dev` elsewhere.
    pub roots: Vec<PathBuf>,
    pub scan: ScanOptions,
    pub layout: LayoutOptions,
}

impl Settings {
    pub fn load() -> Settings {
        Settings {
            roots: roots(),
            scan: ScanOptions::default(),
            layout: LayoutOptions::default(),
        }
    }
}

fn roots() -> Vec<PathBuf> {
    if let Some(list) = std::env::var_os("REFRAIL_ROOTS") {
        let roots: Vec<PathBuf> = std::env::split_paths(&list)
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
        if !roots.is_empty() {
            return roots;
        }
    }
    if cfg!(windows) {
        vec![PathBuf::from(r"C:\dev")]
    } else {
        std::env::var_os("HOME")
            .map(|home| vec![PathBuf::from(home).join("dev")])
            .unwrap_or_default()
    }
}
