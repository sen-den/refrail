//! Times the Patterns views on real repos: the patterns (types, coupling, fixes, tests, rhythm)
//! and the churn, cold and then warm, with an in-memory cache. Several repos are read as one
//! project. Read only: git runs rev-list, log (with -p for the churn) and check-mailmap.
//!
//! cargo run --release --manifest-path src-tauri/Cargo.toml --example patterns -- C:\dev\repo [more repos] [days|all]

use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use refrail_lib::stats::{StatsRepo, churn, patterns};
use refrail_lib::store::Store;

fn percent(part: u64, whole: u64) -> String {
    (part * 100)
        .checked_div(whole)
        .map_or_else(|| "-".into(), |p| format!("{p}%"))
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let days: u32 = match args.last().map(String::as_str) {
        Some("all") => {
            args.pop();
            0
        }
        Some(d) if d.parse::<u32>().is_ok() => args.pop().unwrap().parse().unwrap(),
        _ => 90,
    };
    assert!(
        !args.is_empty(),
        "usage: patterns <repo> [more repos] [days|all]"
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
        let p = patterns::patterns(&store, &repos, days, 120, &[], now).expect("patterns");
        println!(
            "patterns {pass}: {} ms, {} commits, {} scanned, {} groups by {:?}",
            started.elapsed().as_millis(),
            p.period.commits,
            p.period.scanned,
            p.period.buckets.len(),
            p.period.unit
        );
        if pass == "warm" {
            continue;
        }
        let kinds: Vec<String> = p
            .types
            .kinds
            .iter()
            .map(|k| format!("{} {}", k.name, k.commits))
            .collect();
        println!("  types: {}", kinds.join(", "));
        let others: Vec<String> = p
            .types
            .others
            .iter()
            .map(|o| format!("{} {}", o.name, o.count))
            .collect();
        println!("  other types: {}", others.join(", "));
        for s in p.types.scopes.iter().take(6) {
            println!(
                "  scope {:<16} {:>5} commits, {:>4} feat, {:>4} fix ({}), {:>7.1} h",
                s.name,
                s.commits,
                s.feats,
                s.fixes,
                percent(u64::from(s.fixes), u64::from(s.commits)),
                s.hours
            );
        }
        println!(
            "  coupling: {} file pairs, {} folder pairs, {} broad commits left out",
            p.coupling.files.len(),
            p.coupling.folders.len(),
            p.coupling.broad
        );
        for pair in p.coupling.files.iter().take(8) {
            println!(
                "    {:>4} together  {} ({}) + {} ({}){}",
                pair.shared,
                pair.a.path,
                percent(u64::from(pair.shared), u64::from(pair.a.changes)),
                pair.b.path,
                percent(u64::from(pair.shared), u64::from(pair.b.changes)),
                if pair.by_day { "  [same day]" } else { "" }
            );
        }
        for pair in p.coupling.folders.iter().take(5) {
            println!(
                "    {:>4} together  {} + {}{}",
                pair.shared,
                pair.a.path,
                pair.b.path,
                if pair.by_day { "  [same day]" } else { "" }
            );
        }
        let f = &p.fixes;
        println!(
            "  fixes: {} feat, {} fix, {} feat quickly fixed ({}), {} quick fixes, {} reverts",
            f.feats,
            f.fixes,
            f.feats_fixed,
            percent(u64::from(f.feats_fixed), u64::from(f.feats)),
            f.quick_count,
            f.revert_count
        );
        for q in f.quick.iter().take(4) {
            println!(
                "    {} {:?} after {} {:?}, {} files ({:?})",
                &q.fix.oid[..8],
                q.fix.subject,
                &q.feat.oid[..8],
                q.feat.subject,
                q.overlap,
                q.files
            );
        }
        for r in f.reverts.iter().take(4) {
            println!(
                "    revert {} {:?} of {:?}",
                &r.revert.oid[..8],
                r.revert.subject,
                r.reverted
                    .as_ref()
                    .map(|c| &c.subject)
                    .or(r.subject.as_ref())
            );
        }
        let t = &p.tests;
        println!(
            "  tests: {} of {} code commits with tests ({}), {} tests only, lines {} code / {} test",
            t.with_tests,
            t.code_commits,
            percent(u64::from(t.with_tests), u64::from(t.code_commits)),
            t.tests_only,
            t.code_lines,
            t.test_lines
        );
        for a in t.authors.iter().take(5) {
            println!(
                "    {:<26} {:>5} code commits, {:>5} with tests ({})",
                a.name,
                a.code_commits,
                a.with_tests,
                percent(u64::from(a.with_tests), u64::from(a.code_commits))
            );
        }
        let r = &p.rhythm;
        let weekend: u32 = r.team[5 * 24..].iter().sum();
        let late: u32 = (0..7)
            .flat_map(|d| (0..24).map(move |h| (d, h)))
            .filter(|(_, h)| *h >= 20 || *h < 7)
            .map(|(d, h)| r.team[d * 24 + h])
            .sum();
        let total: u32 = r.team.iter().sum();
        println!(
            "  rhythm: {} on weekends ({}), {} from 20:00 to 07:00 ({}), zones {:?}",
            weekend,
            percent(u64::from(weekend), u64::from(total)),
            late,
            percent(u64::from(late), u64::from(total)),
            r.zones
                .iter()
                .take(4)
                .map(|z| (z.minutes, z.commits))
                .collect::<Vec<_>>()
        );
        match serde_json::to_string(&p) {
            Ok(json) => println!("  as JSON for the webview: {} KB", json.len() / 1024),
            Err(e) => println!("  not serializable: {e}"),
        }
    }

    for pass in ["cold", "warm"] {
        let started = Instant::now();
        let c = churn::churn(&store, &repos, days, 120, now).expect("churn");
        println!(
            "churn {pass}: {} ms, {} commits' lines read now, {} lines added, {} churned ({}), {} by others; lines from {} still open",
            started.elapsed().as_millis(),
            c.lines_scanned,
            c.added,
            c.churned,
            percent(c.churned, c.added),
            c.by_others,
            c.open_from
        );
        if pass == "warm" {
            continue;
        }
        for a in c.authors.iter().take(6) {
            println!(
                "  {:<26} {:>8} added {:>7} churned ({}), {} by others",
                a.name,
                a.added,
                a.churned,
                percent(a.churned, a.added),
                a.by_others
            );
        }
        for f in c.folders.iter().take(6) {
            println!(
                "  {:<40} {:>8} added {:>7} churned ({})",
                f.path,
                f.added,
                f.churned,
                percent(f.churned, f.added)
            );
        }
        match serde_json::to_string(&c) {
            Ok(json) => println!("  as JSON for the webview: {} KB", json.len() / 1024),
            Err(e) => println!("  not serializable: {e}"),
        }
    }
}
