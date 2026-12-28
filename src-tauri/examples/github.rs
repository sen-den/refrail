//! Reads a repo's open pull requests and the CI of its newest commits from GitHub, the way the
//! log and the branch board do. Read only: GraphQL queries with your token (GH_TOKEN, the one
//! saved in refrail, or gh's), and a cache in memory.
//!
//! cargo run --release --manifest-path src-tauri/Cargo.toml --example github -- C:\dev\repo [commits]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use refrail_lib::ci::refresh_marks;
use refrail_lib::git::git;
use refrail_lib::github::{CiState, Github};
use refrail_lib::store::Store;
use refrail_lib::woodpecker::{Keychain, Woodpecker};

fn main() {
    let mut args = std::env::args().skip(1);
    let path = PathBuf::from(
        args.next()
            .expect("usage: github <repo> [commits] [branches...]"),
    );
    let count: usize = args.next().map_or(60, |n| n.parse().expect("commits"));
    // Branches named after the count: their tips' CI, each on a line, instead of the trunk's.
    let named: Vec<String> = args.collect();
    let gh = Github::new(Arc::new(Store::in_memory()));
    let woodpecker = Woodpecker::new(Box::new(Keychain));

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
    let tips: Vec<String> = named
        .iter()
        .map(|b| {
            git(["rev-parse", "--verify", &format!("{b}^{{commit}}")])
                .cwd(&path)
                .text()
                .expect("a branch of the repo")
                .trim()
                .to_string()
        })
        .collect();
    let oids: Vec<String> = if !tips.is_empty() {
        tips.clone()
    } else {
        git([
            "rev-list",
            &format!("--max-count={count}"),
            &format!("refs/remotes/origin/{trunk}"),
        ])
        .cwd(&path)
        .text()
        .expect("rev-list")
        .lines()
        .map(str::to_string)
        .collect()
    };
    for pass in ["first", "again"] {
        let started = Instant::now();
        match gh.checks(&repo, &oids, false) {
            Ok(mut found) => {
                // As the Log shows them: open checks asked of their own Woodpecker.
                refresh_marks(&woodpecker, &mut found);
                let with = found.values().filter(|c| c.is_some()).count();
                let state = |s: CiState| {
                    found
                        .values()
                        .filter(|c| c.as_ref().is_some_and(|c| c.state == s))
                        .count()
                };
                println!(
                    "checks {pass}: {} commits in {} ms, {with} with checks ({} passed, {} failed, {} running, {} waiting for approval)",
                    oids.len(),
                    started.elapsed().as_millis(),
                    state(CiState::Success),
                    state(CiState::Failure),
                    state(CiState::Pending),
                    state(CiState::Waiting)
                );
                if pass == "first" {
                    for (name, tip) in named.iter().zip(&tips) {
                        let ci = found.get(tip).cloned().flatten();
                        println!(
                            "  {name}: {:?} {:?}",
                            ci.as_ref().map(|c| c.state),
                            ci.iter()
                                .flat_map(|c| &c.checks)
                                .map(|c| (c.name.as_str(), c.state, c.since))
                                .collect::<Vec<_>>()
                        );
                    }
                }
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
