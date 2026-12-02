//! Measures the code map on real repos: waits for the background reading (blame) to finish, then
//! times the map and prints what the UI would get: the tree's size and shape, the people and
//! months, the commits, and how many folder pairs change together at the first levels. Read
//! only: git runs ls-tree, diff, log, rev-list, blame and check-mailmap.
//!
//! cargo run --release --manifest-path src-tauri/Cargo.toml --example map -- C:\dev\repo [more repos]
//!
//! `REFRAIL_MAP_DB` keeps the cache in that file, so a second run skips the blame, and
//! `REFRAIL_MAP_JSON` writes the map the UI would get to that file.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use refrail_lib::code::Code;
use refrail_lib::code::map::CodeMap;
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
    assert!(!repos.is_empty(), "usage: map <repo> [more repos]");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let store = Arc::new(match std::env::var_os("REFRAIL_MAP_DB") {
        Some(p) => Store::open(std::path::Path::new(&p)).expect("the cache file opens"),
        None => Store::in_memory(),
    });
    let console = Arc::new(Console::new(Box::new(|_| {})));
    let code = Code::new(store, console);

    let started = Instant::now();
    let first = code.map(&repos, now).expect("map");
    println!("first look: {} ms", started.elapsed().as_millis());
    let mut last_report = Instant::now();
    loop {
        let m = code.map(&repos, now).expect("map");
        if m.repos.iter().all(|r| !r.running) {
            break;
        }
        if last_report.elapsed() > Duration::from_secs(30) {
            let read: u32 = m.repos.iter().map(|r| r.read).sum();
            let files: u32 = m.repos.iter().map(|r| r.files).sum();
            println!(
                "  {:>4} s: {read} of {files} files read",
                started.elapsed().as_secs()
            );
            last_report = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(1000));
    }
    println!(
        "read in {} s (first look had {} files read)",
        started.elapsed().as_secs(),
        first.repos.iter().map(|r| r.read).sum::<u32>()
    );

    let t = Instant::now();
    let m = code.map(&repos, now).expect("map");
    let map_ms = t.elapsed().as_millis();
    let t = Instant::now();
    let json = serde_json::to_string(&m).unwrap();
    println!(
        "map: {map_ms} ms, JSON {} ms, {} KB",
        t.elapsed().as_millis(),
        json.len() / 1024
    );
    if let Some(out) = std::env::var_os("REFRAIL_MAP_JSON") {
        std::fs::write(&out, &json).expect("the JSON is written");
    }
    describe(&m);
}

fn describe(m: &CodeMap) {
    let files = m.nodes.iter().filter(|n| n.file).count();
    let folders = m.nodes.len() - files;
    let runs: usize = m
        .nodes
        .iter()
        .filter_map(|n| n.runs.as_ref())
        .map(|r| r.len() / 3)
        .sum();
    let unread = m
        .nodes
        .iter()
        .filter(|n| n.file && n.runs.is_none())
        .count();
    println!(
        "{} nodes: {folders} folders (roots too), {files} files ({unread} not read), {runs} runs",
        m.nodes.len()
    );
    println!(
        "{} people, {} months ({} .. {}), {} commits, {} node entries",
        m.people.len(),
        m.months.len(),
        m.months.first().unwrap(),
        m.months.last().unwrap(),
        m.commits.len(),
        m.commits.iter().map(|c| c.nodes.len()).sum::<usize>()
    );
    for p in m.people.iter().take(8) {
        println!(
            "  {:>9} lines {:>6} commits  {}",
            p.lines, p.commits, p.name
        );
    }

    // Lines per node (a folder sums its files) and children per folder.
    let mut lines = vec![0u64; m.nodes.len()];
    let mut depth = vec![0usize; m.nodes.len()];
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); m.nodes.len()];
    for (i, n) in m.nodes.iter().enumerate() {
        if n.parent >= 0 {
            depth[i] = depth[n.parent as usize] + 1;
            children[n.parent as usize].push(i);
        }
    }
    for i in (0..m.nodes.len()).rev() {
        if m.nodes[i].file {
            lines[i] = u64::from(m.nodes[i].lines);
        }
        if m.nodes[i].parent >= 0 {
            lines[m.nodes[i].parent as usize] += lines[i];
        }
    }
    let max_depth = depth.iter().max().copied().unwrap_or(0);
    println!("deepest file: {max_depth} levels");
    let mut by_children: Vec<usize> = (0..m.nodes.len()).filter(|i| !m.nodes[*i].file).collect();
    by_children.sort_by_key(|i| std::cmp::Reverse(children[*i].len()));
    let path = |mut i: usize| {
        let mut parts = vec![m.nodes[i].name.clone()];
        while m.nodes[i].parent >= 0 {
            i = m.nodes[i].parent as usize;
            parts.push(m.nodes[i].name.clone());
        }
        parts.reverse();
        parts.join("/")
    };
    println!("folders with the most entries:");
    for i in by_children.iter().take(8) {
        println!(
            "  {:>5}  {} ({} lines)",
            children[*i].len(),
            path(*i),
            lines[*i]
        );
    }
    let over = |k: usize| {
        by_children
            .iter()
            .filter(|i| children[**i].len() > k)
            .count()
    };
    println!(
        "folders over 20 entries: {}, over 40: {}, over 100: {}",
        over(20),
        over(40),
        over(100)
    );
    for root in m.roots.iter().flatten() {
        let r = *root as usize;
        let mut top: Vec<usize> = children[r].clone();
        top.sort_by_key(|i| std::cmp::Reverse(lines[*i]));
        println!(
            "{}: {} lines, {} top entries: {}",
            m.nodes[r].name,
            lines[r],
            top.len(),
            top.iter()
                .take(10)
                .map(|i| format!("{} {}", m.nodes[*i].name, lines[*i]))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    // Pairs changed together at least 3 times, with every folder of a level shown.
    for level in 1..=3 {
        let at = |mut i: usize| -> usize {
            while depth[i] > level {
                i = m.nodes[i].parent as usize;
            }
            i
        };
        for days in [90i64, 0] {
            let since = m.commits.last().map_or(0, |c| c.time) - days * 86_400;
            let mut pairs: HashMap<(usize, usize), u32> = HashMap::new();
            let mut used = 0;
            for c in m.commits.iter().filter(|c| days == 0 || c.time >= since) {
                let mut v: Vec<usize> = c
                    .nodes
                    .iter()
                    .map(|n| at(*n as usize))
                    .filter(|n| depth[*n] == level || m.nodes[*n].file)
                    .collect();
                v.sort_unstable();
                v.dedup();
                if v.len() > 1 {
                    used += 1;
                }
                for a in 0..v.len() {
                    for b in a + 1..v.len() {
                        *pairs.entry((v[a], v[b])).or_default() += 1;
                    }
                }
            }
            let nodes_at = (0..m.nodes.len()).filter(|i| depth[*i] == level).count();
            let strong = pairs.values().filter(|n| **n >= 3).count();
            println!(
                "level {level} ({nodes_at} nodes), {}: {} commits with 2+ nodes, {} pairs, {strong} with 3+",
                if days == 0 {
                    "all time".to_string()
                } else {
                    format!("{days} days")
                },
                used,
                pairs.len()
            );
        }
    }
}
