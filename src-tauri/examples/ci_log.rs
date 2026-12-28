//! Reads one failed check's log the way the log tab does, and prints its steps, the failing one
//! first. Read only: a GitHub Actions job's log with your GitHub token (GH_TOKEN, the one saved
//! in refrail, or gh's), which goes to GitHub's API host only, or a Woodpecker pipeline's with the
//! token saved in refrail for its host.
//!
//! cargo run --release --manifest-path src-tauri/Cargo.toml --example ci_log -- <check page> [job id]
//!
//! The page is the check's: `https://github.com/<o>/<r>/actions/runs/<run>/job/<job>`, or a
//! Woodpecker pipeline's `https://<host>/repos/<id>/pipeline/<n>[/<pid>]`.

use std::sync::Arc;
use std::time::Instant;

use refrail_lib::cilog::{CiLogs, LogRef};
use refrail_lib::github::{Check, CiState, Github};
use refrail_lib::store::Store;
use refrail_lib::woodpecker::{Keychain, Woodpecker};

fn main() {
    let mut args = std::env::args().skip(1);
    let url = args.next().expect("usage: ci_log <check page> [job id]");
    let id = args.next().map(|n| n.parse::<u64>().expect("job id"));
    let logs = CiLogs::new(
        Arc::new(Github::new(Arc::new(Store::in_memory()))),
        Woodpecker::new(Box::new(Keychain)),
    );
    let check = Check {
        name: "check".into(),
        state: CiState::Failure,
        url: Some(url),
        id,
        since: None,
    };
    println!("source: {:?}", logs.describe(&check));
    let started = Instant::now();
    let log = LogRef {
        oid: String::new(),
        check,
    };
    match logs.read(&log, true) {
        Ok(log) => {
            println!(
                "{} log in {} ms, running {}, waiting for approval {}, {} bytes left out",
                log.source,
                started.elapsed().as_millis(),
                log.running,
                log.waits_for_approval,
                log.left_out
            );
            for s in &log.sections {
                println!(
                    "{} {} ({}{} lines, {} bytes left out)",
                    if s.failing { "✗" } else { "·" },
                    s.title,
                    s.state
                        .as_deref()
                        .map_or(String::new(), |st| format!("{st}, ")),
                    s.lines.len(),
                    s.left_out
                );
            }
            if let Some(first) = log.sections.first() {
                println!("--- the last lines of {} ---", first.title);
                for line in first.lines.iter().rev().take(12).rev() {
                    println!("  {line}");
                }
            }
        }
        Err(e) => println!("not read: {} (token for {:?})", e.message, e.token_for),
    }
}
