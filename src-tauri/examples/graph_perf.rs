//! Times reading and laying out a real history. Read only: it runs `git log` and nothing else.
//!
//! cargo run --release --manifest-path src-tauri/Cargo.toml --example graph_perf -- C:\dev\django

use std::path::Path;
use std::time::Instant;

use refrail_lib::graph::{self, Graph, LayoutOptions};

fn ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn main() {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    if paths.is_empty() {
        eprintln!("usage: graph_perf <repo>...");
        std::process::exit(2);
    }
    for path in paths {
        let started = Instant::now();
        let commits = graph::log_command(&graph::LogFilter::default())
            .cwd(Path::new(&path))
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
                continue;
            }
        };
        let log_ms = ms(started);

        let t = Instant::now();
        let graph = Graph::new(commits, &LayoutOptions::default());
        let layout_ms = ms(t);

        let t = Instant::now();
        let first_screen = graph.rows(0, 60, false);
        let first_ms = ms(t);

        let t = Instant::now();
        let (mut windows, mut widest, mut arrows) = (0usize, 0u16, 0usize);
        for offset in (0..graph.len()).step_by(60) {
            for row in graph.rows(offset, 60, false) {
                widest = widest.max(row.width);
                arrows += row.arrows.len();
            }
            windows += 1;
        }
        let scroll_ms = ms(t);
        let long = graph.layout.long_edges();

        println!("{path}");
        println!(
            "  commits {}, heads {}",
            graph.len(),
            graph.layout.head_count()
        );
        println!("  git log + parse (streamed) {log_ms:.0} ms, layout {layout_ms:.1} ms");
        println!(
            "  first 60 rows {first_ms:.2} ms (widest {}), first screen ready after {:.0} ms",
            first_screen.iter().map(|r| r.width).max().unwrap_or(0),
            log_ms + layout_ms + first_ms
        );
        println!(
            "  all {windows} windows of 60 rows {scroll_ms:.0} ms ({:.3} ms each), widest row {widest}, arrows {arrows}",
            scroll_ms / windows.max(1) as f64
        );
        println!(
            "  long edges cut at {} rows, {} visible per end",
            long.min_len, long.visible_part
        );
        println!(
            "  heap: commits {:.1} MB, layout {:.2} MB",
            graph.commits.heap_bytes() as f64 / 1e6,
            graph.layout.heap_bytes() as f64 / 1e6
        );
    }
}
