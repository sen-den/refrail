//! Times the Code insights on real repos: the first look (the trunk's files, months and history),
//! then the background reading (growth steps and blame) until it is done. Read only: the cache
//! is an in-memory store, and git runs ls-tree, diff, log, rev-list, blame and check-mailmap.
//!
//! cargo run --release --manifest-path src-tauri/Cargo.toml --example code -- C:\dev\repo [more repos]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use refrail_lib::code::Code;
use refrail_lib::console::Console;
use refrail_lib::stats::StatsRepo;
use refrail_lib::store::Store;

fn main() {
    let repos: Vec<StatsRepo> = std::env::args()
        .skip(1)
        .map(|a| {
            let path = PathBuf::from(&a);
            StatsRepo {
                id: path.join(".git").to_string_lossy().into_owned(),
                name: path
                    .file_name()
                    .map_or(a.clone(), |n| n.to_string_lossy().into_owned()),
                path,
            }
        })
        .collect();
    assert!(!repos.is_empty(), "usage: code <repo> [more repos]");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let store = Arc::new(Store::in_memory());
    let console = Arc::new(Console::new(Box::new(|e| {
        println!("  console: {}", e.text)
    })));
    let code = Code::new(store, console);

    let started = Instant::now();
    let first = code.insights(&repos, now).expect("insights");
    println!("first look: {} ms", started.elapsed().as_millis());
    for r in &first.repos {
        println!(
            "  {} {:?} {:?}: {} files, {} months, {:?}",
            r.name,
            r.trunk,
            r.tip.as_deref().map(|t| &t[..8]),
            r.files,
            r.months,
            r.error
        );
    }
    let mut last_report = Instant::now();
    let done = loop {
        std::thread::sleep(Duration::from_millis(500));
        let poll = Instant::now();
        let i = code.insights(&repos, now).expect("insights");
        let poll_ms = poll.elapsed().as_millis();
        if last_report.elapsed() > Duration::from_secs(15) || i.repos.iter().all(|r| !r.running) {
            let read: u32 = i.repos.iter().map(|r| r.read).sum();
            let files: u32 = i.repos.iter().map(|r| r.files).sum();
            let months: u32 = i.repos.iter().map(|r| r.months_read).sum();
            println!(
                "  {:>4} s: {read} of {files} files, {months} months, a look takes {poll_ms} ms",
                started.elapsed().as_secs()
            );
            last_report = Instant::now();
        }
        if i.repos.iter().all(|r| !r.running) {
            break i;
        }
    };
    println!("done in {} s", started.elapsed().as_secs());
    println!(
        "{} lines, bus factor {}, {} authors listed, {} folded ({} lines)",
        done.lines,
        done.bus_factor,
        done.authors.len(),
        done.other_authors,
        done.other_lines
    );
    for o in done.authors.iter().take(6) {
        println!(
            "  {:<26} {:>8} alive of {:>8} written, last {:?}",
            o.name,
            o.lines,
            o.written,
            o.last.map(|t| (now * 1000 - t) / 86_400_000)
        );
    }
    for c in done.cohorts.iter().rev().take(6) {
        println!(
            "  {} alive {:>8} of {:>8} written",
            c.quarter, c.alive, c.written
        );
    }
    for f in done.folders.iter().take(8) {
        println!(
            "  {:<40} {:>8} lines, bus {}, {:?}{}",
            f.path,
            f.lines,
            f.bus_factor,
            f.owners
                .iter()
                .map(|s| format!("{} {}", s.name, s.lines))
                .collect::<Vec<_>>(),
            if f.at_risk { " AT RISK" } else { "" }
        );
    }
    println!(
        "growth: {} months, complete {}, languages {:?}",
        done.growth.months.len(),
        done.growth.complete,
        done.growth
            .languages
            .iter()
            .map(|s| format!("{} {}", s.name, s.values.last().unwrap_or(&0)))
            .collect::<Vec<_>>()
    );
    match serde_json::to_string(&done) {
        Ok(json) => println!("as JSON for the webview: {} KB", json.len() / 1024),
        Err(e) => println!("not serializable: {e}"),
    }
}
