//! Times the Stats tab on a real repo: the summary cold (every commit scanned) and warm (from
//! the cache), and the branch board. Read only: the cache is an in-memory store, and git runs
//! rev-list, log, for-each-ref and check-mailmap.
//!
//! cargo run --release --manifest-path src-tauri/Cargo.toml --example stats -- C:\dev\repo [days]

use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use refrail_lib::stats;
use refrail_lib::store::Store;

fn main() {
    let mut args = std::env::args().skip(1);
    let repo = PathBuf::from(args.next().expect("usage: stats <repo> [days]"));
    let days: u32 = args.next().map_or(30, |d| d.parse().expect("days"));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let store = Store::in_memory();

    for pass in ["cold", "warm"] {
        let started = Instant::now();
        let s = stats::summary(&store, "repo", &repo, days, 0, now).expect("summary");
        println!(
            "summary {pass}: {} ms, {} commits on {} ({} copies), {} scanned, {} authors, {:.1} h in {} timed commits, {} unreadable time values",
            started.elapsed().as_millis(),
            s.commits,
            s.source,
            s.copies,
            s.scanned,
            s.authors.len(),
            s.hours,
            s.timed,
            s.unread_times,
        );
        if pass == "cold" {
            for a in s.authors.iter().take(5) {
                println!(
                    "  {:<28} {:>5} commits {:>7.1} h ({} timed)  +{} -{}",
                    a.name, a.commits, a.hours, a.timed, a.added, a.removed
                );
            }
            for f in s.files.iter().take(5) {
                println!("  hot {:<60} {:>4} commits", f.path, f.commits);
            }
            for e in &s.time_examples {
                println!("  unreadable time: {:?} ({})", e.value, &e.oid[..8]);
            }
        }
    }

    for pass in ["first", "again"] {
        let started = Instant::now();
        let b = stats::board::board(&store, "repo", &repo, days, now).expect("board");
        println!(
            "board {pass}: {} ms, {} branches against {:?}, {} quiet",
            started.elapsed().as_millis(),
            b.branches.len(),
            b.trunk,
            b.quiet
        );
        if pass == "first" {
            for x in b.branches.iter().take(8) {
                println!(
                    "  {:<40} {:<22} +{:<4} -{:<5} {:>5.1} h",
                    x.name, x.author, x.ahead, x.behind, x.hours
                );
            }
        }
    }
}
