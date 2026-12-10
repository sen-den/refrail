//! A stand-in for Claude Code in sandbox checks: point `REFRAIL_CLAUDE` at the built exe. It
//! answers `--version`, `auth status` and headless `-p` runs with canned structured answers
//! (a digest or a summary of picked commits, citing the prompt's commits; a review with two
//! risks), and logs every call (the arguments, the folder, the prompt's size, its commit lines
//! and its start) to the file `FAKE_CLAUDE_LOG` names. Nothing is sent anywhere. A call with
//! just a prompt (a hand-off) is logged and stays open a few seconds.
//!
//! cargo build --release --manifest-path src-tauri/Cargo.toml --example fake_claude

use std::io::{Read, Write};
use std::time::Duration;

use serde_json::json;

fn log(line: &str) {
    if let Some(path) = std::env::var_os("FAKE_CLAUDE_LOG")
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    {
        let _ = writeln!(f, "{line}");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cwd = std::env::current_dir()
        .map(|d| d.display().to_string())
        .unwrap_or_default();
    log(&format!("--- args: {args:?}\n    cwd: {cwd}"));
    if args.iter().any(|a| a == "--version") {
        println!("2.1.286 (Claude Code, fake)");
        return;
    }
    if args.first().map(String::as_str) == Some("auth") {
        if args.get(1).map(String::as_str) == Some("status") {
            println!(
                "{}",
                json!({ "loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty" })
            );
        } else {
            println!("fake sign-in");
            std::thread::sleep(Duration::from_secs(3));
        }
        return;
    }
    if !args.iter().any(|a| a == "-p") {
        // A hand-off: interactive Claude Code with a first prompt.
        println!("fake Claude Code in {cwd}\n\n{}", args.join(" "));
        log(&format!("    hand-off prompt: {}", args.join(" ")));
        std::thread::sleep(Duration::from_secs(6));
        return;
    }
    let mut prompt = String::new();
    let _ = std::io::stdin().read_to_string(&mut prompt);
    log(&format!(
        "    prompt ({} chars, {} commit lines): {}",
        prompt.len(),
        prompt.lines().filter(|l| l.starts_with("- ")).count(),
        prompt
            .chars()
            .take(300)
            .collect::<String>()
            .replace('\n', " / ")
    ));
    std::thread::sleep(Duration::from_secs(2));
    let structured = if prompt.contains("catch up") || prompt.contains("they picked") {
        // A digest or a summary of picked commits. Cite the first commits the prompt lists
        // ("- <short> <date> ...").
        let shorts: Vec<&str> = prompt
            .lines()
            .filter_map(|l| l.strip_prefix("- "))
            .filter_map(|l| l.split(' ').next())
            .take(3)
            .collect();
        json!({
            "headline": format!("{} new commits: views and the guide moved on, a stale branch waits", prompt.matches("\n- ").count()),
            "sections": [
                { "title": "API views", "points": ["Ivan and Olga kept changing src/api/views.py; the newest fix guards an empty list."], "commits": shorts },
                { "title": "Docs", "points": ["The guide gained a section on the new endpoint."] }
            ],
            "attention": ["feature-stale is 5 commits behind dev and touches the same views."]
        })
    } else {
        json!({
            "summary": "The branch adds a Ready component in two commits. It looks safe to land, with one gap.",
            "risks": [
                { "severity": "medium", "title": "No test for the empty state", "detail": "Ready.tsx renders nothing when the list is empty, and no test covers it.", "file": "src/ui/Ready.tsx", "line": 1 },
                { "severity": "low", "title": "Duplicate line", "detail": "Both commits append a similar line; check it is meant to repeat.", "file": "src/ui/Ready.tsx" }
            ]
        })
    };
    let out = json!({
        "type": "result", "subtype": "success", "is_error": false, "duration_ms": 2100,
        "result": "Done.", "total_cost_usd": 0.0412, "modelUsage": { "claude-sonnet-5-5": {} },
        "structured_output": structured
    });
    println!("{out}");
}
