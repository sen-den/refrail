//! Reads a repo's open pull requests and the CI of its newest commits from GitHub, the way the
//! log and the branch board do. Read only: GraphQL queries with your token (GH_TOKEN, the one
//! saved in refrail, or gh's), and a cache in memory.
//!
//! cargo run --release --manifest-path src-tauri/Cargo.toml --example github -- C:\dev\repo [commits]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use refrail_lib::git::git;
use refrail_lib::github::{CiState, Github};
use refrail_lib::store::Store;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = PathBuf::from(args.next().expect("usage: github <repo> [commits]"));
    let count: usize = args.next().map_or(60, |n| n.parse().expect("commits"));
    let gh = Github::new(Arc::new(Store::in_memory()));

    let started = Instant::now();
    let status = gh.status();
    println!(
        "status in {} ms: connected {}, token from {:?}, login {:?}, error {:?}",
        started.elapsed().as_millis(),
        status.connected,
        status.source,
        status.login,
        status.error
    );
    let Some(repo) = gh.repo(&path) else {
        println!("origin is not on GitHub");
        return;
    };
    println!("repo {}", repo.url());

    let started = Instant::now();
    match gh.pull_requests(&repo, true) {
        Ok(prs) => {
            println!(
                "{} open pull requests in {} ms",
                prs.len(),
                started.elapsed().as_millis()
            );
            for pr in prs.iter().take(5) {
                println!(
                    "  #{} {} ({} -> {}, review {:?}, draft {})",
                    pr.number, pr.title, pr.head, pr.base, pr.review, pr.draft
                );
            }
        }
        Err(e) => println!("pull requests: {e}"),
    }

    let trunk = ["dev", "main", "master"]
        .iter()
        .find(|t| {
            git([
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/remotes/origin/{t}"),
            ])
            .cwd(&path)
            .text()
            .is_ok()
        })
        .expect("origin has no dev, main or master");
    let oids: Vec<String> = git([
        "rev-list",
        &format!("--max-count={count}"),
        &format!("refs/remotes/origin/{trunk}"),
    ])
    .cwd(&path)
    .text()
    .expect("rev-list")
    .lines()
    .map(str::to_string)
    .collect();
    for pass in ["first", "again"] {
        let started = Instant::now();
        match gh.checks(&repo, &oids, false) {
            Ok(found) => {
                let with = found.values().filter(|c| c.is_some()).count();
                let state = |s: CiState| {
                    found
                        .values()
                        .filter(|c| c.as_ref().is_some_and(|c| c.state == s))
                        .count()
                };
                println!(
                    "checks {pass}: {} commits of origin/{trunk} in {} ms, {with} with checks ({} passed, {} failed, {} running)",
                    oids.len(),
                    started.elapsed().as_millis(),
                    state(CiState::Success),
                    state(CiState::Failure),
                    state(CiState::Pending)
                );
                if pass == "first"
                    && let Some(ci) = oids.iter().find_map(|o| found.get(o).cloned().flatten())
                {
                    println!(
                        "  newest with checks: {:?}, {} of {} listed: {:?}",
                        ci.state,
                        ci.checks.len(),
                        ci.total,
                        ci.checks.iter().map(|c| &c.name).collect::<Vec<_>>()
                    );
                }
            }
            Err(e) => println!("checks: {e}"),
        }
    }
}
