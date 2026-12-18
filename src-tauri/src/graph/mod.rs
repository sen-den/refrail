//! The commit graph: `git log --all --topo-order` streamed and parsed into compact per-row
//! arrays, then laid out in lanes the way the JetBrains log does (see `layout.rs`).
//!
//! Row `r` is the r-th commit in topological order: children always come before parents, so
//! every edge points down. The UI asks for windows of rows (`Graph::rows`) and virtualizes.

mod filter;
mod layout;
mod log;

use std::collections::HashMap;
use std::io::BufRead;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use serde::Serialize;

use crate::git::GitError;

pub use filter::{LogFilter, SearchIn};
pub use layout::{Arrow, Layout, LayoutOptions, Line, LongEdges, Row};
pub use log::{log_command, parse_log};

/// A parent outside the log (a shallow clone's boundary): the edge has no lower end.
pub const NONE: u32 = u32::MAX;

/// Most nearest-kept-ancestors a hidden commit passes on when a view is narrowed. Real
/// histories need one to three; the cap only guards against pathological merge fans.
const MAX_FRONTIER: usize = 16;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Author {
    pub name: String,
    pub email: String,
    pub commits: u32,
}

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

/// The rows next to a row along its edges ([`Commits::neighbors`]).
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Neighbors {
    /// The first parent's row; None for a root commit or a parent the view leaves out.
    pub parent: Option<u32>,
    /// The commit has a first parent the view leaves out (the log starts after it).
    pub parent_hidden: bool,
    /// The nearest child above (the highest row whose parents include this one), if any.
    pub child: Option<u32>,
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
    /// The row HEAD points at in the worktree the log ran in, or [`NONE`].
    head_row: u32,
    /// Rows reachable from HEAD: the current branch, which the log tints.
    in_head: Vec<bool>,
    /// Per edge: it skips commits hidden by a filter or a collapsed linear branch. Empty when
    /// nothing is hidden.
    dotted: Vec<bool>,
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
            + self.in_head.capacity()
            + self.dotted.capacity()
    }

    /// The row HEAD points at, if it is in this log.
    pub fn head_row(&self) -> Option<u32> {
        (self.head_row != NONE).then_some(self.head_row)
    }

    /// Whether HEAD reaches this row (the row is on the current branch).
    pub fn in_head(&self, row: usize) -> bool {
        self.in_head.get(row).copied().unwrap_or(false)
    }

    /// Whether an edge (by id) stands for commits that are hidden.
    pub fn is_dotted(&self, edge_id: u32) -> bool {
        self.dotted.get(edge_id as usize).copied().unwrap_or(false)
    }

    /// Authors with their commit counts, most commits first.
    pub fn authors(&self) -> Vec<Author> {
        let mut counts = vec![0u32; self.people.len()];
        for &p in &self.author_of {
            counts[p as usize] += 1;
        }
        let mut authors: Vec<Author> = self
            .people
            .iter()
            .zip(counts)
            .filter(|(_, commits)| *commits > 0)
            .map(|((name, email), commits)| Author {
                name: name.clone(),
                email: email.clone(),
                commits,
            })
            .collect();
        authors.sort_by(|a, b| b.commits.cmp(&a.commits).then(a.name.cmp(&b.name)));
        authors
    }

    /// Number of children of every row.
    fn child_counts(&self) -> Vec<u32> {
        let mut children = vec![0u32; self.len()];
        for e in self.edges.iter().filter(|e| e.down != NONE) {
            children[e.down as usize] += 1;
        }
        children
    }

    /// The commits with `keep[row]` set, in the same order, each linked to its nearest kept
    /// ancestors the way `git log --parents` rewrites parents for a path filter. A link that
    /// skips hidden commits is dotted.
    pub fn subset(&self, keep: &[bool]) -> Commits {
        let n = self.len();
        assert_eq!(keep.len(), n);
        let mut new_row = vec![NONE; n];
        let mut kept = 0u32;
        for row in 0..n {
            if keep[row] {
                new_row[row] = kept;
                kept += 1;
            }
        }
        // Nearest kept ancestors of every hidden row, parents first (bottom-up), so each row
        // reuses its parents' answers.
        let mut frontier: Vec<Vec<u32>> = vec![Vec::new(); n];
        for row in (0..n).rev() {
            if keep[row] {
                continue;
            }
            let mut found: Vec<u32> = Vec::new();
            for e in self.parents(row).iter().filter(|e| e.down != NONE) {
                let p = e.down as usize;
                let reached: &[u32] = if keep[p] { &[p as u32] } else { &frontier[p] };
                for &q in reached {
                    if found.len() < MAX_FRONTIER && !found.contains(&q) {
                        found.push(q);
                    }
                }
            }
            frontier[row] = found;
        }

        let mut c = Commits {
            hex_len: self.hex_len,
            people: self.people.clone(),
            head_row: NONE,
            ..Default::default()
        };
        c.subject_start.push(0);
        c.edge_start.push(0);
        for row in (0..n).filter(|&r| keep[r]) {
            let up = new_row[row];
            c.oids.push_str(self.oid(row));
            c.author_of.push(self.author_of[row]);
            c.times.push(self.times[row]);
            c.subjects.push_str(self.subject(row));
            c.subject_start.push(c.subjects.len() as u32);
            c.in_head.push(self.in_head(row));
            if self.head_row == row as u32 {
                c.head_row = up;
            }
            c.refs
                .extend(self.refs(row).iter().map(|(_, l)| (up, l.clone())));
            let first = c.edges.len();
            for (e, id) in self.parents(row).iter().zip(self.edge_ids(row)) {
                let mut link = |down: u32, dotted: bool| {
                    if down == NONE || !c.edges[first..].iter().any(|x| x.down == down) {
                        c.edges.push(Edge { up, down });
                        c.dotted.push(dotted);
                    }
                };
                if e.down == NONE {
                    link(NONE, false);
                } else if keep[e.down as usize] {
                    link(new_row[e.down as usize], self.is_dotted(id));
                } else {
                    for &q in &frontier[e.down as usize] {
                        link(new_row[q as usize], true);
                    }
                }
            }
            c.edge_start.push(c.edges.len() as u32);
        }
        c.by_prefix = prefix_index(&c);
        if !c.dotted.contains(&true) {
            c.dotted = Vec::new();
        }
        c
    }

    /// Rows a collapsed view hides: commits inside a linear run (one parent, one child, no
    /// refs, not HEAD) whose neighbours are inside the run too. Each run keeps its two ends,
    /// joined by a dotted edge, as the JetBrains log collapses linear branches.
    pub fn linear_interior(&self) -> Vec<bool> {
        let (linear, child_of) = self.linear();
        (0..self.len())
            .map(|r| {
                linear[r]
                    && linear[self.parents(r)[0].down as usize]
                    && linear[child_of[r] as usize]
            })
            .collect()
    }

    /// Rows that are linear (one parent, one child, no refs, not HEAD), and each row's child
    /// (one of them, for a row with several).
    fn linear(&self) -> (Vec<bool>, Vec<u32>) {
        let n = self.len();
        let children = self.child_counts();
        let mut child_of = vec![NONE; n];
        for e in self.edges.iter().filter(|e| e.down != NONE) {
            child_of[e.down as usize] = e.up;
        }
        let linear = (0..n)
            .map(|r| {
                let parents = self.parents(r);
                parents.len() == 1
                    && parents[0].down != NONE
                    && children[r] == 1
                    && self.refs(r).is_empty()
                    && self.head_row != r as u32
            })
            .collect();
        (linear, child_of)
    }

    /// The rows of the linear runs that go through `starts` or begin next to them. A click on
    /// a branch collapses its whole run: what stays is the commit above it (the branch tip)
    /// and the one below (where it forked), joined by a dotted edge.
    pub fn run_rows(&self, starts: &[usize]) -> Vec<bool> {
        let (linear, child_of) = self.linear();
        let mut hide = vec![false; self.len()];
        for &s in starts {
            hide[s] |= linear[s];
            // Down the first parents, then up the children, while the chain stays linear.
            let mut r = s;
            while let Some(p) = self
                .parents(r)
                .first()
                .map(|e| e.down)
                .filter(|&p| p != NONE)
            {
                let p = p as usize;
                if !linear[p] {
                    break;
                }
                hide[p] = true;
                r = p;
            }
            let mut r = s;
            while child_of[r] != NONE && linear[child_of[r] as usize] {
                r = child_of[r] as usize;
                hide[r] = true;
            }
        }
        hide
    }

    /// Shows again the hidden rows of each gap `(up, down)`: the hidden run that leads from
    /// the `up` row through one of its parents down to the `down` row. Hidden rows are linear,
    /// so the run follows first parents.
    pub fn open_gaps(&self, hidden: &mut [bool], gaps: &[(usize, usize)]) {
        for &(up, down) in gaps {
            for edge in self.parents(up) {
                let mut run = Vec::new();
                let mut r = edge.down;
                while r != NONE && hidden[r as usize] {
                    run.push(r as usize);
                    r = self.parents(r as usize).first().map_or(NONE, |e| e.down);
                }
                if r != NONE && r as usize == down {
                    for row in run {
                        hidden[row] = false;
                    }
                }
            }
        }
    }

    /// Rows reachable from `from` through parents without going below `last`.
    fn reach(&self, from: usize, last: usize) -> Vec<bool> {
        let mut seen = vec![false; last + 1];
        let mut stack = vec![from];
        while let Some(r) = stack.pop() {
            if r > last || seen[r] {
                continue;
            }
            seen[r] = true;
            stack.extend(
                self.parents(r)
                    .iter()
                    .filter(|e| e.down != NONE)
                    .map(|e| e.down as usize),
            );
        }
        seen
    }

    /// Which of `runs` (commits that started a collapsed run) lie on the gap from commit `up`
    /// down to commit `down`: `up` itself, or a commit between them that leads to `down`.
    pub fn on_gap(&self, up: &str, down: &str, runs: &[String]) -> Vec<String> {
        let (Some(u), Some(d)) = (self.find(up), self.find(down)) else {
            return Vec::new();
        };
        let (u, d) = (u as usize, d as usize);
        if d <= u {
            return Vec::new();
        }
        let below_up = self.reach(u, d);
        runs.iter()
            .filter(|oid| {
                self.find(oid).is_some_and(|r| {
                    let r = r as usize;
                    r == u || (r < d && below_up[r] && self.reach(r, d)[d])
                })
            })
            .cloned()
            .collect()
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

    /// A row's neighbors along its edges, for the log's ← and → (the JetBrains log's "go to
    /// parent" and "go to child"): its first parent's row and the child laid out nearest above.
    /// Dotted edges count, so a filtered or collapsed view walks to the next commit it shows.
    pub fn neighbors(&self, row: usize) -> Neighbors {
        let first = self.parents(row).first();
        let child = self
            .edges
            .iter()
            .filter(|e| e.down == row as u32)
            .map(|e| e.up)
            .max();
        Neighbors {
            parent: first.and_then(|e| (e.down != NONE).then_some(e.down)),
            parent_hidden: first.is_some_and(|e| e.down == NONE),
            child,
        }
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
        c.by_prefix = prefix_index(&c);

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
        mark_head(&mut c);
        c
    }
}

/// Finds the row HEAD points at (its branch label is `current`, or a detached `HEAD` label)
/// and marks every row it reaches.
fn mark_head(c: &mut Commits) {
    c.head_row = c
        .refs
        .iter()
        .find(|(_, l)| l.current)
        .map_or(NONE, |(row, _)| *row);
    c.in_head = vec![false; c.len()];
    if c.head_row == NONE {
        return;
    }
    let mut stack = vec![c.head_row];
    while let Some(row) = stack.pop() {
        if std::mem::replace(&mut c.in_head[row as usize], true) {
            continue;
        }
        stack.extend(
            c.parents(row as usize)
                .iter()
                .map(|e| e.down)
                .filter(|&d| d != NONE && !c.in_head[d as usize]),
        );
    }
}

fn prefix_index(c: &Commits) -> Vec<(u64, u32)> {
    let mut index: Vec<(u64, u32)> = (0..c.len())
        .map(|row| (prefix_key(c.oid(row)), row as u32))
        .collect();
    index.sort_unstable();
    index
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
    /// The name `graph_rows` and the other graph commands know this view by.
    pub key: String,
    pub rows: u32,
    pub heads: u32,
    /// The row HEAD points at, when it is in this view.
    pub head_row: Option<u32>,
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

impl Graph {
    fn summary(&self, log_ms: u64, layout_ms: u64) -> GraphSummary {
        GraphSummary {
            key: String::new(),
            rows: self.len() as u32,
            heads: self.layout.head_count() as u32,
            head_row: self.commits.head_row(),
            log_ms,
            layout_ms,
            long_edge_min: self.layout.long_edges().min_len,
            long_edge_visible: self.layout.long_edges().visible_part,
        }
    }
}

/// Reads the history of the repo at `path` that git itself narrows: the filter's branches
/// (all refs when it names none) and paths. Users, dates, text and collapsing are applied
/// afterwards by [`narrow`].
pub fn load(
    path: &Path,
    filter: &LogFilter,
    options: &LayoutOptions,
) -> Result<(Graph, GraphSummary), GitError> {
    let started = Instant::now();
    let mut stream = log_command(filter).cwd(path).stream()?;
    let commits = match parse_log(&mut stream, filter.first_parent) {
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
    let summary = graph.summary(log_ms, started.elapsed().as_millis() as u64);
    Ok((graph, summary))
}

/// Narrows a history loaded by [`load`] (for the same branches and paths) to the commits that
/// match the filter's users, dates and text, then collapses linear branches if asked. Hidden
/// commits are bridged by dotted edges.
pub fn narrow(
    base: &Graph,
    path: &Path,
    filter: &LogFilter,
    options: &LayoutOptions,
) -> Result<(Graph, GraphSummary), GitError> {
    narrow_watched(base, path, filter, options, None, &|_| {})
}

/// [`narrow`], telling `found` how many commits matched so far as git finds them (a search of
/// the code takes seconds to minutes) and stopping git once `cancel` is set.
pub fn narrow_watched(
    base: &Graph,
    path: &Path,
    filter: &LogFilter,
    options: &LayoutOptions,
    cancel: Option<Arc<AtomicBool>>,
    found: &dyn Fn(usize),
) -> Result<(Graph, GraphSummary), GitError> {
    let started = Instant::now();
    let commits = &base.commits;
    let mut keep = vec![true; commits.len()];
    if let Some(mut command) = filter::match_command(filter) {
        if let Some(flag) = cancel {
            command = command.cancel_on(flag);
        }
        let mut stream = command.cwd(path).stream()?;
        keep.fill(false);
        let mut matched = 0;
        let mut line = String::new();
        loop {
            line.clear();
            match stream.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => return Err(stream.output_error(e.to_string())),
            }
            if let Some(row) = commits.find(line.trim())
                && !keep[row as usize]
            {
                keep[row as usize] = true;
                matched += 1;
                found(matched);
            }
        }
        stream.finish()?;
        if let Some(prefix) = filter.hash_prefix() {
            for row in commits.find_prefix(prefix) {
                keep[row as usize] = true;
            }
        }
    }
    if filter.no_merges {
        for (row, kept) in keep.iter_mut().enumerate() {
            if commits.parents(row).len() > 1 {
                *kept = false;
            }
        }
    }
    let log_ms = started.elapsed().as_millis() as u64;

    let started = Instant::now();
    let mut narrowed = commits.subset(&keep);
    // The rows of the full history each shown row comes from, to keep their colors.
    let mut source: Vec<usize> = (0..commits.len()).filter(|&r| keep[r]).collect();
    let runs: Vec<usize> = filter
        .collapse_runs
        .iter()
        .filter_map(|oid| narrowed.find(oid).map(|r| r as usize))
        .collect();
    if filter.collapse_linear || !runs.is_empty() {
        let mut hidden = if filter.collapse_linear {
            narrowed.linear_interior()
        } else {
            narrowed.run_rows(&runs)
        };
        let gaps: Vec<(usize, usize)> = filter
            .expanded
            .iter()
            .filter_map(|[up, down]| {
                Some((narrowed.find(up)? as usize, narrowed.find(down)? as usize))
            })
            .collect();
        narrowed.open_gaps(&mut hidden, &gaps);
        let keep: Vec<bool> = hidden.iter().map(|h| !h).collect();
        narrowed = narrowed.subset(&keep);
        source = source
            .into_iter()
            .zip(keep)
            .filter_map(|(r, k)| k.then_some(r))
            .collect();
    }
    // The trunk stays on the left even where the filter hides the commit naming it.
    let trunk: Vec<u32> = source.iter().map(|&r| base.layout.trunk_line(r)).collect();
    let layout = Layout::build_with_trunk(&narrowed, options, Some(&trunk));
    let mut graph = Graph {
        commits: narrowed,
        layout,
    };
    // A lane keeps the color it has in the full history, as in the JetBrains log, even when
    // the filter hides the commit that carries its branch name.
    graph
        .layout
        .set_row_colors(source.iter().map(|&r| base.layout.row_color(r)).collect());
    let summary = graph.summary(log_ms, started.elapsed().as_millis() as u64);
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
    fn neighbors_walk_first_parents_and_nearest_children() {
        // M merges F into C; F and C both grew from B; X is a second root.
        let c = synthetic::commits(
            &[
                ("M", &["C", "F"]),
                ("F", &["B"]),
                ("C", &["B"]),
                ("B", &[]),
                ("X", &[]),
            ],
            &[],
        );
        let n = |row| c.neighbors(row);
        assert_eq!(
            n(0),
            Neighbors {
                parent: Some(2),
                parent_hidden: false,
                child: None
            },
            "a merge's first parent, the tip has no child"
        );
        assert_eq!(n(1).child, Some(0), "the merge is F's child too");
        assert_eq!(n(2).parent, Some(3));
        assert_eq!(n(3).child, Some(2), "of F and C, the one laid out nearest");
        assert_eq!(
            n(3),
            Neighbors {
                parent: None,
                parent_hidden: false,
                child: Some(2)
            }
        );
        assert_eq!(n(4).child, None);
    }

    #[test]
    fn neighbors_say_when_the_parent_is_outside_the_view() {
        // A shallow or path-limited log: C's parent is not in it.
        let names = ["C", "B"];
        let mut builder = CommitsBuilder::new();
        builder
            .push(Record {
                oid: &synthetic::oid("C", &names),
                parents: &"f".repeat(40),
                author: "Author",
                email: "author@example.com",
                time: 1_700_000_000,
                decorations: "",
                subject: "C",
            })
            .unwrap();
        let c = builder.finish();
        assert_eq!(
            c.neighbors(0),
            Neighbors {
                parent: None,
                parent_hidden: true,
                child: None
            }
        );
    }

    fn links(c: &Commits) -> Vec<Vec<(u32, bool)>> {
        (0..c.len())
            .map(|r| {
                c.parents(r)
                    .iter()
                    .zip(c.edge_ids(r))
                    .map(|(e, id)| (e.down, c.is_dotted(id)))
                    .collect()
            })
            .collect()
    }

    /// M merges F2 into main; keeping M, F1 and A links M to A (through C and B) and to F1
    /// (through F2), each by a dotted edge.
    #[test]
    fn a_subset_links_commits_to_their_nearest_kept_ancestors() {
        let c = synthetic::commits(
            &[
                ("M", &["C", "F2"]),
                ("F2", &["F1"]),
                ("F1", &["B"]),
                ("C", &["B"]),
                ("B", &["A"]),
                ("A", &[]),
            ],
            &[
                ("M", "HEAD -> refs/heads/main"),
                ("F1", "refs/heads/feature"),
            ],
        );
        let keep = [true, false, true, false, false, true];
        let s = c.subset(&keep);
        assert_eq!(s.len(), 3);
        assert_eq!((s.subject(0), s.subject(1), s.subject(2)), ("M", "F1", "A"));
        assert_eq!(
            links(&s),
            [vec![(2, true), (1, true)], vec![(2, true)], vec![]]
        );
        assert_eq!(s.refs(1)[0].1.name, "feature");
        assert_eq!(s.head_row(), Some(0));
        assert_eq!(s.find(c.oid(2)), Some(1));
        assert_eq!(s.author(1), ("Author", "author@example.com"));

        // Keeping everything changes nothing and draws no dotted edge.
        let all = c.subset(&[true; 6]);
        assert_eq!(links(&all), links(&c));
        assert!(all.dotted.is_empty());
    }

    #[test]
    fn collapsing_keeps_the_ends_of_each_linear_run() {
        let c = synthetic::commits(
            &[
                ("C5", &["C4"]),
                ("C4", &["C3"]),
                ("C3", &["C2"]),
                ("C2", &["C1"]),
                ("C1", &["C0"]),
                ("C0", &[]),
            ],
            &[("C5", "HEAD -> refs/heads/main")],
        );
        let hidden = c.linear_interior();
        assert_eq!(hidden, [false, false, true, true, false, false]);
        let keep: Vec<bool> = hidden.iter().map(|h| !h).collect();
        let s = c.subset(&keep);
        let subjects: Vec<&str> = (0..s.len()).map(|r| s.subject(r)).collect();
        assert_eq!(subjects, ["C5", "C4", "C1", "C0"]);
        assert_eq!(
            links(&s),
            [vec![(1, false)], vec![(2, true)], vec![(3, false)], vec![]]
        );
    }

    /// main: C9 (main) C8 C7 C6 C5 (tag) C4 C3 C2 C1 C0. Collapsed, C7 and C3..C2 hide behind
    /// two dotted edges, C8 -> C6 and C4 -> C1.
    fn two_runs() -> Commits {
        let names = ["C9", "C8", "C7", "C6", "C5", "C4", "C3", "C2", "C1", "C0"];
        let history: Vec<(&str, Vec<&str>)> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (*n, names.get(i + 1).into_iter().copied().collect()))
            .collect();
        let history: Vec<(&str, &[&str])> =
            history.iter().map(|(n, p)| (*n, p.as_slice())).collect();
        synthetic::commits(
            &history,
            &[
                ("C9", "HEAD -> refs/heads/main"),
                ("C5", "tag: refs/tags/t"),
            ],
        )
    }

    #[test]
    fn a_clicked_gap_opens_while_the_other_stays_collapsed() {
        let c = two_runs();
        let name = |r: usize| c.subject(r).to_string();
        let mut hidden = c.linear_interior();
        let hid = |h: &[bool]| (0..c.len()).filter(|&r| h[r]).map(name).collect::<Vec<_>>();
        assert_eq!(hid(&hidden), ["C7", "C3", "C2"]);
        // The gap C4 -> C1 (rows 5 and 8) opens; C7 stays hidden.
        c.open_gaps(&mut hidden, &[(5, 8)]);
        assert_eq!(hid(&hidden), ["C7"]);
        // A pair that is no gap of hidden commits opens nothing.
        let mut again = c.linear_interior();
        c.open_gaps(&mut again, &[(0, 1), (1, 4)]);
        assert_eq!(hid(&again), ["C7", "C3", "C2"]);

        // Through narrow, by commit ids, as the UI asks for it.
        let graph = Graph::new(two_runs(), &LayoutOptions::default());
        let filter = LogFilter {
            collapse_linear: true,
            expanded: vec![[c.oid(5).to_string(), c.oid(8).to_string()]],
            ..Default::default()
        };
        let (view, _) = narrow(&graph, Path::new("."), &filter, &LayoutOptions::default()).unwrap();
        let shown: Vec<&str> = (0..view.commits.len())
            .map(|r| view.commits.subject(r))
            .collect();
        assert_eq!(
            shown,
            ["C9", "C8", "C6", "C5", "C4", "C3", "C2", "C1", "C0"]
        );
        // The remaining dotted edge carries its two rows for the click.
        let rows = view.rows(0, 3, false);
        assert!(rows[1].lines.iter().any(|l| l.gap == Some([1, 2])));
    }

    #[test]
    fn finds_the_collapsed_runs_on_a_gap() {
        let c = two_runs();
        let runs: Vec<String> = ["C7", "C3", "C8", "C0"]
            .iter()
            .map(|n| {
                c.oid((0..c.len()).find(|&r| c.subject(r) == *n).unwrap())
                    .to_string()
            })
            .collect();
        // The gap C8 -> C6 holds C7, and C8 is its upper end; C3 and C0 lie elsewhere.
        assert_eq!(
            c.on_gap(c.oid(1), c.oid(3), &runs),
            [runs[0].clone(), runs[2].clone()]
        );
        assert_eq!(c.on_gap(c.oid(5), c.oid(8), &runs), [runs[1].clone()]);
        assert!(c.on_gap(c.oid(3), c.oid(1), &runs).is_empty());
    }

    #[test]
    fn marks_the_rows_head_reaches() {
        let c = synthetic::commits(
            &[("F", &["B"]), ("M", &["B"]), ("B", &["A"]), ("A", &[])],
            &[
                ("F", "refs/heads/feature"),
                ("M", "HEAD -> refs/heads/main"),
            ],
        );
        assert_eq!(c.head_row(), Some(1));
        let reached: Vec<bool> = (0..c.len()).map(|r| c.in_head(r)).collect();
        assert_eq!(reached, [false, true, true, true]);
        let rows = Graph::new(c, &LayoutOptions::default()).rows(0, 4, false);
        let heads: Vec<bool> = rows.iter().map(|r| r.is_head).collect();
        assert_eq!(heads, [false, true, false, false]);

        let detached = synthetic::commits(&[("X", &["Y"]), ("Y", &[])], &[("Y", "HEAD")]);
        assert_eq!(detached.head_row(), Some(1));
        assert!(!detached.in_head(0));
        let none = synthetic::commits(&[("X", &[])], &[]);
        assert_eq!(none.head_row(), None);
    }

    #[test]
    fn counts_commits_per_author() {
        let c = synthetic::commits(&[("B", &["A"]), ("A", &[])], &[]);
        assert_eq!(
            c.authors(),
            [Author {
                name: "Author".into(),
                email: "author@example.com".into(),
                commits: 2
            }]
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
