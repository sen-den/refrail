//! Lane layout the way the JetBrains (IntelliJ) VCS log computes it, except that the trunk is a
//! straight line on the left.
//!
//! 1. **Trunk lines.** The trunk branches (`master`, `main`, `dev` by default, `origin/<name>`
//!    before the local `<name>`) are laid out first, whether or not anything grows from them.
//!    Each one's first-parent line, down to where it meets a line laid out before it, takes the
//!    next layout index. A trunk lying on another's line (an old `master` under `dev`, a local
//!    `dev` behind `origin/dev`) adds no line of its own. JetBrains orders only heads, so a
//!    trunk with a branch on its tip lost its place there.
//! 2. **Layout index.** Then the commits merged into the trunk lines, as the depth-first walk
//!    below would find them, and then the heads (commits without children) by branch priority:
//!    local branches, remote branches, tags, by name. A depth-first walk from each head in that
//!    order, first parent first, gives every commit a layout index; the index grows by one each
//!    time the walk hits a commit with no unvisited parent. So a head's first-parent chain shares
//!    one index, and each side branch discovered on the way back up gets the next one.
//! 3. **Positions.** A row holds its commit and every edge passing through it. They are sorted
//!    by layout index (an edge counts as the larger index of its two ends, ties broken by
//!    structure), and an element's lane is its place in that order. Nothing is kept between
//!    rows, which is why lanes stay put without a lane allocator. The trunk lines have the
//!    lowest indexes, so they are leftmost wherever they pass; rows above the topmost trunk
//!    commit keep lane 0 empty, so branches newer than the trunk sit to its right too.
//! 4. **Colors.** The first-parent chain of a head takes the color of its branch: a hash of the
//!    branch name, with the remote prefix dropped so `feature` and `origin/feature` match and a
//!    lane keeps its color across fetches and refreshes. Side fragments are colored by their
//!    layout index. An edge takes the color of its end with the larger index. Unlike JetBrains,
//!    a trunk (`dev`, `main`, `master`) keeps its own color from its tip down its line even
//!    when a branch grows from the tip (the tip is then no head, and its line would take that
//!    branch's color): the UI shows the same color for a branch in the tree, on its labels and
//!    on its lane. Only colors change; the lanes are as the walk laid them out.
//! 5. **Long edges.** If more than 10% of the first 20,000 rows' edges span 30+ rows, edges of 30+
//!    rows are cut to one row at each end; otherwise only edges of 1,000+ rows are cut, keeping 250
//!    rows at each end. A cut edge takes no lane in between and ends in an arrow that knows the
//!    row at the other end, so the UI can draw it and jump there. An edge between two trunk
//!    commits is never cut, so the trunk stays whole past a big merged branch.
//!
//! Colors are ids: the UI maps one to its palette with `palette[id.rem_euclid(len)]`.

use std::cmp::Ordering;
use std::collections::HashMap;

use serde::Serialize;

use super::{Commits, Edge, NONE, RefKind, RefLabel};

/// The color id of a head that carries no ref at all.
const DEFAULT_COLOR: i32 = 0;

const LONG_EDGE: u32 = 30;
const LONG_EDGE_PART: u32 = 1;
const VERY_LONG_EDGE: u32 = 1000;
const VERY_LONG_EDGE_PART: u32 = 250;
const LONG_EDGE_SAMPLE_ROWS: usize = 20_000;
const LONG_EDGE_SHARE: f64 = 0.1;

/// Rows between snapshots of the edges passing through, used to start a window anywhere.
const CHECKPOINT: usize = 256;

#[derive(Debug, Clone)]
pub struct LayoutOptions {
    /// Branch names laid out first, in this order; `origin/<name>` comes before each one, as the
    /// line everyone shares.
    pub trunk: Vec<String>,
}

impl Default for LayoutOptions {
    fn default() -> Self {
        LayoutOptions {
            trunk: ["master", "main", "dev"].map(String::from).to_vec(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LongEdges {
    /// Edges spanning at least this many rows are cut.
    pub min_len: u32,
    /// Rows of a cut edge kept visible next to each of its ends.
    pub visible_part: u32,
}

/// One drawable row of the graph.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub row: u32,
    pub oid: String,
    pub subject: String,
    pub author: String,
    pub email: String,
    /// Author time, seconds since the epoch.
    pub time: i64,
    pub parents: u32,
    pub refs: Vec<RefLabel>,
    /// HEAD reaches this commit: it is on the current branch.
    pub in_head: bool,
    /// HEAD points at this commit.
    pub is_head: bool,
    /// Arrived on origin since the repo was last opened (set by `graph_rows`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unseen: bool,
    /// The commit's lane (0 = leftmost) and color id.
    pub lane: u16,
    pub color: i32,
    /// Lanes used in this row: the commit plus the edges passing through.
    pub width: u16,
    /// Edge halves to draw in this row.
    pub lines: Vec<Line>,
    /// Ends of cut long edges (and of parents outside the log) in this row.
    pub arrows: Vec<Arrow>,
}

/// Half of an edge between this row and the next (`up == false`) or the previous one. Draw it
/// from (`from`, row middle) to the row boundary halfway towards lane `to` of that other row.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    pub from: u16,
    pub to: u16,
    pub up: bool,
    pub color: i32,
    /// The edge stands for hidden commits (a filter or a collapsed linear branch).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dotted: bool,
    /// A dotted edge's two ends (rows of this view), so a click can open just this gap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<[u32; 2]>,
}

/// The visible end of a cut edge in lane `lane`, pointing up or down towards its hidden part.
/// `target` is the row at the other end of the edge, or None for a parent outside the log.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Arrow {
    pub lane: u16,
    pub up: bool,
    pub color: i32,
    pub target: Option<u32>,
}

/// The layout of one history. Rows are produced on demand from it.
pub struct Layout {
    layout_index: Vec<u32>,
    /// Per head, in layout order: the layout index its walk started at and its branch color.
    head_start: Vec<u32>,
    head_color: Vec<i32>,
    long: LongEdges,
    /// Edge ids passing through row `k * CHECKPOINT`.
    checkpoints: Vec<Vec<u32>>,
    /// Per-row color ids that replace the layout's own (see `set_row_colors`).
    row_colors: Option<Vec<i32>>,
    /// Layout indexes below this one belong to trunk lines.
    trunk_end: u32,
    /// The topmost trunk commit's row: the rows above it keep lane 0 empty (0 without a trunk).
    trunk_top: u32,
}

/// An element of a row: its commit or an edge passing through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Elem {
    Node(u32),
    Edge(u32),
}

impl Layout {
    pub fn build(commits: &Commits, options: &LayoutOptions) -> Layout {
        Layout::build_with_trunk(commits, options, None)
    }

    /// `trunk`, when given, names the trunk line each row lies on (`NONE` for none) instead of
    /// the trunk refs: a filtered view passes the lines of the full history, so its trunk stays
    /// on the left even where the filter hides the commit carrying the trunk's name.
    pub fn build_with_trunk(
        commits: &Commits,
        options: &LayoutOptions,
        trunk: Option<&[u32]>,
    ) -> Layout {
        let n = commits.len();
        let edges = commits.edges();
        let mut layout_index = vec![0u32; n];
        let mut current = 1u32;
        let mut head_start = Vec::new();
        let mut head_color = Vec::new();
        let mut stack: Vec<u32> = Vec::new();

        // The trunk lines first, each down its first parents until it meets one laid out before.
        let starts: Vec<u32> = match trunk {
            Some(line) => {
                let mut rows: Vec<u32> = (0..n as u32)
                    .filter(|&r| line[r as usize] != NONE)
                    .collect();
                rows.sort_by_key(|&r| (line[r as usize], r));
                rows
            }
            None => {
                let mut tips: Vec<(usize, u32)> = (0..n as u32)
                    .filter_map(|r| {
                        let rank = commits
                            .refs(r as usize)
                            .iter()
                            .map(|(_, l)| trunk_rank(l, &options.trunk))
                            .min()?;
                        (rank != usize::MAX).then_some((rank, r))
                    })
                    .collect();
                tips.sort_unstable();
                tips.into_iter().map(|(_, r)| r).collect()
            }
        };
        let mut lines: Vec<Vec<u32>> = Vec::new();
        for start in starts {
            if layout_index[start as usize] != 0 {
                continue;
            }
            head_start.push(current);
            head_color.push(branch_color(commits.refs(start as usize), &options.trunk));
            let mut line = vec![start];
            layout_index[start as usize] = current;
            let mut node = start as usize;
            loop {
                let parents = commits.parents(node).iter().map(|e| e.down);
                let unvisited = |&p: &u32| p != NONE && layout_index[p as usize] == 0;
                let next = match trunk {
                    // Through a filter the next trunk commit may be any rewritten parent.
                    Some(on) => parents
                        .filter(unvisited)
                        .find(|&p| on[p as usize] == on[node]),
                    None => parents.take(1).find(unvisited),
                };
                let Some(next) = next else { break };
                layout_index[next as usize] = current;
                line.push(next);
                node = next as usize;
            }
            lines.push(line);
            current += 1;
        }
        let trunk_end = current;
        let trunk_top = lines.iter().map(|l| l[0]).min().unwrap_or(0);

        // What was merged into the trunk lines, found bottom-up as a walk from their tips would.
        for line in &lines {
            for &node in line.iter().rev() {
                walk(commits, &mut layout_index, &mut current, &mut stack, node);
            }
        }

        // Then a depth-first walk from each head, first parent first (GraphLayoutBuilder).
        let mut has_child = vec![false; n];
        for e in edges.iter().filter(|e| e.down != NONE) {
            has_child[e.down as usize] = true;
        }
        let mut heads: Vec<u32> = (0..n as u32)
            .filter(|&r| !has_child[r as usize] && layout_index[r as usize] == 0)
            .collect();
        let keys: HashMap<u32, HeadKey> = heads
            .iter()
            .map(|&h| (h, head_key(commits.refs(h as usize), h, &options.trunk)))
            .collect();
        heads.sort_by(|a, b| keys[a].cmp(&keys[b]));
        for &head in &heads {
            if layout_index[head as usize] != 0 {
                continue;
            }
            head_start.push(current);
            head_color.push(branch_color(commits.refs(head as usize), &options.trunk));
            walk(commits, &mut layout_index, &mut current, &mut stack, head);
        }

        let long = choose_long_edges(commits);

        let mut checkpoints = Vec::with_capacity(n / CHECKPOINT + 1);
        let mut active: Vec<u32> = Vec::new();
        for row in 0..n {
            if row % CHECKPOINT == 0 {
                checkpoints.push(active.clone());
            }
            advance(commits, &mut active, row);
        }

        let mut layout = Layout {
            layout_index,
            head_start,
            head_color,
            long,
            checkpoints,
            row_colors: None,
            trunk_end,
            trunk_top,
        };
        layout.color_trunks(commits, &options.trunk);
        layout
    }

    /// The trunk line a row lies on (its layout index), or `NONE`.
    pub fn trunk_line(&self, row: usize) -> u32 {
        let li = self.layout_index[row];
        if li < self.trunk_end { li } else { NONE }
    }

    fn on_trunk(&self, row: u32) -> bool {
        row != NONE && self.li(row) < self.trunk_end
    }

    /// Lanes are shifted right by one in the rows above the trunk, keeping lane 0 for it.
    fn shift(&self, row: usize) -> u16 {
        u16::from((row as u32) < self.trunk_top)
    }

    /// Gives each trunk's line, from its tip down its first parents while the walk kept it in one
    /// fragment, the trunk's own color. Lower trunks first, so where they share history the
    /// higher one (master, then main, then dev) wins.
    fn color_trunks(&mut self, commits: &Commits, trunk: &[String]) {
        let mut tips: Vec<(usize, usize)> = (0..commits.len())
            .filter_map(|r| {
                let rank = commits
                    .refs(r)
                    .iter()
                    .map(|(_, l)| trunk_rank(l, trunk))
                    .min()?;
                (rank != usize::MAX).then_some((rank, r))
            })
            .collect();
        if tips.is_empty() {
            return;
        }
        tips.sort_by_key(|t| std::cmp::Reverse(t.0));
        let mut colors: Vec<i32> = (0..commits.len())
            .map(|r| self.color(self.layout_index[r]))
            .collect();
        for (_, tip) in tips {
            let color = branch_color(commits.refs(tip), trunk);
            let line = self.layout_index[tip];
            let mut r = tip;
            loop {
                colors[r] = color;
                match commits.parents(r).first().map(|e| e.down) {
                    Some(p) if p != NONE && self.layout_index[p as usize] == line => r = p as usize,
                    _ => break,
                }
            }
        }
        self.row_colors = Some(colors);
    }

    pub fn long_edges(&self) -> LongEdges {
        self.long
    }

    pub fn head_count(&self) -> usize {
        self.head_start.len()
    }

    /// Bytes held on the heap (capacities, not counting allocator overhead).
    pub fn heap_bytes(&self) -> usize {
        self.layout_index.capacity() * 4
            + self.head_start.capacity() * 4
            + self.head_color.capacity() * 4
            + self
                .checkpoints
                .iter()
                .map(|c| c.capacity() * 4 + 24)
                .sum::<usize>()
            + self.row_colors.as_ref().map_or(0, |c| c.capacity() * 4)
    }

    /// The layout index of a row (exposed for tests and diagnostics).
    pub fn layout_index(&self, row: usize) -> u32 {
        self.layout_index[row]
    }

    /// Rows `offset..offset + count`, clipped to the history.
    pub fn rows(
        &self,
        commits: &Commits,
        offset: usize,
        count: usize,
        show_long_edges: bool,
    ) -> Vec<Row> {
        let n = commits.len();
        let start = offset.min(n);
        let end = offset.saturating_add(count).min(n);
        if start >= end {
            return Vec::new();
        }
        // Lines need the order of the rows just above and below the window too.
        let first = start.saturating_sub(1);
        let last = (end + 1).min(n);

        let edges = commits.edges();
        let mut active = self.passing(commits, first);
        let mut order: Vec<Vec<Elem>> = Vec::with_capacity(last - first);
        let mut place: Vec<HashMap<Elem, u16>> = Vec::with_capacity(last - first);
        for row in first..last {
            // Sorted ids first: the element comparator is structural, so the same input order
            // keeps a window identical to the same rows of a full pass.
            let mut visible: Vec<u32> = active
                .iter()
                .copied()
                .filter(|&e| self.visible(edges[e as usize], row, show_long_edges))
                .collect();
            visible.sort_unstable();
            let mut elems = Vec::with_capacity(visible.len() + 1);
            elems.push(Elem::Node(row as u32));
            elems.extend(visible.into_iter().map(Elem::Edge));
            merge_sort(&mut elems, &|a, b| self.compare(edges, a, b));
            place.push(
                elems
                    .iter()
                    .enumerate()
                    .map(|(i, &e)| (e, i as u16 + self.shift(row)))
                    .collect(),
            );
            order.push(elems);
            advance(commits, &mut active, row);
        }

        // Edge halves between each row and the next: computed once, drawn in both rows.
        let mut down_lines: Vec<Vec<Line>> = vec![Vec::new(); last - first];
        let mut down_arrows: Vec<Vec<Arrow>> = vec![Vec::new(); last - first];
        for row in first..end {
            let i = row - first;
            for (lane, &elem) in order[i].iter().enumerate() {
                let lane = lane as u16 + self.shift(row);
                let mut link = |edge_id: u32| {
                    let edge = edges[edge_id as usize];
                    let color = self.edge_color(edge);
                    let below = if edge.down == NONE {
                        None
                    } else if edge.down as usize == row + 1 {
                        place.get(i + 1).and_then(|p| p.get(&Elem::Node(edge.down)))
                    } else if self.visible(edge, row + 1, show_long_edges) {
                        place.get(i + 1).and_then(|p| p.get(&Elem::Edge(edge_id)))
                    } else {
                        None
                    };
                    match below {
                        Some(&to) => down_lines[i].push(Line {
                            from: lane,
                            to,
                            up: false,
                            color,
                            dotted: commits.is_dotted(edge_id),
                            gap: commits.is_dotted(edge_id).then_some([edge.up, edge.down]),
                        }),
                        None => down_arrows[i].push(Arrow {
                            lane,
                            up: false,
                            color,
                            target: (edge.down != NONE).then_some(edge.down),
                        }),
                    }
                };
                match elem {
                    Elem::Node(r) => commits.edge_ids(r as usize).for_each(&mut link),
                    Elem::Edge(e) => link(e),
                }
            }
        }

        (start..end)
            .map(|row| {
                let i = row - first;
                let (name, email) = commits.author(row);
                let lane = place[i][&Elem::Node(row as u32)];
                let mut lines = down_lines[i].clone();
                let mut arrows = down_arrows[i].clone();
                if row > first {
                    lines.extend(down_lines[i - 1].iter().map(|l| Line {
                        from: l.to,
                        to: l.from,
                        up: true,
                        color: l.color,
                        dotted: l.dotted,
                        gap: l.gap,
                    }));
                }
                for (lane, &elem) in order[i].iter().enumerate() {
                    if let Elem::Edge(e) = elem {
                        let edge = edges[e as usize];
                        if edge.up as usize != row - 1
                            && !self.visible(edge, row - 1, show_long_edges)
                        {
                            arrows.push(Arrow {
                                lane: lane as u16 + self.shift(row),
                                up: true,
                                color: self.edge_color(edge),
                                target: Some(edge.up),
                            });
                        }
                    }
                }
                Row {
                    row: row as u32,
                    oid: commits.oid(row).to_string(),
                    subject: commits.subject(row).to_string(),
                    author: name.to_string(),
                    email: email.to_string(),
                    time: commits.time(row),
                    parents: commits.parents(row).len() as u32,
                    refs: commits.refs(row).iter().map(|(_, l)| l.clone()).collect(),
                    in_head: commits.in_head(row),
                    is_head: commits.head_row() == Some(row as u32),
                    unseen: false,
                    lane,
                    color: self.row_color(row),
                    width: order[i].len() as u16 + self.shift(row),
                    lines,
                    arrows,
                }
            })
            .collect()
    }

    /// Edge ids passing through `row` (child above it, parent below it), from the nearest
    /// checkpoint.
    fn passing(&self, commits: &Commits, row: usize) -> Vec<u32> {
        let edges = commits.edges();
        let base = row / CHECKPOINT * CHECKPOINT;
        let mut active: Vec<u32> = self.checkpoints[row / CHECKPOINT]
            .iter()
            .copied()
            .filter(|&e| edges[e as usize].down as usize > row)
            .collect();
        for r in base..row {
            active.extend(commits.edge_ids(r).filter(|&e| {
                let down = edges[e as usize].down;
                down != NONE && down as usize > row
            }));
        }
        active
    }

    fn visible(&self, edge: Edge, row: usize, show_long_edges: bool) -> bool {
        let (up, down, row) = (edge.up, edge.down, row as u32);
        if show_long_edges
            || down - up < self.long.min_len
            || (self.on_trunk(up) && self.on_trunk(down))
        {
            return true;
        }
        row - up <= self.long.visible_part || down - row <= self.long.visible_part
    }

    fn li(&self, row: u32) -> u32 {
        self.layout_index[row as usize]
    }

    /// GraphElementComparatorByLayoutIndex, for the elements of one row.
    fn compare(&self, edges: &[Edge], a: Elem, b: Elem) -> Ordering {
        match (a, b) {
            (Elem::Edge(x), Elem::Edge(y)) => {
                let (ex, ey) = (edges[x as usize], edges[y as usize]);
                if ex.up == ey.up {
                    self.li(ex.down)
                        .cmp(&self.li(ey.down))
                        .then(ex.down.cmp(&ey.down))
                        .then(x.cmp(&y))
                } else if ex.up < ey.up {
                    self.compare_edge_node(ex, ey.up)
                } else {
                    self.compare_edge_node(ey, ex.up).reverse()
                }
            }
            (Elem::Edge(x), Elem::Node(n)) => self.compare_edge_node(edges[x as usize], n),
            (Elem::Node(n), Elem::Edge(x)) => {
                self.compare_edge_node(edges[x as usize], n).reverse()
            }
            (Elem::Node(m), Elem::Node(n)) => m.cmp(&n),
        }
    }

    fn compare_edge_node(&self, edge: Edge, node: u32) -> Ordering {
        let edge_li = self.li(edge.up).max(self.li(edge.down));
        edge_li.cmp(&self.li(node)).then(edge.up.cmp(&node))
    }

    /// The color id of a layout index: its head's branch color on the head's own chain, the
    /// index itself on side fragments.
    fn color(&self, layout_index: u32) -> i32 {
        let head = self
            .head_start
            .partition_point(|&s| s <= layout_index)
            .saturating_sub(1);
        match self.head_start.get(head) {
            Some(&start) if start == layout_index => self.head_color[head],
            _ => layout_index as i32,
        }
    }

    /// The color id of a row: given from outside (a filtered view keeps the colors of the full
    /// history), or from its layout index.
    pub fn row_color(&self, row: usize) -> i32 {
        match &self.row_colors {
            Some(colors) => colors[row],
            None => self.color(self.layout_index[row]),
        }
    }

    /// An edge takes the color of its end with the larger layout index.
    fn edge_color(&self, edge: Edge) -> i32 {
        let row = if edge.down != NONE && self.li(edge.down) > self.li(edge.up) {
            edge.down
        } else {
            edge.up
        };
        self.row_color(row as usize)
    }

    /// Colors rows as given (one id per row) instead of by this layout's own heads.
    pub fn set_row_colors(&mut self, colors: Vec<i32>) {
        assert_eq!(colors.len(), self.layout_index.len());
        self.row_colors = Some(colors);
    }
}

/// The depth-first walk from `from`, first unvisited parent first: each commit it reaches for
/// the first time takes `current`, which grows by one where the walk finds no unvisited parent.
/// From a commit laid out already it lays out only what hangs off it.
fn walk(
    commits: &Commits,
    layout_index: &mut [u32],
    current: &mut u32,
    stack: &mut Vec<u32>,
    from: u32,
) {
    stack.push(from);
    while let Some(&node) = stack.last() {
        let first_visit = layout_index[node as usize] == 0;
        if first_visit {
            layout_index[node as usize] = *current;
        }
        let next = commits
            .parents(node as usize)
            .iter()
            .map(|e| e.down)
            .find(|&p| p != NONE && layout_index[p as usize] == 0);
        match next {
            Some(parent) => stack.push(parent),
            None => {
                if first_visit {
                    *current += 1;
                }
                stack.pop();
            }
        }
    }
}

/// Moves `active` (edges passing through `row`) to the edges passing through `row + 1`.
fn advance(commits: &Commits, active: &mut Vec<u32>, row: usize) {
    let edges = commits.edges();
    let next = row as u32 + 1;
    active.retain(|&e| edges[e as usize].down > next);
    active.extend(commits.edge_ids(row).filter(|&e| {
        let down = edges[e as usize].down;
        down != NONE && down > next
    }));
}

fn choose_long_edges(commits: &Commits) -> LongEdges {
    let sample = commits.len().min(LONG_EDGE_SAMPLE_ROWS);
    let (mut all, mut long) = (0usize, 0usize);
    for row in 0..sample {
        for e in commits.parents(row).iter().filter(|e| e.down != NONE) {
            all += 1;
            if e.down - e.up >= LONG_EDGE {
                long += 1;
            }
        }
    }
    if long as f64 > all as f64 * LONG_EDGE_SHARE {
        LongEdges {
            min_len: LONG_EDGE,
            visible_part: LONG_EDGE_PART,
        }
    } else {
        LongEdges {
            min_len: VERY_LONG_EDGE,
            visible_part: VERY_LONG_EDGE_PART,
        }
    }
}

/// Sort key of a head: refs first, then trunk rank, kind, name; row breaks ties.
type HeadKey = (bool, usize, u8, String, u32);

fn head_key(refs: &[(u32, RefLabel)], row: u32, trunk: &[String]) -> HeadKey {
    refs.iter()
        .map(|(_, l)| {
            (
                false,
                trunk_rank(l, trunk),
                kind_rank(l.kind),
                l.name.clone(),
                row,
            )
        })
        .min()
        .unwrap_or((true, usize::MAX, u8::MAX, String::new(), row))
}

fn trunk_rank(label: &RefLabel, trunk: &[String]) -> usize {
    let position = |name: &str| trunk.iter().position(|t| t == name);
    match label.kind {
        RefKind::Local => position(&label.name).map_or(usize::MAX, |i| 2 * i + 1),
        RefKind::Remote => label
            .name
            .strip_prefix("origin/")
            .and_then(position)
            .map_or(usize::MAX, |i| 2 * i),
        _ => usize::MAX,
    }
}

fn kind_rank(kind: RefKind) -> u8 {
    match kind {
        RefKind::Local => 0,
        RefKind::Remote => 1,
        RefKind::Tag => 2,
        RefKind::Head => 3,
        RefKind::Other => 4,
    }
}

/// `13 * name.hashCode()` as the JetBrains log colors a branch, from the head's best ref.
/// A remote branch is named without its remote so it keeps the local branch's color.
fn branch_color(refs: &[(u32, RefLabel)], trunk: &[String]) -> i32 {
    let best = refs.iter().map(|(_, l)| l).min_by_key(|l| {
        (
            l.kind == RefKind::Head,
            trunk_rank(l, trunk),
            kind_rank(l.kind),
            l.name.clone(),
        )
    });
    let Some(label) = best else {
        return DEFAULT_COLOR;
    };
    let name = match label.kind {
        RefKind::Remote => label
            .name
            .split_once('/')
            .map_or(label.name.as_str(), |(_, branch)| branch),
        _ => label.name.as_str(),
    };
    java_hash(name).wrapping_mul(13)
}

/// Java's `String.hashCode`.
fn java_hash(text: &str) -> i32 {
    text.encode_utf16().fold(0i32, |h, unit| {
        h.wrapping_mul(31).wrapping_add(i32::from(unit))
    })
}

/// A merge sort that tolerates a comparator which is not a strict total order (the JetBrains
/// element comparator is structural, not a key), where the standard sort may panic.
fn merge_sort<T: Copy>(items: &mut [T], cmp: &impl Fn(T, T) -> Ordering) {
    let n = items.len();
    if n <= 16 {
        for i in 1..n {
            let mut j = i;
            while j > 0 && cmp(items[j - 1], items[j]) == Ordering::Greater {
                items.swap(j - 1, j);
                j -= 1;
            }
        }
        return;
    }
    let mid = n / 2;
    merge_sort(&mut items[..mid], cmp);
    merge_sort(&mut items[mid..], cmp);
    let mut merged = Vec::with_capacity(n);
    let (mut i, mut j) = (0, mid);
    while i < mid && j < n {
        if cmp(items[j], items[i]) == Ordering::Less {
            merged.push(items[j]);
            j += 1;
        } else {
            merged.push(items[i]);
            i += 1;
        }
    }
    merged.extend_from_slice(&items[i..mid]);
    merged.extend_from_slice(&items[j..n]);
    items.copy_from_slice(&merged);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::synthetic;

    fn lanes(rows: &[Row]) -> Vec<u16> {
        rows.iter().map(|r| r.lane).collect()
    }

    fn widths(rows: &[Row]) -> Vec<u16> {
        rows.iter().map(|r| r.width).collect()
    }

    #[test]
    fn java_hash_matches_java() {
        assert_eq!(java_hash(""), 0);
        assert_eq!(java_hash("a"), 97);
        assert_eq!(java_hash("master"), -1_081_267_614);
        assert_eq!(java_hash("hello world"), 1_794_106_052);
    }

    #[test]
    fn a_trunk_keeps_its_color_where_a_branch_grows_from_it() {
        // feature grows from dev: dev is no head, and its line would take feature's color.
        let g = synthetic::graph(
            &[("F", &["D"]), ("D", &["B"]), ("B", &["A"]), ("A", &[])],
            &[("F", "refs/heads/feature"), ("D", "refs/heads/dev")],
        );
        let rows = g.rows(0, 10, false);
        assert_eq!(
            lanes(&rows),
            [1, 0, 0, 0],
            "dev is the trunk: feature sits to its right"
        );
        let feature = java_hash("feature").wrapping_mul(13);
        let dev = java_hash("dev").wrapping_mul(13);
        let colors: Vec<i32> = rows.iter().map(|r| r.color).collect();
        assert_eq!(colors, [feature, dev, dev, dev]);
    }

    #[test]
    fn a_linear_history_is_one_lane_of_one_color() {
        let g = synthetic::graph(
            &[("C", &["B"]), ("B", &["A"]), ("A", &[])],
            &[("C", "HEAD -> refs/heads/main")],
        );
        let rows = g.rows(0, 10, false);
        assert_eq!(lanes(&rows), [0, 0, 0]);
        assert_eq!(widths(&rows), [1, 1, 1]);
        let main = java_hash("main").wrapping_mul(13);
        assert!(rows.iter().all(|r| r.color == main));
        assert_eq!(
            rows[0].lines,
            [Line {
                from: 0,
                to: 0,
                up: false,
                color: main,
                dotted: false,
                gap: None,
            }]
        );
        assert_eq!(rows[1].lines.len(), 2);
        assert_eq!(
            rows[2].lines,
            [Line {
                from: 0,
                to: 0,
                up: true,
                color: main,
                dotted: false,
                gap: None,
            }]
        );
        assert!(rows.iter().all(|r| r.arrows.is_empty()));
    }

    /// M merges F2 into main:
    /// ```text
    /// M        lane 0
    /// | F2     lane 1
    /// | F1     lane 1
    /// C |      lane 0
    /// B        lane 0
    /// A
    /// ```
    #[test]
    fn a_merged_feature_branch_gets_the_second_lane() {
        let g = synthetic::graph(
            &[
                ("M", &["C", "F2"]),
                ("F2", &["F1"]),
                ("F1", &["B"]),
                ("C", &["B"]),
                ("B", &["A"]),
                ("A", &[]),
            ],
            &[("M", "HEAD -> refs/heads/main")],
        );
        let li: Vec<u32> = (0..6).map(|r| g.layout.layout_index(r)).collect();
        assert_eq!(li, [1, 2, 2, 1, 1, 1]);
        let rows = g.rows(0, 6, false);
        assert_eq!(lanes(&rows), [0, 1, 1, 0, 0, 0]);
        assert_eq!(widths(&rows), [1, 2, 2, 2, 1, 1]);

        let main = java_hash("main").wrapping_mul(13);
        assert_eq!(rows[0].color, main);
        assert_eq!(
            rows[1].color, 2,
            "a fragment without a ref is colored by its layout index"
        );
        let mut from_merge = rows[0].lines.clone();
        from_merge.sort_by_key(|l| l.to);
        assert_eq!(
            from_merge,
            [
                Line {
                    from: 0,
                    to: 0,
                    up: false,
                    color: main,
                    dotted: false,
                    gap: None,
                },
                Line {
                    from: 0,
                    to: 1,
                    up: false,
                    color: 2,
                    dotted: false,
                    gap: None,
                }
            ]
        );
        // F1 -> B runs in lane 1 next to C, then joins B in lane 0.
        assert!(rows[3].lines.contains(&Line {
            from: 1,
            to: 0,
            up: false,
            color: 2,
            dotted: false,
            gap: None,
        }));
        assert!(rows[4].lines.contains(&Line {
            from: 0,
            to: 1,
            up: true,
            color: 2,
            dotted: false,
            gap: None,
        }));
    }

    /// The trunk is laid out first, so main keeps lane 0, and the newer feature commit above
    /// main's tip leaves lane 0 empty for it.
    #[test]
    fn the_trunk_takes_the_first_lane_whatever_its_row() {
        let g = synthetic::graph(
            &[("F", &["B"]), ("M", &["B"]), ("B", &["A"]), ("A", &[])],
            &[("F", "refs/heads/feature"), ("M", "refs/heads/main")],
        );
        let li: Vec<u32> = (0..4).map(|r| g.layout.layout_index(r)).collect();
        assert_eq!(li, [2, 1, 1, 1]);
        let rows = g.rows(0, 4, false);
        assert_eq!(lanes(&rows), [1, 0, 0, 0]);
        assert_eq!(widths(&rows), [2, 2, 1, 1]);
        assert_eq!(
            rows[0].lines,
            [Line {
                from: 1,
                to: 1,
                up: false,
                color: java_hash("feature").wrapping_mul(13),
                dotted: false,
                gap: None,
            }]
        );
    }

    #[test]
    fn branch_colors_follow_names_not_positions() {
        let a = synthetic::graph(
            &[("X", &["B"]), ("M", &["B"]), ("B", &[])],
            &[("X", "refs/remotes/origin/topic"), ("M", "refs/heads/main")],
        );
        let b = synthetic::graph(
            &[("M", &["Q"]), ("Q", &["B"]), ("X", &["B"]), ("B", &[])],
            &[("X", "refs/heads/topic"), ("M", "refs/remotes/origin/main")],
        );
        let color_of = |g: &crate::graph::Graph, subject: &str| {
            g.rows(0, g.len(), false)
                .into_iter()
                .find(|r| r.subject == subject)
                .unwrap()
                .color
        };
        let topic = java_hash("topic").wrapping_mul(13);
        let main = java_hash("main").wrapping_mul(13);
        assert_eq!(color_of(&a, "X"), topic, "origin/topic is colored as topic");
        assert_eq!(color_of(&b, "X"), topic);
        assert_eq!(color_of(&a, "M"), main);
        assert_eq!(color_of(&b, "M"), main);
    }

    #[test]
    fn the_trunk_order_is_a_setting() {
        let history: &[(&str, &[&str])] = &[("D", &["B"]), ("M", &["B"]), ("B", &[])];
        let refs = [("D", "refs/heads/dev"), ("M", "refs/heads/master")];
        let default = synthetic::graph(history, &refs);
        assert_eq!(
            default.layout.layout_index(1),
            1,
            "master before dev by default"
        );
        let dev_first = LayoutOptions {
            trunk: vec!["dev".into(), "master".into()],
        };
        let g = crate::graph::Graph::new(synthetic::commits(history, &refs), &dev_first);
        assert_eq!(g.layout.layout_index(0), 1);
    }

    /// The log in the screenshot that asked for it: branches on dev's tip, a branch on an
    /// older dev commit, and dev's line under all of them.
    /// ```text
    ///   ●      W   wt, on V
    ///   │ ●    S   origin/sched, on D
    /// ● │ ╯    D   dev, origin/dev
    /// ● │      P
    /// │ │ ●    A   origin/acad, on H
    /// ● │ ╯    H   HEAD -> fix
    /// │ ● │    R   rec, on V
    /// ● ╯ ╯    V
    /// ●        B
    /// ```
    #[test]
    fn the_trunk_is_one_straight_line_with_branches_to_its_right() {
        let g = synthetic::graph(
            &[
                ("W", &["V"]),
                ("S", &["D"]),
                ("D", &["P"]),
                ("P", &["H"]),
                ("A", &["H"]),
                ("H", &["V"]),
                ("R", &["V"]),
                ("V", &["B"]),
                ("B", &[]),
            ],
            &[
                ("W", "refs/heads/wt"),
                ("S", "refs/remotes/origin/sched"),
                ("D", "refs/heads/dev"),
                ("D", "refs/remotes/origin/dev"),
                ("A", "refs/remotes/origin/acad"),
                ("H", "HEAD -> refs/heads/fix"),
                ("R", "refs/heads/rec"),
            ],
        );
        let rows = g.rows(0, g.len(), false);
        assert_eq!(lanes(&rows), [1, 2, 0, 0, 2, 0, 1, 0, 0]);
        assert_eq!(widths(&rows), [2, 3, 2, 2, 3, 2, 3, 1, 1]);
        // Above dev's tip nothing is drawn in lane 0: it is kept for the trunk.
        for row in &rows[..2] {
            assert!(
                row.lane > 0 && row.lines.iter().all(|l| l.from > 0),
                "{row:?}"
            );
        }
        let dev = java_hash("dev").wrapping_mul(13);
        for r in [2, 3, 5, 7, 8] {
            assert_eq!(rows[r].color, dev, "row {r} is on dev's line");
        }
    }

    #[test]
    fn origin_trunk_comes_before_the_local_one() {
        // Local dev has a commit of its own: it is a branch off origin/dev.
        let diverged = synthetic::graph(
            &[("O", &["X"]), ("L", &["X"]), ("X", &["Y"]), ("Y", &[])],
            &[("O", "refs/remotes/origin/dev"), ("L", "refs/heads/dev")],
        );
        assert_eq!(lanes(&diverged.rows(0, 4, false)), [0, 1, 0, 0]);
        // Local dev behind origin/dev is a point on its line, with no lane of its own.
        let behind = synthetic::graph(
            &[("O", &["X"]), ("X", &["Y"]), ("Y", &[])],
            &[("O", "refs/remotes/origin/dev"), ("X", "refs/heads/dev")],
        );
        let rows = behind.rows(0, 3, false);
        assert_eq!(lanes(&rows), [0, 0, 0]);
        assert_eq!(widths(&rows), [1, 1, 1]);
    }

    /// Five tips at the top make long edges common, so edges of 30+ rows are cut; main's edge
    /// from its merge past the 40 merged commits is not.
    #[test]
    fn trunk_edges_are_never_cut() {
        let side: Vec<String> = (1..=40).map(|i| format!("S{i}")).collect();
        let mut history: Vec<(&str, Vec<&str>)> = ["F1", "F2", "F3", "F4", "F5"]
            .iter()
            .map(|&f| (f, vec!["B"]))
            .collect();
        history.push(("M", vec!["C", "S1"]));
        for (i, s) in side.iter().enumerate() {
            let next = side.get(i + 1).map_or("B", String::as_str);
            history.push((s, vec![next]));
        }
        history.push(("C", vec!["B"]));
        history.push(("B", vec![]));
        let history: Vec<(&str, &[&str])> =
            history.iter().map(|(n, p)| (*n, p.as_slice())).collect();
        let refs: Vec<(&str, &str)> = [
            ("F1", "refs/heads/f1"),
            ("F2", "refs/heads/f2"),
            ("F3", "refs/heads/f3"),
            ("F4", "refs/heads/f4"),
            ("F5", "refs/heads/f5"),
            ("M", "refs/heads/main"),
        ]
        .to_vec();
        let g = synthetic::graph(&history, &refs);
        assert_eq!(g.layout.long_edges().min_len, 30);
        let rows = g.rows(0, g.len(), false);
        assert!(!rows[1].arrows.is_empty(), "the tips' long edges are cut");
        for row in &rows[6..46] {
            assert_eq!(row.lane, 1, "{} sits right of main's edge", row.subject);
            assert!(row.lines.iter().any(|l| l.from == 0 && l.to == 0));
            assert!(row.arrows.iter().all(|a| a.lane > 0));
        }
    }

    /// A filtered view passes the trunk lines of the full history: here the commit naming the
    /// trunk is hidden, and P and B are still its line.
    #[test]
    fn a_trunk_line_given_from_outside_stays_on_the_left() {
        let history: &[(&str, &[&str])] = &[("F", &["B"]), ("P", &["B"]), ("B", &[])];
        let commits = synthetic::commits(history, &[("F", "refs/heads/feature")]);
        let options = LayoutOptions::default();
        let plain = Layout::build(&commits, &options);
        assert_eq!(lanes(&plain.rows(&commits, 0, 3, false)), [0, 1, 0]);
        let trunk = [NONE, 1, 1];
        let kept = Layout::build_with_trunk(&commits, &options, Some(&trunk));
        assert_eq!(lanes(&kept.rows(&commits, 0, 3, false)), [1, 0, 0]);
    }

    /// Five feature tips at the top all branch from the root 40+ rows below: more than 10% of
    /// the edges are long, so edges of 30+ rows are cut to one row at each end.
    fn fan() -> crate::graph::Graph {
        let mut names: Vec<String> = (1..=5).map(|i| format!("F{i}")).collect();
        names.extend((0..40).map(|i| format!("M{i}")));
        let mut history: Vec<(&str, Vec<&str>)> = Vec::new();
        for name in &names[..5] {
            history.push((name, vec!["M39"]));
        }
        for i in 0..40 {
            let parents = if i < 39 {
                vec![names[5 + i + 1].as_str()]
            } else {
                vec![]
            };
            history.push((&names[5 + i], parents));
        }
        let history: Vec<(&str, &[&str])> =
            history.iter().map(|(n, p)| (*n, p.as_slice())).collect();
        let refs: Vec<(String, String)> = (1..=5)
            .map(|i| (format!("F{i}"), format!("refs/heads/f{i}")))
            .chain([("M0".into(), "refs/heads/main".into())])
            .collect();
        let refs: Vec<(&str, &str)> = refs.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        synthetic::graph(&history, &refs)
    }

    #[test]
    fn long_edges_end_in_arrows_and_free_their_lanes() {
        let g = fan();
        assert_eq!(
            g.layout.long_edges(),
            LongEdges {
                min_len: 30,
                visible_part: 1
            }
        );
        let rows = g.rows(0, g.len(), false);
        let root = (g.len() - 1) as u32;

        // F1 -> root is visible in row 1 only, then cut: an arrow down to the root. Lane 0
        // waits for main, which starts in row 5.
        assert_eq!(rows[1].width, 3);
        assert!(rows[1].arrows.contains(&Arrow {
            lane: 1,
            up: false,
            color: rows[0].color,
            target: Some(root)
        }));
        // In the middle only main is left.
        for row in &rows[6..42] {
            assert_eq!(row.width, 1, "row {}", row.row);
            assert!(row.arrows.is_empty());
        }
        // Next to the root all five edges come back, each with an arrow up to its tip.
        let near_root = &rows[root as usize - 1];
        assert_eq!(near_root.width, 6);
        assert_eq!(near_root.lane, 0);
        let mut targets: Vec<u32> = near_root
            .arrows
            .iter()
            .filter(|a| a.up)
            .filter_map(|a| a.target)
            .collect();
        targets.sort();
        assert_eq!(targets, [0, 1, 2, 3, 4]);

        // With long edges shown, every edge keeps its lane all the way.
        let full = g.rows(0, g.len(), true);
        assert_eq!(full[20].width, 6);
        assert!(full.iter().all(|r| r.arrows.is_empty()));
    }

    #[test]
    fn a_few_long_edges_in_a_narrow_graph_stay_whole() {
        let mut names: Vec<String> = vec!["F".into()];
        names.extend((0..60).map(|i| format!("M{i}")));
        let mut history: Vec<(&str, Vec<&str>)> = vec![(&names[0], vec!["M59"])];
        for i in 0..60 {
            history.push((
                &names[1 + i],
                if i < 59 {
                    vec![names[2 + i].as_str()]
                } else {
                    vec![]
                },
            ));
        }
        let history: Vec<(&str, &[&str])> =
            history.iter().map(|(n, p)| (*n, p.as_slice())).collect();
        let g = synthetic::graph(&history, &[("M0", "refs/heads/main")]);
        assert_eq!(
            g.layout.long_edges(),
            LongEdges {
                min_len: 1000,
                visible_part: 250
            }
        );
        assert!(
            g.rows(0, g.len(), false)
                .iter()
                .all(|r| r.arrows.is_empty())
        );
    }

    #[test]
    fn a_parent_outside_the_log_ends_in_an_open_arrow() {
        let mut b = crate::graph::CommitsBuilder::new();
        let (oid, parent) = ("a".repeat(40), "f".repeat(40));
        b.push(crate::graph::Record {
            oid: &oid,
            parents: &parent,
            ..Default::default()
        })
        .unwrap();
        let g = crate::graph::Graph::new(b.finish(), &LayoutOptions::default());
        let rows = g.rows(0, 1, false);
        assert_eq!(
            rows[0].arrows,
            [Arrow {
                lane: 0,
                up: false,
                color: rows[0].color,
                target: None
            }]
        );
    }

    /// A deterministic pseudo-random history with merges, many heads and long edges.
    fn random_history(n: usize, seed: u64) -> crate::graph::Graph {
        let mut state = seed;
        let mut next = move |bound: usize| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 33) as usize) % bound.max(1)
        };
        let names: Vec<String> = (0..n).map(|i| format!("c{i}")).collect();
        let mut parents: Vec<Vec<&str>> = Vec::with_capacity(n);
        for row in 0..n {
            let left = n - row - 1;
            let mut p = Vec::new();
            if left > 0 {
                let reach = if next(10) == 0 { 400 } else { 3 };
                let first = row + 1 + next(left.min(reach));
                p.push(names[first].as_str());
                if next(4) == 0 {
                    let second = row + 1 + next(left);
                    if second != first {
                        p.push(names[second].as_str());
                    }
                }
            }
            parents.push(p);
        }
        let history: Vec<(&str, &[&str])> = names
            .iter()
            .map(String::as_str)
            .zip(parents.iter().map(Vec::as_slice))
            .collect();
        // main starts below the top, so the windows also cross the rows that keep lane 0 empty.
        let refs: Vec<(&str, &str)> = vec![
            ("c0", "refs/heads/topic"),
            ("c1", "refs/remotes/origin/x"),
            ("c3", "refs/heads/main"),
            ("c7", "tag: refs/tags/t"),
            ("c90", "refs/remotes/origin/dev"),
        ];
        synthetic::graph(&history, &refs)
    }

    #[test]
    fn windows_match_the_whole_layout_across_checkpoints() {
        for show_long in [false, true] {
            let g = random_history(900, 7);
            let all = g.rows(0, g.len(), show_long);
            assert_eq!(all.len(), 900);
            for (offset, count) in [
                (0, 1),
                (1, 37),
                (255, 3),
                (256, 1),
                (300, 260),
                (511, 2),
                (899, 50),
                (950, 5),
            ] {
                let window = g.rows(offset, count, show_long);
                let expected: Vec<Row> = all.iter().skip(offset).take(count).cloned().collect();
                assert_eq!(
                    window, expected,
                    "window {offset}+{count}, long edges shown: {show_long}"
                );
            }
        }
    }

    #[test]
    fn every_line_meets_its_other_half() {
        for seed in [1, 2, 3] {
            let g = random_history(700, seed);
            let rows = g.rows(0, g.len(), false);
            for (r, row) in rows.iter().enumerate() {
                assert!(row.lane < row.width);
                for line in &row.lines {
                    assert!(line.from < row.width, "row {r}: {line:?}");
                    let other = if line.up { &rows[r - 1] } else { &rows[r + 1] };
                    assert!(line.to < other.width, "row {r}: {line:?}");
                    let mirror = Line {
                        from: line.to,
                        to: line.from,
                        up: !line.up,
                        color: line.color,
                        dotted: line.dotted,
                        gap: line.gap,
                    };
                    assert!(
                        other.lines.contains(&mirror),
                        "row {r}: {line:?} has no other half"
                    );
                }
                for arrow in &row.arrows {
                    assert!(arrow.lane < row.width);
                    if let Some(target) = arrow.target {
                        assert!(if arrow.up {
                            (target as usize) < r
                        } else {
                            target as usize > r
                        });
                    }
                }
            }
        }
    }

    #[test]
    fn merge_sort_survives_an_inconsistent_comparator() {
        let mut v: Vec<u32> = (0..100).rev().collect();
        merge_sort(&mut v, &|a, b| {
            if (a + b) % 3 == 0 {
                Ordering::Less
            } else {
                a.cmp(&b)
            }
        });
        assert_eq!(v.len(), 100);
        let mut w: Vec<u32> = (0..100).rev().collect();
        merge_sort(&mut w, &|a, b| a.cmp(&b));
        assert_eq!(w, (0..100).collect::<Vec<_>>());
    }
}
