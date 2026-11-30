//! The commit graph: `git log --all --topo-order` streamed and parsed into compact per-row
//! arrays, then laid out in lanes the way the JetBrains log does (see `layout.rs`).
//!
//! Row `r` is the r-th commit in topological order: children always come before parents, so
//! every edge points down. The UI asks for windows of rows (`Graph::rows`) and virtualizes.

mod layout;
mod log;

use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use serde::Serialize;

use crate::git::GitError;

pub use layout::{Arrow, Layout, LayoutOptions, Line, LongEdges, Row};
pub use log::{log_command, parse_log};

/// A parent outside the log (a shallow clone's boundary): the edge has no lower end.
pub const NONE: u32 = u32::MAX;

/// One parent link: from the child's row (`up`) to the parent's row (`down`, or [`NONE`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edge {
    pub up: u32,
    pub down: u32,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "camelCase")]
pub enum RefKind {
    /// A detached HEAD (an attached one marks its branch label `current` instead).
    Head,
    Local,
    Remote,
    Tag,
    /// Any other ref under `refs/`, by full name.
    Other,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RefLabel {
    /// Short name: `main`, `origin/main`, `v1.0`, `HEAD`.
    pub name: String,
    pub kind: RefKind,
    /// The branch HEAD points at in the worktree the log ran in (or the detached HEAD).
    pub current: bool,
}

/// The parsed log: one entry per commit, stored as flat arrays to keep a 50k-commit history
/// to a few megabytes.
#[derive(Debug, Default)]
pub struct Commits {
    hex_len: usize,
    oids: String,
    edges: Vec<Edge>,
    edge_start: Vec<u32>,
    people: Vec<(String, String)>,
    author_of: Vec<u32>,
    times: Vec<i64>,
    subjects: String,
    subject_start: Vec<u32>,
    refs: Vec<(u32, RefLabel)>,
    by_prefix: Vec<(u64, u32)>,
}

impl Commits {
    pub fn len(&self) -> usize {
        self.author_of.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Bytes held on the heap (capacities, not counting allocator overhead).
    pub fn heap_bytes(&self) -> usize {
        use std::mem::size_of;
        self.oids.capacity()
            + self.edges.capacity() * size_of::<Edge>()
            + self.edge_start.capacity() * 4
            + self
                .people
                .iter()
                .map(|(n, e)| n.capacity() + e.capacity())
                .sum::<usize>()
            + self.people.capacity() * size_of::<(String, String)>()
            + self.author_of.capacity() * 4
            + self.times.capacity() * 8
            + self.subjects.capacity()
            + self.subject_start.capacity() * 4
            + self
                .refs
                .iter()
                .map(|(_, l)| l.name.capacity())
                .sum::<usize>()
            + self.refs.capacity() * size_of::<(u32, RefLabel)>()
            + self.by_prefix.capacity() * size_of::<(u64, u32)>()
    }

    pub fn oid(&self, row: usize) -> &str {
        &self.oids[row * self.hex_len..(row + 1) * self.hex_len]
    }

    /// The parent links of a row, first parent first.
    pub fn parents(&self, row: usize) -> &[Edge] {
        &self.edges[self.edge_start[row] as usize..self.edge_start[row + 1] as usize]
    }

    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    /// Edge ids of a row's parent links (indexes into [`Commits::edges`]).
    pub fn edge_ids(&self, row: usize) -> std::ops::Range<u32> {
        self.edge_start[row]..self.edge_start[row + 1]
    }

    pub fn subject(&self, row: usize) -> &str {
        &self.subjects[self.subject_start[row] as usize..self.subject_start[row + 1] as usize]
    }

    /// Author name and email.
    pub fn author(&self, row: usize) -> (&str, &str) {
        let (name, email) = &self.people[self.author_of[row] as usize];
        (name, email)
    }

    /// Author time, seconds since the epoch.
    pub fn time(&self, row: usize) -> i64 {
        self.times[row]
    }

    pub fn refs(&self, row: usize) -> &[(u32, RefLabel)] {
        let row = row as u32;
        let start = self.refs.partition_point(|(r, _)| *r < row);
        let end = self.refs.partition_point(|(r, _)| *r <= row);
        &self.refs[start..end]
    }

    /// The row of a full object id.
    pub fn find(&self, oid: &str) -> Option<u32> {
        if oid.len() != self.hex_len {
            return None;
        }
        self.find_prefix(oid).into_iter().next()
    }

    /// Rows whose object id starts with `prefix` (at least 4 hex digits), in row order.
    pub fn find_prefix(&self, prefix: &str) -> Vec<u32> {
        let prefix = prefix.to_ascii_lowercase();
        if prefix.len() < 4
            || prefix.len() > self.hex_len
            || !prefix.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Vec::new();
        }
        let digits = prefix.len().min(16);
        let shift = 4 * (16 - digits) as u32;
        let low = u64::from_str_radix(&prefix[..digits], 16).unwrap_or(0) << shift;
        let high = if shift == 0 {
            low
        } else {
            low | ((1u64 << shift) - 1)
        };
        let start = self.by_prefix.partition_point(|(k, _)| *k < low);
        let mut rows: Vec<u32> = self.by_prefix[start..]
            .iter()
            .take_while(|(k, _)| *k <= high)
            .map(|(_, row)| *row)
            .filter(|&row| self.oid(row as usize).starts_with(&prefix))
            .collect();
        rows.sort_unstable();
        rows
    }
}

/// One commit as the graph's `git log` prints it.
#[derive(Debug, Default, Clone, Copy)]
pub struct Record<'a> {
    pub oid: &'a str,
    /// Space-separated parent ids, first parent first.
    pub parents: &'a str,
    pub author: &'a str,
    pub email: &'a str,
    /// Author time, seconds since the epoch.
    pub time: i64,
    /// `%D` with full ref names.
    pub decorations: &'a str,
    pub subject: &'a str,
}

/// Builds [`Commits`] one log record at a time. Parents are named by object id until
/// [`CommitsBuilder::finish`] resolves them to rows, since a parent comes after its child.
#[derive(Default)]
pub struct CommitsBuilder {
    commits: Commits,
    parent_oids: String,
    parent_start: Vec<u32>,
    people_index: HashMap<(String, String), u32>,
}

impl CommitsBuilder {
    pub fn new() -> Self {
        CommitsBuilder {
            parent_start: vec![0],
            ..Default::default()
        }
    }

    /// Adds the next commit in topological order.
    pub fn push(&mut self, record: Record<'_>) -> Result<(), String> {
        let Record {
            oid,
            parents,
            author,
            email,
            time,
            decorations,
            subject,
        } = record;
        let c = &mut self.commits;
        if c.hex_len == 0 {
            c.hex_len = oid.len();
            c.subject_start.push(0);
        }
        if oid.len() != c.hex_len || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("bad object id {oid:?}"));
        }
        let row = c.author_of.len() as u32;
        c.oids.push_str(&oid.to_ascii_lowercase());
        for parent in parents.split_ascii_whitespace() {
            if parent.len() != c.hex_len {
                return Err(format!("bad parent id {parent:?} of {oid}"));
            }
            self.parent_oids.push_str(&parent.to_ascii_lowercase());
        }
        self.parent_start
            .push((self.parent_oids.len() / c.hex_len) as u32);

        let key = (author.to_string(), email.to_string());
        let next = self.people_index.len() as u32;
        let person = *self.people_index.entry(key).or_insert_with_key(|key| {
            c.people.push(key.clone());
            next
        });
        c.author_of.push(person);
        c.times.push(time);
        c.subjects.push_str(subject);
        c.subject_start.push(c.subjects.len() as u32);
        for label in log::parse_decorations(decorations) {
            c.refs.push((row, label));
        }
        Ok(())
    }

    pub fn finish(mut self) -> Commits {
        let mut c = self.commits;
        let rows = c.author_of.len();
        if c.subject_start.is_empty() {
            c.subject_start.push(0);
        }
        c.by_prefix = (0..rows)
            .map(|row| {
                (
                    prefix_key(&c.oids[row * c.hex_len..(row + 1) * c.hex_len]),
                    row as u32,
                )
            })
            .collect();
        c.by_prefix.sort_unstable();

        c.edge_start = Vec::with_capacity(rows + 1);
        c.edge_start.push(0);
        c.edges = Vec::with_capacity(self.parent_oids.len() / c.hex_len.max(1));
        for row in 0..rows {
            let (from, to) = (
                self.parent_start[row] as usize,
                self.parent_start[row + 1] as usize,
            );
            for p in from..to {
                let parent = &self.parent_oids[p * c.hex_len..(p + 1) * c.hex_len];
                let down = c.find(parent).filter(|&d| d as usize > row).unwrap_or(NONE);
                c.edges.push(Edge {
                    up: row as u32,
                    down,
                });
            }
            c.edge_start.push(c.edges.len() as u32);
        }
        self.parent_oids = String::new();
        c.refs.sort_by_key(|(row, _)| *row);
        // The growth slack of the big buffers is up to half their size; give it back.
        c.oids.shrink_to_fit();
        c.subjects.shrink_to_fit();
        c.subject_start.shrink_to_fit();
        c.author_of.shrink_to_fit();
        c.times.shrink_to_fit();
        c.refs.shrink_to_fit();
        c.people.shrink_to_fit();
        c
    }
}

fn prefix_key(oid: &str) -> u64 {
    let digits = oid.len().min(16);
    u64::from_str_radix(&oid[..digits], 16).unwrap_or(0) << (4 * (16 - digits))
}

/// A parsed and laid-out history.
pub struct Graph {
    pub commits: Commits,
    pub layout: Layout,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphSummary {
    pub rows: u32,
    pub heads: u32,
    /// Running `git log` and parsing its output as it streams in.
    pub log_ms: u64,
    pub layout_ms: u64,
    /// Edges at least this many rows long are drawn as arrows at both ends.
    pub long_edge_min: u32,
    /// How many rows of a long edge stay visible next to each end.
    pub long_edge_visible: u32,
}

impl Graph {
    pub fn new(commits: Commits, options: &LayoutOptions) -> Graph {
        let layout = Layout::build(&commits, options);
        Graph { commits, layout }
    }

    /// Rows `offset..offset + count` (clipped to the history), ready to draw.
    pub fn rows(&self, offset: usize, count: usize, show_long_edges: bool) -> Vec<Row> {
        self.layout
            .rows(&self.commits, offset, count, show_long_edges)
    }

    pub fn len(&self) -> usize {
        self.commits.len()
    }

    pub fn is_empty(&self) -> bool {
        self.commits.is_empty()
    }
}

/// Reads the whole history of the repo at `path` and lays it out.
pub fn load(path: &Path, options: &LayoutOptions) -> Result<(Graph, GraphSummary), GitError> {
    let started = Instant::now();
    let mut stream = log_command().cwd(path).stream()?;
    let commits = match parse_log(&mut stream) {
        Ok(commits) => commits,
        Err(message) => {
            let err = stream.output_error(message);
            // A failing git (not a repo, no permission) explains more than the parse error.
            return Err(match stream.finish() {
                Err(git_err) => git_err,
                Ok(()) => err,
            });
        }
    };
    stream.finish()?;
    let log_ms = started.elapsed().as_millis() as u64;

    let started = Instant::now();
    let graph = Graph::new(commits, options);
    let summary = GraphSummary {
        rows: graph.len() as u32,
        heads: graph.layout.head_count() as u32,
        log_ms,
        layout_ms: started.elapsed().as_millis() as u64,
        long_edge_min: graph.layout.long_edges().min_len,
        long_edge_visible: graph.layout.long_edges().visible_part,
    };
    Ok((graph, summary))
}

#[cfg(test)]
pub mod synthetic {
    //! Histories written by hand for layout tests: `("M", &["C", "F2"])` is commit M with
    //! parents C and F2, listed children before parents.

    use super::*;

    pub fn oid(name: &str, names: &[&str]) -> String {
        let index = names
            .iter()
            .position(|n| *n == name)
            .unwrap_or_else(|| panic!("unknown commit {name}"));
        format!("{:040x}", index + 1)
    }

    /// `refs` maps a commit name to its `%D` decoration, e.g. `("M", "HEAD -> refs/heads/main")`.
    pub fn commits(history: &[(&str, &[&str])], refs: &[(&str, &str)]) -> Commits {
        let names: Vec<&str> = history.iter().map(|(n, _)| *n).collect();
        let mut builder = CommitsBuilder::new();
        for (i, (name, parents)) in history.iter().enumerate() {
            let parents: Vec<String> = parents.iter().map(|p| oid(p, &names)).collect();
            let decorations: Vec<&str> = refs
                .iter()
                .filter(|(n, _)| n == name)
                .map(|(_, d)| *d)
                .collect();
            builder
                .push(Record {
                    oid: &oid(name, &names),
                    parents: &parents.join(" "),
                    author: "Author",
                    email: "author@example.com",
                    time: 1_700_000_000 - i as i64,
                    decorations: &decorations.join(", "),
                    subject: name,
                })
                .unwrap();
        }
        builder.finish()
    }

    pub fn graph(history: &[(&str, &[&str])], refs: &[(&str, &str)]) -> Graph {
        Graph::new(commits(history, refs), &LayoutOptions::default())
    }
}

#[cfg(test)]
mod tests {
    use super::synthetic;
    use super::*;

    #[test]
    fn stores_commits_compactly_and_resolves_parents() {
        let c = synthetic::commits(
            &[("M", &["C", "F"]), ("F", &["B"]), ("C", &["B"]), ("B", &[])],
            &[
                ("M", "HEAD -> refs/heads/main, refs/remotes/origin/main"),
                ("B", "tag: refs/tags/v1"),
            ],
        );
        assert_eq!(c.len(), 4);
        assert_eq!(
            c.parents(0),
            &[Edge { up: 0, down: 2 }, Edge { up: 0, down: 1 }]
        );
        assert_eq!(c.parents(3), &[]);
        assert_eq!(c.subject(1), "F");
        assert_eq!(c.author(2), ("Author", "author@example.com"));
        assert_eq!(c.people.len(), 1, "authors are interned");
        let names: Vec<(&str, RefKind, bool)> = c
            .refs(0)
            .iter()
            .map(|(_, l)| (l.name.as_str(), l.kind, l.current))
            .collect();
        assert_eq!(
            names,
            [
                ("main", RefKind::Local, true),
                ("origin/main", RefKind::Remote, false)
            ]
        );
        assert_eq!(c.refs(3)[0].1.name, "v1");
        assert!(c.refs(1).is_empty());

        let oid = c.oid(2).to_string();
        assert_eq!(c.find(&oid), Some(2));
        assert_eq!(c.find(&oid[..39]), None, "find wants a full id");
        assert_eq!(
            c.find_prefix(&oid[..6]),
            vec![0, 1, 2, 3],
            "000000… starts every fake id"
        );
        assert_eq!(c.find_prefix(&oid[30..]), Vec::<u32>::new());
        assert_eq!(c.find_prefix("abc"), Vec::<u32>::new(), "too short");
        assert_eq!(c.find_prefix(&oid), vec![2]);
        assert_eq!(
            c.find_prefix("00000000000000000000000000000000000000"),
            vec![0, 1, 2, 3]
        );
    }

    #[test]
    fn a_parent_missing_from_the_log_has_no_lower_end() {
        let c = synthetic::commits(&[("A", &[])], &[]);
        let mut builder = CommitsBuilder::new();
        builder
            .push(Record {
                oid: c.oid(0),
                parents: &"f".repeat(40),
                ..Default::default()
            })
            .unwrap();
        let c = builder.finish();
        assert_eq!(c.parents(0), &[Edge { up: 0, down: NONE }]);
    }

    #[test]
    fn rejects_malformed_ids() {
        let mut builder = CommitsBuilder::new();
        let (a, b, c) = ("a".repeat(40), "b".repeat(40), "c".repeat(64));
        assert!(
            builder
                .push(Record {
                    oid: "xyz",
                    ..Default::default()
                })
                .is_err()
        );
        let mut builder = CommitsBuilder::new();
        builder
            .push(Record {
                oid: &a,
                ..Default::default()
            })
            .unwrap();
        assert!(
            builder
                .push(Record {
                    oid: &b,
                    parents: "abc",
                    ..Default::default()
                })
                .is_err()
        );
        assert!(
            builder
                .push(Record {
                    oid: &c,
                    ..Default::default()
                })
                .is_err()
        );
    }
}
