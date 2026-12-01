//! Runs the catch-up digest and the pre-finalize review on a real repo through the user's own
//! Claude Code, exactly as the app does (the same prompts, flags and parsing), with an in-memory
//! cache. Read only for the repo; it does spend Claude usage.
//!
//! cargo run --release --manifest-path src-tauri/Cargo.toml --example claude_check -- \
//!     digest <repo> <days>
//!     review <repo> <branch>

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Instant;

use refrail_lib::claude::{self, Answered};
use refrail_lib::git::git;
use refrail_lib::store::Store;

fn meta(a: &Answered) -> String {
    format!(
        "{} · {:.1} s · ${:.3}",
        a.model.as_deref().unwrap_or("default model"),
        a.ms as f64 / 1000.0,
        a.cost_usd.unwrap_or(0.0)
    )
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (what, repo) = (args[0].as_str(), PathBuf::from(&args[1]));
    let name = repo.file_name().unwrap().to_string_lossy().into_owned();
    let store = Store::in_memory();
    let status = claude::status();
    println!(
        "Claude Code {:?}, signed in {} ({:?})",
        status.version, status.logged_in, status.auth
    );
    let started = Instant::now();
    match what {
        "digest" => {
            let since = format!("--since={}.days", args[2]);
            let unseen: HashSet<String> =
                git(["rev-list", "--remotes=origin", "--no-merges", &since])
                    .cwd(&repo)
                    .text()
                    .expect("rev-list")
                    .lines()
                    .map(str::to_string)
                    .collect();
            println!(
                "{} commits on origin in the last {} days",
                unseen.len(),
                args[2]
            );
            match claude::digest::digest(&store, "check", &repo, &name, Some(&unseen), true) {
                Ok(state) => {
                    let d = state.digest.expect("a digest");
                    println!(
                        "digest in {:.1} s ({})\n",
                        started.elapsed().as_secs_f64(),
                        meta(&d)
                    );
                    println!("{}", serde_json::to_string_pretty(&d.value).unwrap());
                    let again = Instant::now();
                    let cached =
                        claude::digest::digest(&store, "check", &repo, &name, Some(&unseen), true)
                            .unwrap();
                    println!(
                        "\nagain: {} ms, same answer {}",
                        again.elapsed().as_millis(),
                        cached.digest.map(|c| c.value) == Some(d.value)
                    );
                }
                Err(e) => println!("digest failed: {e}"),
            }
        }
        "review" => {
            let branch = &args[2];
            match claude::review::review(&store, "check", &repo, &name, branch, true) {
                Ok(state) => {
                    let r = state.review.expect("a review");
                    println!(
                        "review of {} ({}..{}) in {:.1} s ({})\n",
                        branch,
                        &state.trunk_tip[..8],
                        &state.tip[..8],
                        started.elapsed().as_secs_f64(),
                        meta(&r)
                    );
                    println!("{}", serde_json::to_string_pretty(&r.value).unwrap());
                    println!("\nhand-off prompt: {}", state.handoff.is_some());
                }
                Err(e) => println!("review failed: {e}"),
            }
        }
        _ => println!("digest <repo> <days> | review <repo> <branch>"),
    }
}
