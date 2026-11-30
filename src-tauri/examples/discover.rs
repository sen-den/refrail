//! Prints the repos and worktrees found under the given roots (or the configured ones).
//! Read only: rev-parse, worktree list and status with optional locks off.
//!
//! cargo run --release --manifest-path src-tauri/Cargo.toml --example discover -- C:\dev

use std::path::PathBuf;
use std::time::Instant;

use refrail_lib::discovery;
use refrail_lib::settings::Settings;

fn main() {
    let settings = Settings::load();
    let args: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();
    let roots = if args.is_empty() {
        settings.roots
    } else {
        args
    };
    let started = Instant::now();
    let quick = discovery::discover_quick(&roots, &settings.scan);
    let quick_elapsed = started.elapsed();
    let started = Instant::now();
    let repos = discovery::discover(&roots, &settings.scan);
    let elapsed = started.elapsed();
    assert_eq!(quick.len(), repos.len());
    for repo in &repos {
        let prefix = if repo.submodule_of.is_some() {
            "  ⊂ "
        } else {
            ""
        };
        match &repo.error {
            Some(e) => println!("{prefix}{}  !! {e}", repo.name),
            None => println!("{prefix}{}  [{}]", repo.name, repo.path),
        }
        for wt in &repo.worktrees {
            let branch = wt.branch.clone().unwrap_or_else(|| {
                format!(
                    "detached {}",
                    wt.head.as_deref().map_or("-", |h| &h[..h.len().min(7)])
                )
            });
            let dirty = match wt.dirty {
                Some(true) => " *",
                Some(false) => "",
                None => " ?",
            };
            let flags = format!(
                "{}{}{}",
                if wt.main { "" } else { "  wt" },
                if wt.external { " external" } else { "" },
                if wt.prunable { " prunable" } else { "" }
            );
            println!("{prefix}    {} — {branch}{dirty}{flags}", wt.name);
        }
    }
    println!(
        "{} repos: {} ms without git status, {} ms with it",
        repos.len(),
        quick_elapsed.as_millis(),
        elapsed.as_millis()
    );
}
