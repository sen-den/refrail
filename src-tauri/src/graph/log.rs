//! `git log` for the graph and a parser that reads its output as it streams in.

use std::io::BufRead;

use super::{Commits, CommitsBuilder, LogFilter, Record, RefKind, RefLabel};
use crate::git::{self, Git};

/// Fields of one record, each terminated by NUL (`-z` ends the record with NUL too):
/// hash, parents, author name and email after `.mailmap`, author time, decorations, subject.
const FORMAT: &str = "--format=%H%x00%P%x00%aN%x00%aE%x00%at%x00%D%x00%s";
const FIELDS: usize = 7;

/// Refs whose commits are not part of the history a person browses: stash entries, notes,
/// `git maintenance` prefetch copies, filter-branch backups, replacements, bisect marks.
pub(super) const EXCLUDED: [&str; 6] = [
    "refs/stash",
    "refs/notes/*",
    "refs/prefetch/*",
    "refs/original/*",
    "refs/replace/*",
    "refs/bisect/*",
];

/// `git log --topo-order` (or `--date-order` when the filter asks) with NUL-separated fields over
/// the filter's branches and paths; with no branches it is `--all`, which includes the HEAD of
/// every worktree, so detached agent worktrees show up.
pub fn log_command(filter: &LogFilter) -> Git {
    let mut args: Vec<String> = ["-c", "log.showSignature=false", "log"]
        .map(String::from)
        .to_vec();
    args.extend(
        [
            if filter.date_order {
                "--date-order"
            } else {
                "--topo-order"
            },
            "-z",
            "--decorate=full",
            "--no-color",
            "--encoding=UTF-8",
            "--use-mailmap",
            FORMAT,
        ]
        .map(String::from),
    );
    args.extend(filter.walk_args());
    git::git(args).timeout(git::SLOW)
}

/// Parses the log output record by record as it arrives. With `first_parent`, a merge keeps its
/// first parent only: `--first-parent` walks one parent, but `%P` still names them all.
pub fn parse_log(reader: &mut impl BufRead, first_parent: bool) -> Result<Commits, String> {
    let mut builder = CommitsBuilder::new();
    let mut fields: [Vec<u8>; FIELDS] = Default::default();
    let mut filled = 0;
    loop {
        let field = &mut fields[filled];
        field.clear();
        let read = reader
            .read_until(0, field)
            .map_err(|e| format!("reading git log: {e}"))?;
        if read == 0 {
            break;
        }
        if field.last() == Some(&0) {
            field.pop();
        }
        filled += 1;
        if filled == FIELDS {
            filled = 0;
            let text = |i: usize| String::from_utf8_lossy(&fields[i]);
            let time = text(4).trim().parse::<i64>().unwrap_or(0);
            let all_parents = text(1);
            let parents = if first_parent {
                all_parents.split(' ').next().unwrap_or("")
            } else {
                &all_parents
            };
            builder.push(Record {
                oid: &text(0),
                parents,
                author: &text(2),
                email: &text(3),
                time,
                decorations: &text(5),
                subject: &text(6),
            })?;
        }
    }
    // Some git versions end the output with a newline after the last NUL.
    let stray = filled == 1 && fields[0].iter().all(u8::is_ascii_whitespace);
    if filled != 0 && !stray {
        return Err(format!(
            "git log output ended inside a record ({filled} of {FIELDS} fields)"
        ));
    }
    Ok(builder.finish())
}

/// Parses `%D` with full ref names: `HEAD -> refs/heads/main, refs/remotes/origin/main,
/// tag: refs/tags/v1`. Symbolic remote HEADs and non-ref markers (`grafted`) are dropped.
pub fn parse_decorations(text: &str) -> Vec<RefLabel> {
    let mut labels = Vec::new();
    for item in text.split(", ").map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(target) = item.strip_prefix("HEAD -> ") {
            labels.extend(label(target, true));
        } else if item == "HEAD" {
            labels.push(RefLabel {
                name: "HEAD".into(),
                kind: RefKind::Head,
                current: true,
            });
        } else if let Some(tag) = item.strip_prefix("tag: ") {
            labels.extend(label(tag, false));
        } else {
            labels.extend(label(item, false));
        }
    }
    labels
}

fn label(full: &str, current: bool) -> Option<RefLabel> {
    let (name, kind) = if let Some(name) = full.strip_prefix("refs/heads/") {
        (name, RefKind::Local)
    } else if let Some(name) = full.strip_prefix("refs/remotes/") {
        if name.ends_with("/HEAD") {
            return None;
        }
        (name, RefKind::Remote)
    } else if let Some(name) = full.strip_prefix("refs/tags/") {
        (name, RefKind::Tag)
    } else if full.starts_with("refs/") {
        (full, RefKind::Other)
    } else {
        return None;
    };
    Some(RefLabel {
        name: name.to_string(),
        kind,
        current,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{self, LayoutOptions, NONE};
    use crate::testutil::{Sandbox, git_ok};

    fn kinds(text: &str) -> Vec<(String, RefKind, bool)> {
        parse_decorations(text)
            .into_iter()
            .map(|l| (l.name, l.kind, l.current))
            .collect()
    }

    #[test]
    fn parses_full_decorations() {
        assert_eq!(
            kinds(
                "HEAD -> refs/heads/main, refs/remotes/origin/main, refs/remotes/origin/HEAD, tag: refs/tags/v1.0"
            ),
            [
                ("main".into(), RefKind::Local, true),
                ("origin/main".into(), RefKind::Remote, false),
                ("v1.0".into(), RefKind::Tag, false),
            ]
        );
        assert_eq!(kinds("HEAD"), [("HEAD".into(), RefKind::Head, true)]);
        assert_eq!(
            kinds("grafted, refs/pull/7/head"),
            [("refs/pull/7/head".into(), RefKind::Other, false)]
        );
        assert!(kinds("").is_empty());
    }

    #[test]
    fn parses_records_and_rejects_truncated_output() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let text = format!(
            "{a}\0{b}\0Ann\0ann@x\01700000000\0HEAD -> refs/heads/main\0second\0{b}\0\0Ann\0ann@x\01699999999\0\0first\0"
        );
        let commits = parse_log(&mut text.as_bytes(), false).unwrap();
        assert_eq!(commits.len(), 2);
        assert_eq!(commits.subject(0), "second");
        assert_eq!(commits.time(1), 1_699_999_999);
        assert_eq!(commits.parents(0)[0].down, 1);
        assert_eq!(commits.refs(0)[0].1.name, "main");

        let with_newline = format!("{text}\n");
        assert_eq!(
            parse_log(&mut with_newline.as_bytes(), false)
                .unwrap()
                .len(),
            2
        );
        assert!(parse_log(&mut &text.as_bytes()[..text.len() - 8], false).is_err());
        assert_eq!(parse_log(&mut "".as_bytes(), false).unwrap().len(), 0);
    }

    /// main:    A - B - C - M      (M merges feature)
    /// feature:      \- F1 -/
    /// plus a tag, a stash, a note, a remote branch from a local bare origin, and a detached
    /// worktree commit that only `--all` reaches.
    #[test]
    fn loads_a_real_history_without_stash_or_notes() {
        let sb = Sandbox::new();
        let origin = sb.bare("origin.git");
        let repo = sb.repo("repo");
        sb.commit(&repo, "b.txt", "B");
        git_ok(&repo, &["switch", "-q", "-c", "feature"]);
        sb.commit(&repo, "f.txt", "F1");
        git_ok(&repo, &["switch", "-q", "main"]);
        sb.commit(&repo, "c.txt", "C");
        sb.git_timed(&repo, &["merge", "-q", "--no-ff", "-m", "M", "feature"]);
        git_ok(&repo, &["tag", "-a", "v1", "-m", "release"]);
        git_ok(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git_ok(&repo, &["push", "-q", "origin", "main", "feature"]);
        git_ok(&repo, &["fetch", "-q", "origin"]);

        std::fs::write(repo.join("README.md"), "dirty\n").unwrap();
        git_ok(&repo, &["stash", "-q"]);
        git_ok(&repo, &["notes", "add", "-m", "a note", "HEAD"]);

        let wt = sb.path().join("wt");
        git_ok(
            &repo,
            &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()],
        );
        let detached = sb.commit(&wt, "w.txt", "agent work");

        let (graph, summary) =
            graph::load(&repo, &LogFilter::default(), &LayoutOptions::default()).unwrap();
        let expected: usize = git_ok(
            &repo,
            &[
                "rev-list",
                "--count",
                "--branches",
                "--tags",
                "--remotes",
                "HEAD",
            ],
        )
        .trim()
        .parse::<usize>()
        .unwrap()
            + 1; // the detached worktree commit
        assert_eq!(graph.len(), expected, "stash and notes commits stay out");
        assert_eq!(summary.rows as usize, expected);
        let c = &graph.commits;
        let subjects: Vec<&str> = (0..c.len()).map(|r| c.subject(r)).collect();
        assert!(
            !subjects
                .iter()
                .any(|s| s.starts_with("WIP on") || s.starts_with("index on")),
            "{subjects:?}"
        );
        assert!(subjects.contains(&"agent work"));
        assert!(c.find(&detached).is_some());

        let merge = (0..c.len()).find(|&r| c.subject(r) == "M").unwrap();
        assert_eq!(c.parents(merge).len(), 2);
        assert!(
            c.parents(merge)
                .iter()
                .all(|e| e.down != NONE && e.down as usize > merge)
        );
        let labels: Vec<(String, RefKind, bool)> = c
            .refs(merge)
            .iter()
            .map(|(_, l)| (l.name.clone(), l.kind, l.current))
            .collect();
        assert!(
            labels.contains(&("main".into(), RefKind::Local, true)),
            "{labels:?}"
        );
        assert!(
            labels.contains(&("origin/main".into(), RefKind::Remote, false)),
            "{labels:?}"
        );
        assert!(
            labels.contains(&("v1".into(), RefKind::Tag, false)),
            "{labels:?}"
        );

        // Topological order: every parent sits below its child.
        for row in 0..c.len() {
            for e in c.parents(row) {
                assert!(e.down == NONE || e.down as usize > row);
            }
        }
        let rows = graph.rows(0, graph.len(), false);
        assert_eq!(rows.len(), graph.len());
    }

    #[test]
    fn an_empty_repo_has_an_empty_graph() {
        let sb = Sandbox::new();
        let repo = sb.dir("empty");
        git_ok(&repo, &["init", "-q"]);
        let (graph, _) =
            graph::load(&repo, &LogFilter::default(), &LayoutOptions::default()).unwrap();
        assert!(graph.is_empty());
        assert!(graph.rows(0, 50, false).is_empty());
    }

    #[test]
    fn reports_a_folder_that_is_not_a_repo() {
        let sb = Sandbox::new();
        let err = graph::load(sb.path(), &LogFilter::default(), &LayoutOptions::default())
            .err()
            .expect("not a repo");
        assert!(err.to_string().contains("not a git repository"), "{err}");
    }
}
