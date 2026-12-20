//! Times the Stats tab on real repos: the summary cold (every commit scanned) and warm (from
//! the cache), and the branch boards. Several repos are read as one project. Read only: the
//! cache is an in-memory store, and git runs rev-list, log, for-each-ref and check-mailmap.
//!
//! cargo run --release --manifest-path src-tauri/Cargo.toml --example stats -- C:\dev\repo [more repos] [days|all]

use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use refrail_lib::stats::{self, StatsRepo};
use refrail_lib::store::Store;

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let days: u32 = match args.last().map(String::as_str) {
        Some("all") => {
            args.pop();
            0
        }
        Some(d) if d.parse::<u32>().is_ok() => args.pop().unwrap().parse().unwrap(),
        _ => 30,
    };
    assert!(
        !args.is_empty(),
        "usage: stats <repo> [more repos] [days|all]"
    );
    let repos: Vec<StatsRepo> = args
        .iter()
        .map(|a| {
            let path = PathBuf::from(a);
            StatsRepo {
                id: path.join(".git").to_string_lossy().into_owned(),
                name: path
                    .file_name()
                    .map_or(a.clone(), |n| n.to_string_lossy().into_owned()),
                path,
            }
        })
        .collect();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let store = Store::in_memory();

    for pass in ["cold", "warm"] {
        let started = Instant::now();
        let s = stats::summary(&store, &repos, days, 0, now).expect("summary");
        println!(
            "summary {pass}: {} ms, {} days from {} by {:?} ({} groups) and {:?} ({} groups), {} commits on {} ({} copies), {} scanned, {} authors listed and {} folded, {:.1} h in {} timed commits, {} unreadable time values",
            started.elapsed().as_millis(),
            s.days,
            s.first_day,
            s.unit,
            s.buckets.len(),
            s.time_unit,
            s.time_buckets.len(),
            s.commits,
            s.source,
            s.copies,
            s.scanned,
            s.authors.len(),
            s.other_authors,
            s.hours,
            s.timed,
            s.unread_times,
        );
        if pass == "cold" {
            for r in &s.repos {
                println!(
                    "  repo {:<24} {:>6} commits {:>8.1} h  {}",
                    r.name,
                    r.commits,
                    r.hours,
                    r.error.as_deref().unwrap_or("")
                );
            }
            for a in s.authors.iter().take(5) {
                println!(
                    "  {:<28} {:>5} commits {:>7.1} h ({} timed)  +{} -{}  by repo {:?}",
                    a.name, a.commits, a.hours, a.timed, a.added, a.removed, a.repo_commits
                );
            }
            for f in s.files.iter().take(5) {
                let repo = &s.repos[f.repo as usize].name;
                println!("  hot {repo}: {:<60} {:>4} commits", f.path, f.commits);
            }
            for e in &s.time_examples {
                println!("  unreadable time: {:?} ({})", e.value, &e.oid[..8]);
            }
            match serde_json::to_string(&s) {
                Ok(json) => println!("  as JSON for the webview: {} KB", json.len() / 1024),
                Err(e) => println!("  not serializable: {e}"),
            }
        }
    }

    for pass in ["first", "again"] {
        let started = Instant::now();
        let boards = stats::board::boards(&store, &repos, days, now).expect("boards");
        for rb in &boards {
            match &rb.board {
                Some(b) => {
                    println!(
                        "board {pass} {}: {} branches against {:?}, {} quiet",
                        rb.name,
                        b.branches.len(),
                        b.trunk,
                        b.quiet
                    );
                    if pass == "first" {
                        for x in b.branches.iter().take(8) {
                            let local = if x.local {
                                " local".to_string()
                            } else if x.unpushed > 0 {
                                format!(" +{} local", x.unpushed)
                            } else {
                                String::new()
                            };
                            println!(
                                "  {:<40} {:<22} +{:<4} -{:<5} {:>5.1} h  written {} committed {}{local}",
                                x.name,
                                x.author,
                                x.ahead,
                                x.behind,
                                x.hours,
                                x.date / 1000,
                                x.committed / 1000
                            );
                        }
                    }
                }
                None => println!("board {pass} {}: {:?}", rb.name, rb.error),
            }
        }
        println!("boards {pass}: {} ms", started.elapsed().as_millis());
    }
}
