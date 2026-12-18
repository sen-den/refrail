//! Prints a stretch of a real history's log as lanes, to check the layout by eye. Read only: it
//! runs `git log` and nothing else.
//!
//! cargo run --release --manifest-path src-tauri/Cargo.toml --example lanes -- C:\dev\django [rows] [offset]
//!
//! `●` is a commit (`◉` the HEAD commit), `│` a line passing through or leaving the row, `↑` and
//! `↓` the visible ends of cut long edges.

use std::path::Path;

use refrail_lib::graph::{self, Graph, LayoutOptions};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(path) = args.first() else {
        eprintln!("usage: lanes <repo> [rows] [offset]");
        std::process::exit(2);
    };
    let count: usize = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(40);
    let offset: usize = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(0);
    let commits = graph::log_command(&graph::LogFilter::default())
        .cwd(Path::new(path))
        .stream()
        .map_err(|e| e.to_string())
        .and_then(|mut stream| {
            let commits = graph::parse_log(&mut stream, false)?;
            stream.finish().map_err(|e| e.to_string())?;
            Ok(commits)
        });
    let commits = match commits {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{path}: {e}");
            std::process::exit(1);
        }
    };
    let graph = Graph::new(commits, &LayoutOptions::default());
    let rows = graph.rows(offset, count, false);
    let widest = rows.iter().map(|r| r.width as usize).max().unwrap_or(1);
    for row in rows {
        let mut cells = vec![' '; widest];
        for line in &row.lines {
            cells[line.from as usize] = '│';
        }
        for arrow in &row.arrows {
            cells[arrow.lane as usize] = if arrow.up { '↑' } else { '↓' };
        }
        cells[row.lane as usize] = if row.is_head { '◉' } else { '●' };
        let lanes: String = cells.iter().flat_map(|&c| [c, ' ']).collect();
        let refs: Vec<&str> = row.refs.iter().map(|r| r.name.as_str()).collect();
        let subject: String = row.subject.chars().take(60).collect();
        let refs = if refs.is_empty() {
            String::new()
        } else {
            format!("  [{}]", refs.join(", "))
        };
        println!("{:>6} {lanes} {} {subject}{refs}", row.row, &row.oid[..9]);
    }
}
