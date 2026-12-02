//! The code map (phase 16): the trunk's folders and files with the lines alive in them, by who
//! wrote them and when, and the trunk's history as the files and folders each commit changed.
//! The UI lays it out as a graph, sums what a folded folder holds, and replays it by month, so
//! the core sends the whole tree once per tip rather than one level at a time.

use std::collections::{BTreeSet, HashMap};

use serde::Serialize;

use super::blame::{TipFile, skipped};
use super::{CodeRepo, RepoRead, TipFacts, person};
use crate::stats::patterns::is_doc;
use crate::stats::{self, StatsRepo};
use crate::store::StatCommit;

/// A commit changing more files than this (left-out files and docs aside) is a sweep, not a
/// change that ties its files together, and is left out, as in the Patterns coupling.
pub const CHANGESET_MAX: usize = 30;

/// A repo's tree at its tip, and its history mapped onto the tree; built once per tip.
#[derive(Debug, Default)]
pub struct Tree {
    /// The root (index 0), then folders and files, each after the folder it is in.
    pub nodes: Vec<TreeNode>,
    /// The commits that changed a file or folder still in the tree, oldest first.
    pub commits: Vec<TreeCommit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeNode {
    /// The folder it is in; the root has none.
    pub parent: Option<u32>,
    pub name: String,
    /// A file: its index among the tip's files.
    pub file: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeCommit {
    /// Author time, seconds since the epoch.
    pub time: i64,
    /// `Name <email>` as committed.
    pub author: String,
    /// What it changed: a file still in the tree, or for a file since deleted or moved, the
    /// deepest of its folders still there. Docs are left out.
    pub nodes: Vec<u32>,
}

/// The tree of `files` (sorted by path or not), and the history's commits on it.
pub fn tree(files: &[TipFile], history: &[StatCommit]) -> Tree {
    let mut nodes = vec![TreeNode {
        parent: None,
        name: String::new(),
        file: None,
    }];
    let mut folders: HashMap<String, u32> = HashMap::new();
    let mut by_path: HashMap<&str, u32> = HashMap::new();
    let mut order: Vec<usize> = (0..files.len()).collect();
    order.sort_by(|a, b| files[*a].path.cmp(&files[*b].path));
    for i in order {
        let path = files[i].path.as_str();
        let mut parent = 0u32;
        let mut start = 0;
        while let Some(slash) = path[start..].find('/') {
            let end = start + slash;
            let folder = &path[..end];
            parent = match folders.get(folder) {
                Some(id) => *id,
                None => {
                    let id = nodes.len() as u32;
                    nodes.push(TreeNode {
                        parent: Some(parent),
                        name: path[start..end].to_string(),
                        file: None,
                    });
                    folders.insert(folder.to_string(), id);
                    id
                }
            };
            start = end + 1;
        }
        by_path.insert(path, nodes.len() as u32);
        nodes.push(TreeNode {
            parent: Some(parent),
            name: path[start..].to_string(),
            file: Some(i as u32),
        });
    }
    let at = |path: &str| -> Option<u32> {
        if let Some(id) = by_path.get(path) {
            return Some(*id);
        }
        let mut rest = path;
        while let Some((folder, _)) = rest.rsplit_once('/') {
            if let Some(id) = folders.get(folder) {
                return Some(*id);
            }
            rest = folder;
        }
        None
    };
    let mut commits: Vec<TreeCommit> = history
        .iter()
        .filter_map(|c| {
            let changed: Vec<&str> = c
                .files
                .iter()
                .map(|f| f.path.as_str())
                .filter(|p| !skipped(p) && !is_doc(p))
                .collect();
            if changed.is_empty() || changed.len() > CHANGESET_MAX {
                return None;
            }
            let mut ids: Vec<u32> = changed.into_iter().filter_map(at).collect();
            ids.sort_unstable();
            ids.dedup();
            (!ids.is_empty()).then(|| TreeCommit {
                time: c.time,
                author: c.author.clone(),
                nodes: ids,
            })
        })
        .collect();
    commits.sort_by_key(|c| c.time);
    Tree { nodes, commits }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeMap {
    pub repos: Vec<CodeRepo>,
    /// Each repo's root among [`CodeMap::nodes`]; None for a repo that could not be read.
    pub roots: Vec<Option<u32>>,
    /// By lines alive at the tip, then by commits.
    pub people: Vec<MapPerson>,
    /// `YYYY-MM` (UTC), every month from the first a line alive was written or a commit made
    /// through the current one.
    pub months: Vec<String>,
    pub nodes: Vec<MapNode>,
    /// Oldest first.
    pub commits: Vec<MapCommit>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MapPerson {
    pub name: String,
    pub email: String,
    pub me: bool,
    /// Lines alive at the tip, in the files read so far.
    pub lines: u64,
    /// Commits on the trunk on the map (docs-only and sweeping commits aside).
    pub commits: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MapNode {
    /// The folder it is in; -1 for a repo's root.
    pub parent: i32,
    /// The file or folder's name; a root has its repo's.
    pub name: String,
    pub file: bool,
    /// A file's lines at the tip.
    pub lines: u32,
    /// A file read so far: its lines alive by who wrote them and when, as triples of a person,
    /// a month (indexes into [`CodeMap::people`] and [`CodeMap::months`]) and lines. None for a
    /// folder, and for a file not read yet (or whose blame failed).
    pub runs: Option<Vec<u32>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MapCommit {
    /// Author time, seconds since the epoch.
    pub time: i64,
    pub person: u32,
    pub nodes: Vec<u32>,
}

/// People across the repos, by the key `.mailmap` gives them.
#[derive(Default)]
struct People {
    list: Vec<MapPerson>,
    index: HashMap<String, u32>,
}

impl People {
    fn of(&mut self, facts: &TipFacts, contact: &str) -> u32 {
        let (key, name, email) = person(facts, contact);
        let me = stats::is_me(&facts.me, &name, &email);
        let list = &mut self.list;
        let i = *self.index.entry(key).or_insert_with(|| {
            list.push(MapPerson {
                name,
                email,
                me,
                lines: 0,
                commits: 0,
            });
            list.len() as u32 - 1
        });
        list[i as usize].me |= me;
        i
    }
}

/// The month after a `YYYY-MM`.
fn next_month(month: &str) -> String {
    let (y, m) = month.split_once('-').unwrap_or(("1970", "01"));
    let (y, m): (i64, u32) = (y.parse().unwrap_or(1970), m.parse().unwrap_or(1));
    if m >= 12 {
        format!("{:04}-01", y + 1)
    } else {
        format!("{y:04}-{:02}", m + 1)
    }
}

/// The map from what has been read of each repo (None for one that could not be read).
pub(super) fn build(
    repos: &[StatsRepo],
    read: &[Option<RepoRead>],
    out_repos: Vec<CodeRepo>,
    now: i64,
) -> CodeMap {
    let mut people = People::default();
    let current = super::blame::month(now);
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for r in read.iter().flatten() {
        for runs in r.runs.values() {
            seen.extend(
                runs.iter()
                    .map(|(_, m, _)| m.as_str())
                    .filter(|m| !m.is_empty()),
            );
        }
    }
    let commit_months: Vec<String> = read
        .iter()
        .flatten()
        .filter_map(|r| r.facts.tree.commits.first())
        .map(|c| super::blame::month(c.time))
        .collect();
    seen.extend(commit_months.iter().map(String::as_str));
    let mut months = Vec::new();
    if let Some(first) = seen.first().filter(|m| **m <= current.as_str()) {
        months.push(first.to_string());
        while months.last().is_some_and(|m| *m < current) {
            let next = next_month(months.last().expect("not empty"));
            months.push(next);
        }
    } else {
        months.push(current.clone());
    }
    let month_index: HashMap<&str, u32> = months
        .iter()
        .enumerate()
        .map(|(i, m)| (m.as_str(), i as u32))
        .collect();
    // A month past the current one (a clock behind a commit's) counts as the current one.
    let month_of = |m: &str| -> u32 {
        month_index
            .get(m)
            .copied()
            .unwrap_or(if m > current.as_str() {
                months.len() as u32 - 1
            } else {
                0
            })
    };

    let mut nodes: Vec<MapNode> = Vec::new();
    let mut roots = Vec::new();
    let mut commits: Vec<MapCommit> = Vec::new();
    for (repo, r) in repos.iter().zip(read) {
        let Some(r) = r else {
            roots.push(None);
            continue;
        };
        let facts = &r.facts;
        let offset = nodes.len() as u32;
        roots.push(Some(offset));
        for n in &facts.tree.nodes {
            let (lines, runs) = match n.file {
                Some(f) => {
                    let file = &facts.files[f as usize];
                    let runs = r.runs.get(&file.path).map(|runs| {
                        let mut flat = Vec::with_capacity(runs.len() * 3);
                        for (contact, month, lines) in runs {
                            let p = people.of(facts, contact);
                            people.list[p as usize].lines += u64::from(*lines);
                            flat.extend([p, month_of(month), *lines]);
                        }
                        flat
                    });
                    (file.lines, runs)
                }
                None => (0, None),
            };
            nodes.push(MapNode {
                parent: n.parent.map_or(-1, |p| (offset + p) as i32),
                name: if n.parent.is_none() {
                    repo.name.clone()
                } else {
                    n.name.clone()
                },
                file: n.file.is_some(),
                lines,
                runs,
            });
        }
        for c in &facts.tree.commits {
            let p = people.of(facts, &c.author);
            people.list[p as usize].commits += 1;
            commits.push(MapCommit {
                time: c.time,
                person: p,
                nodes: c.nodes.iter().map(|n| n + offset).collect(),
            });
        }
    }
    commits.sort_by_key(|c| c.time);

    // People by lines alive, then commits; the indexes in runs and commits follow.
    let people = people.list;
    let mut order: Vec<usize> = (0..people.len()).collect();
    order.sort_by(|a, b| {
        let (pa, pb) = (&people[*a], &people[*b]);
        pb.lines
            .cmp(&pa.lines)
            .then_with(|| pb.commits.cmp(&pa.commits))
            .then_with(|| pa.name.cmp(&pb.name))
    });
    let mut rank = vec![0u32; people.len()];
    for (new, old) in order.iter().enumerate() {
        rank[*old] = new as u32;
    }
    for n in &mut nodes {
        if let Some(runs) = &mut n.runs {
            for p in runs.iter_mut().step_by(3) {
                *p = rank[*p as usize];
            }
        }
    }
    for c in &mut commits {
        c.person = rank[c.person as usize];
    }
    let mut slots: Vec<Option<MapPerson>> = people.into_iter().map(Some).collect();
    let people = order
        .iter()
        .map(|old| slots[*old].take().expect("each person once"))
        .collect();

    CodeMap {
        repos: out_repos,
        roots,
        people,
        months,
        nodes,
        commits,
        elapsed_ms: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::StatFile;

    fn file(path: &str, lines: u32) -> TipFile {
        TipFile {
            path: path.into(),
            blob: format!("blob-{path}"),
            lines,
        }
    }

    fn commit(time: i64, author: &str, paths: &[&str]) -> StatCommit {
        StatCommit {
            oid: format!("{time}"),
            author: author.into(),
            time,
            tz: 0,
            subject: "change".into(),
            spent: None,
            reverts: None,
            files: paths
                .iter()
                .map(|p| StatFile {
                    path: (*p).into(),
                    added: Some(1),
                    removed: Some(0),
                })
                .collect(),
        }
    }

    #[test]
    fn builds_the_tree_and_maps_each_commit_onto_it() {
        let files = [
            file("web/src/app.ts", 20),
            file("api/views.py", 30),
            file("api/v1/urls.py", 5),
            file("README.md", 3),
        ];
        let wide: Vec<String> = (0..=CHANGESET_MAX)
            .map(|i| format!("api/f{i}.py"))
            .collect();
        let wide: Vec<&str> = wide.iter().map(String::as_str).collect();
        let history = [
            commit(30, "Olga <o@x>", &["api/views.py", "web/src/app.ts"]),
            // A deleted file counts toward its folder; one whose folders are gone, nowhere.
            commit(
                10,
                "Ivan <i@x>",
                &["api/v1/old.py", "gone/x.py", "api/views.py"],
            ),
            // Docs and lock files are left out; a commit of nothing else is too.
            commit(
                20,
                "Ivan <i@x>",
                &["README.md", "docs/plan.md", "package-lock.json"],
            ),
            commit(40, "Ivan <i@x>", &wide),
        ];
        let t = tree(&files, &history);
        let names: Vec<(Option<u32>, &str, Option<u32>)> = t
            .nodes
            .iter()
            .map(|n| (n.parent, n.name.as_str(), n.file))
            .collect();
        assert_eq!(
            names,
            [
                (None, "", None),
                (Some(0), "README.md", Some(3)),
                (Some(0), "api", None),
                (Some(2), "v1", None),
                (Some(3), "urls.py", Some(2)),
                (Some(2), "views.py", Some(1)),
                (Some(0), "web", None),
                (Some(6), "src", None),
                (Some(7), "app.ts", Some(0)),
            ]
        );
        assert_eq!(
            t.commits,
            [
                TreeCommit {
                    time: 10,
                    author: "Ivan <i@x>".into(),
                    nodes: vec![3, 5],
                },
                TreeCommit {
                    time: 30,
                    author: "Olga <o@x>".into(),
                    nodes: vec![5, 8],
                },
            ]
        );
    }

    #[test]
    fn counts_months_through_the_current_one() {
        assert_eq!(next_month("2024-12"), "2025-01");
        assert_eq!(next_month("2024-09"), "2024-10");
    }
}
