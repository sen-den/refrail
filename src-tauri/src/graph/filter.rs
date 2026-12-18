//! What the log toolbar narrows the history to.
//!
//! Branches and paths go to the graph's own `git log` (with `--parents`, so git rewrites the
//! parents of a path-limited history). Users, dates and text are matched by a second
//! `git log --format=%H` over the same refs and paths, and the graph is narrowed to those
//! commits in Rust: git does not rewrite parents past commits hidden by `--author` or
//! `--grep`, so the nearest shown ancestors are found in the loaded history instead.
//!
//! The same pass searches the code instead of the messages when asked: `-S` for commits that
//! change how many times the text appears, `-G` for commits with a changed line matching it.

use serde::{Deserialize, Serialize};

use crate::git::{self, Git};

/// Longest text, path or name the filter accepts, as a guard against pasted junk.
const MAX_LEN: usize = 1000;

/// Where the search text is looked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SearchIn {
    /// The commit message (`--grep`), and commit ids starting with a hex text.
    #[default]
    Message,
    /// Commits that change how many times the text appears in a file (`-S`).
    Added,
    /// Commits whose diff has an added or removed line matching the text (`-G`).
    Changed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LogFilter {
    /// Full ref names (`refs/heads/dev`, `refs/remotes/origin/dev`) or `HEAD`. Empty: every
    /// ref, as `--all`.
    pub branches: Vec<String>,
    /// Paths relative to the repository root.
    pub paths: Vec<String>,
    /// Author names as the log shows them (after `.mailmap`), matched exactly.
    pub users: Vec<String>,
    /// Dates in a form git's date parser takes, such as `2026-11-01 00:00`.
    pub since: Option<String>,
    pub until: Option<String>,
    /// Text searched in the whole commit message; a hex string of 4+ digits also matches
    /// commit ids starting with it.
    pub text: Option<String>,
    pub regex: bool,
    pub match_case: bool,
    /// Messages, or the code's added and removed text. Missing reads as messages.
    pub search: SearchIn,
    /// Hide the middle of linear runs, as the JetBrains log's "Collapse linear branches".
    pub collapse_linear: bool,
    /// Full ref names left out of the log ("Hide branch"); their commits stay when another
    /// ref reaches them.
    pub hidden: Vec<String>,
    /// Commits whose linear runs are collapsed (a click on a branch's edge in the graph).
    pub collapse_runs: Vec<String>,
    /// Gaps shown again in a collapsed view: the commits at the two ends of a dotted edge that
    /// was clicked, whose hidden run comes back while the rest stays collapsed.
    pub expanded: Vec<[String; 2]>,
    /// Commits in date order (`git log --date-order`) instead of the topological order that
    /// keeps each branch's commits together, the JetBrains log's IntelliSort.
    pub date_order: bool,
    /// Only each commit's first parent is walked (`git log --first-parent`), so a merge's other
    /// parents leave the log, as the JetBrains log's "Show first parent only".
    pub first_parent: bool,
    /// Merge commits left out of the view, their neighbours joined by dotted edges.
    pub no_merges: bool,
}

impl LogFilter {
    /// The part git applies while reading the graph itself.
    pub fn structural(&self) -> LogFilter {
        LogFilter {
            branches: self.branches.clone(),
            paths: self.paths.clone(),
            hidden: self.hidden.clone(),
            date_order: self.date_order,
            first_parent: self.first_parent,
            ..Default::default()
        }
    }

    pub fn is_structural(&self) -> bool {
        *self == self.structural()
    }

    fn text(&self) -> Option<&str> {
        self.text.as_deref().filter(|t| !t.is_empty())
    }

    /// The text when it can be the start of a commit id (a search of messages only).
    pub fn hash_prefix(&self) -> Option<&str> {
        self.text()
            .filter(|_| self.search == SearchIn::Message)
            .filter(|t| (4..=64).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_hexdigit()))
    }

    /// Rejects values that could be read as options or that no ref or path can have.
    pub fn validate(&self) -> Result<(), String> {
        for oid in self
            .collapse_runs
            .iter()
            .chain(self.expanded.iter().flatten())
        {
            if oid.len() < 4 || oid.len() > 64 || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!("not a commit: {oid:?}"));
            }
        }
        for hidden in &self.hidden {
            let ok = hidden.starts_with("refs/")
                && !hidden.contains("..")
                && !hidden
                    .bytes()
                    .any(|b| b.is_ascii_control() || b == b' ' || b == b'*');
            if !ok {
                return Err(format!("not a ref: {hidden:?}"));
            }
        }
        for branch in &self.branches {
            let ok = (branch == "HEAD" || branch.starts_with("refs/"))
                && !branch.contains("..")
                && !branch.bytes().any(|b| b.is_ascii_control() || b == b' ');
            if !ok {
                return Err(format!("not a branch: {branch:?}"));
            }
        }
        for path in &self.paths {
            if path.is_empty() || path.len() > MAX_LEN || path.contains('\0') {
                return Err(format!("not a path: {path:?}"));
            }
        }
        for user in &self.users {
            if user.is_empty() || user.len() > MAX_LEN || user.contains(['\0', '\n']) {
                return Err(format!("not a user: {user:?}"));
            }
        }
        for date in [&self.since, &self.until].into_iter().flatten() {
            let ok = !date.is_empty()
                && !date.starts_with('-')
                && date.len() <= 40
                && date
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b" :.-+".contains(&b));
            if !ok {
                return Err(format!("not a date: {date:?}"));
            }
        }
        if let Some(text) = &self.text
            && (text.len() > MAX_LEN || text.contains(['\0', '\n']))
        {
            return Err("the search text is too long or has line breaks".into());
        }
        Ok(())
    }

    /// Whether the matching pass reads the code's diffs (`-S` or `-G`), which is slow on a
    /// long history.
    pub fn searches_code(&self) -> bool {
        self.text().is_some() && self.search != SearchIn::Message
    }

    /// The revisions and paths every git log of this filter walks.
    pub(super) fn walk_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if self.branches.is_empty() {
            args.extend(
                super::log::EXCLUDED
                    .iter()
                    .map(|r| format!("--exclude={r}")),
            );
            args.extend(self.hidden.iter().map(|r| format!("--exclude={r}")));
            args.push("--all".into());
        }
        if !self.paths.is_empty() {
            args.push("--parents".into());
        }
        if self.first_parent {
            args.push("--first-parent".into());
        }
        args.push("--end-of-options".into());
        args.extend(self.branches.iter().cloned());
        args.push("--".into());
        args.extend(self.paths.iter().cloned());
        args
    }
}

/// `git log --format=%H` listing the commits that match the users, dates and text of the
/// filter, or None when the filter has none of those.
pub fn match_command(filter: &LogFilter) -> Option<Git> {
    let text = filter.text();
    if filter.users.is_empty() && filter.since.is_none() && filter.until.is_none() && text.is_none()
    {
        return None;
    }
    let mut args: Vec<String> = vec![
        "-c".into(),
        "log.showSignature=false".into(),
        "log".into(),
        "--use-mailmap".into(),
        "--format=%H".into(),
    ];
    // `--fixed-strings` would apply to the author patterns too, so a plain-text search is
    // escaped into a basic regex instead; a regex search of messages makes every pattern
    // extended. The pickaxe has its own patterns and leaves the authors basic.
    let extended = text.is_some() && filter.regex && filter.search == SearchIn::Message;
    for user in &filter.users {
        args.push(format!("--author=^{} <", escape_regex(user, extended)));
    }
    if let Some(since) = &filter.since {
        args.push(format!("--since={since}"));
    }
    if let Some(until) = &filter.until {
        args.push(format!("--until={until}"));
    }
    match (text, filter.search) {
        (None, _) => {}
        (Some(text), SearchIn::Message) if filter.regex => {
            args.push(format!("--grep={text}"));
            args.push("--extended-regexp".into());
        }
        (Some(text), SearchIn::Message) => {
            args.push(format!("--grep={}", escape_regex(text, false)));
        }
        // `-S` counts a literal unless `--pickaxe-regex` makes it an extended regex.
        (Some(text), SearchIn::Added) => {
            args.push(format!("-S{text}"));
            if filter.regex {
                args.push("--pickaxe-regex".into());
            }
        }
        // `-G` always takes an extended regex, so a literal is escaped into one.
        (Some(text), SearchIn::Changed) if filter.regex => args.push(format!("-G{text}")),
        (Some(text), SearchIn::Changed) => args.push(format!("-G{}", escape_regex(text, true))),
    }
    if !filter.match_case {
        // Also makes the author match case-insensitive (harmless for exact names), and git
        // applies it to `-S` and `-G` too.
        args.push("--regexp-ignore-case".into());
    }
    args.extend(filter.walk_args());
    Some(git::git(args).timeout(git::SLOW))
}

/// Escapes a literal for a basic or an extended regular expression. In a basic one `+?(){}|`
/// are literal, and escaping them would turn them into operators.
fn escape_regex(text: &str, extended: bool) -> String {
    let mut out = String::with_capacity(text.len() + 4);
    for c in text.chars() {
        let special = matches!(c, '\\' | '.' | '[' | ']' | '*' | '^' | '$')
            || (extended && matches!(c, '+' | '?' | '(' | ')' | '{' | '}' | '|'));
        if special {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_what_git_narrows_from_what_is_matched_afterwards() {
        let filter = LogFilter {
            branches: vec!["refs/heads/dev".into()],
            users: vec!["Ann".into()],
            ..Default::default()
        };
        assert_eq!(filter.structural().branches, ["refs/heads/dev"]);
        assert!(filter.structural().users.is_empty());
        assert!(!filter.is_structural());
        assert!(filter.structural().is_structural());

        // The order is read by git, so it belongs to the history; opened gaps do not.
        let filter = LogFilter {
            date_order: true,
            collapse_linear: true,
            expanded: vec![["a".repeat(40), "b".repeat(40)]],
            ..Default::default()
        };
        assert!(filter.structural().date_order);
        assert!(filter.structural().expanded.is_empty());
        assert!(filter.validate().is_ok());
        let bad = LogFilter {
            expanded: vec![["--all".into(), "b".repeat(40)]],
            ..Default::default()
        };
        assert!(bad.validate().is_err());
    }

    #[test]
    fn date_order_interleaves_what_intellisort_keeps_together() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        git_ok(&repo, &["branch", "feature"]);
        sb.commit(&repo, "m.txt", "M1");
        git_ok(&repo, &["switch", "-q", "feature"]);
        sb.commit(&repo, "f.txt", "F1");
        git_ok(&repo, &["switch", "-q", "main"]);
        sb.commit(&repo, "m.txt", "M2");
        git_ok(&repo, &["switch", "-q", "feature"]);
        sb.commit(&repo, "f.txt", "F2");

        let by_date = view(
            &repo,
            &LogFilter {
                date_order: true,
                ..Default::default()
            },
        );
        assert_eq!(subjects(&by_date), ["F2", "M2", "F1", "M1", "initial"]);
        let sorted = view(&repo, &LogFilter::default());
        let s = subjects(&sorted);
        let at = |name: &str| s.iter().position(|x| *x == name).unwrap();
        assert_eq!(at("F1"), at("F2") + 1, "{s:?}");
        assert_eq!(at("M1"), at("M2") + 1, "{s:?}");
    }

    #[test]
    fn refuses_values_git_would_read_as_options() {
        let bad = [
            LogFilter {
                branches: vec!["--output=x".into()],
                ..Default::default()
            },
            LogFilter {
                branches: vec!["refs/heads/a..refs/heads/b".into()],
                ..Default::default()
            },
            LogFilter {
                since: Some("--all".into()),
                ..Default::default()
            },
            LogFilter {
                since: Some("2026-11-01;rm".into()),
                ..Default::default()
            },
            LogFilter {
                text: Some("a\nb".into()),
                ..Default::default()
            },
        ];
        for filter in bad {
            assert!(filter.validate().is_err(), "{filter:?}");
        }
        let good = LogFilter {
            branches: vec!["HEAD".into(), "refs/remotes/origin/dev".into()],
            paths: vec!["src/app dir".into()],
            users: vec!["Ann O'Neil".into()],
            since: Some("2026-11-01 00:00".into()),
            until: Some("2026-11-30 23:59:59".into()),
            text: Some("fix(log): [x]".into()),
            ..Default::default()
        };
        assert_eq!(good.validate(), Ok(()));
    }

    #[test]
    fn walks_all_refs_or_the_chosen_branches_and_ends_options_first() {
        let all = LogFilter::default().walk_args();
        assert!(all.contains(&"--all".to_string()));
        assert!(all.contains(&"--exclude=refs/stash".to_string()));
        assert_eq!(all[all.len() - 2..], ["--end-of-options", "--"]);

        let some = LogFilter {
            branches: vec!["refs/heads/dev".into()],
            paths: vec!["src".into()],
            ..Default::default()
        }
        .walk_args();
        assert_eq!(
            some,
            [
                "--parents",
                "--end-of-options",
                "refs/heads/dev",
                "--",
                "src"
            ]
        );
    }

    #[test]
    fn recognises_hash_prefixes() {
        let text = |t: &str| LogFilter {
            text: Some(t.into()),
            ..Default::default()
        };
        assert_eq!(text("4654de16").hash_prefix(), Some("4654de16"));
        assert_eq!(text("abc").hash_prefix(), None);
        assert_eq!(text("fix").hash_prefix(), None);
        assert!(match_command(&LogFilter::default()).is_none());
        assert!(match_command(&text("fix")).is_some());
    }

    #[test]
    fn escapes_literals_for_both_regex_kinds() {
        assert_eq!(escape_regex("A. B [x] (y)", false), r"A\. B \[x\] (y)");
        assert_eq!(escape_regex("A. B [x] (y)", true), r"A\. B \[x\] \(y\)");
    }

    use crate::graph::{self, Graph, LayoutOptions};
    use crate::testutil::{Sandbox, git_ok};
    use std::path::Path;

    /// main: initial - fix(a) by Ann - docs by Bob - feat(b) by Ann under her old address
    /// (mapped by `.mailmap`) - chore by Bob touching `src/`.
    fn team_repo(sb: &Sandbox) -> std::path::PathBuf {
        let repo = sb.repo("repo");
        let as_user = |name: &str, email: &str, file: &str, message: &str| {
            std::fs::create_dir_all(repo.join(file).parent().unwrap()).unwrap();
            std::fs::write(repo.join(file), message).unwrap();
            git_ok(&repo, &["add", file]);
            sb.git_timed(
                &repo,
                &[
                    "-c",
                    &format!("user.name={name}"),
                    "-c",
                    &format!("user.email={email}"),
                    "commit",
                    "-q",
                    "-m",
                    message,
                ],
            );
        };
        std::fs::write(
            repo.join(".mailmap"),
            "Ann <ann@new.example> <ann@old.example>\n",
        )
        .unwrap();
        as_user("Ann", "ann@new.example", "a.txt", "fix(a): the first fix");
        as_user("Bob", "bob@example.com", "docs.md", "docs: explain it");
        as_user("Ann Old", "ann@old.example", "b.txt", "feat(b): a feature");
        as_user("Bob", "bob@example.com", "src/main.rs", "chore: tidy src");
        repo
    }

    fn view(repo: &Path, filter: &LogFilter) -> Graph {
        let options = LayoutOptions::default();
        let (base, _) = graph::load(repo, &filter.structural(), &options).unwrap();
        if filter.is_structural() {
            return base;
        }
        graph::narrow(&base, repo, filter, &options).unwrap().0
    }

    fn subjects(g: &Graph) -> Vec<&str> {
        (0..g.len()).map(|r| g.commits.subject(r)).collect()
    }

    /// main: one - two - merge of side (s1) - three.
    fn merged_repo(sb: &Sandbox) -> std::path::PathBuf {
        let repo = sb.repo("merged");
        let commit = |m: &str| sb.git_timed(&repo, &["commit", "-q", "--allow-empty", "-m", m]);
        commit("one");
        git_ok(&repo, &["checkout", "-q", "-b", "side"]);
        commit("s1");
        git_ok(&repo, &["checkout", "-q", "main"]);
        commit("two");
        sb.git_timed(
            &repo,
            &["merge", "-q", "--no-ff", "side", "-m", "merge side"],
        );
        commit("three");
        git_ok(&repo, &["branch", "-q", "-D", "side"]);
        repo
    }

    #[test]
    fn first_parent_drops_a_merges_other_parents_and_no_merges_drops_merges() {
        let sb = Sandbox::new();
        let repo = merged_repo(&sb);
        assert_eq!(
            subjects(&view(&repo, &LogFilter::default())),
            ["three", "merge side", "s1", "two", "one", "initial"]
        );
        let first = view(
            &repo,
            &LogFilter {
                first_parent: true,
                ..Default::default()
            },
        );
        assert_eq!(
            subjects(&first),
            ["three", "merge side", "two", "one", "initial"]
        );
        // git still prints both parents of the merge; only the first is kept.
        assert_eq!(first.commits.parents(1).len(), 1);
        assert_eq!(first.commits.parents(1)[0].down, 2);
        let no_merges = view(
            &repo,
            &LogFilter {
                no_merges: true,
                ..Default::default()
            },
        );
        assert_eq!(
            subjects(&no_merges),
            ["three", "s1", "two", "one", "initial"]
        );
        // three's parent was the merge: a dotted edge now.
        assert!(
            no_merges
                .commits
                .is_dotted(no_merges.commits.edge_ids(0).start)
        );
    }

    #[test]
    fn narrows_to_a_user_through_the_mailmap_and_bridges_the_gaps() {
        let sb = Sandbox::new();
        let repo = team_repo(&sb);
        let g = view(
            &repo,
            &LogFilter {
                users: vec!["Ann".into()],
                ..Default::default()
            },
        );
        assert_eq!(
            subjects(&g),
            ["feat(b): a feature", "fix(a): the first fix"]
        );
        assert_eq!(g.commits.author(0), ("Ann", "ann@new.example"));
        // feat(b) -> docs (hidden) -> fix(a): one dotted edge.
        assert_eq!(g.commits.parents(0)[0].down, 1);
        assert!(g.commits.is_dotted(g.commits.edge_ids(0).start));
        assert!(g.rows(0, 2, false)[0].lines.iter().any(|l| l.dotted));
        // The lane keeps main's color although main's own commit is hidden.
        let full = view(&repo, &LogFilter::default());
        let main_color = full.rows(0, 1, false)[0].color;
        assert!(g.rows(0, 2, false).iter().all(|r| r.color == main_color));
    }

    #[test]
    fn a_filtered_view_keeps_the_trunk_on_the_left() {
        let sb = Sandbox::new();
        let repo = team_repo(&sb);
        git_ok(&repo, &["checkout", "-q", "-b", "topic", "HEAD~3"]);
        sb.git_timed(
            &repo,
            &[
                "-c",
                "user.name=Ann",
                "-c",
                "user.email=ann@new.example",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "feat(t): a topic",
            ],
        );
        git_ok(&repo, &["checkout", "-q", "main"]);
        let g = view(
            &repo,
            &LogFilter {
                users: vec!["Ann".into()],
                ..Default::default()
            },
        );
        let rows = g.rows(0, g.len(), false);
        let lane = |subject: &str| rows.iter().find(|r| r.subject == subject).unwrap().lane;
        // main's tip is Bob's and hidden, so no shown commit names main; its line is still
        // the trunk, and Ann's topic branch sits to its right.
        assert_eq!(lane("feat(b): a feature"), 0);
        assert_eq!(lane("fix(a): the first fix"), 0);
        assert_eq!(lane("feat(t): a topic"), 1);
    }

    #[test]
    fn narrows_by_path_text_date_and_hash() {
        let sb = Sandbox::new();
        let repo = team_repo(&sb);
        let by_path = view(
            &repo,
            &LogFilter {
                paths: vec!["src".into()],
                ..Default::default()
            },
        );
        assert_eq!(subjects(&by_path), ["chore: tidy src"]);

        let text = |t: &str, regex: bool, match_case: bool| LogFilter {
            text: Some(t.into()),
            regex,
            match_case,
            ..Default::default()
        };
        assert_eq!(
            subjects(&view(&repo, &text("FIX(A)", false, false))),
            ["fix(a): the first fix"]
        );
        assert!(subjects(&view(&repo, &text("FIX(A)", false, true))).is_empty());
        assert_eq!(
            subjects(&view(&repo, &text("^(feat|chore)", true, false))),
            ["chore: tidy src", "feat(b): a feature"]
        );

        let all = view(&repo, &LogFilter::default());
        let oid = all.commits.oid(1)[..8].to_string();
        assert_eq!(
            subjects(&view(&repo, &text(&oid, false, false))),
            ["feat(b): a feature"]
        );

        // The sandbox clock starts at 2023-11-14 22:13:20 UTC and ticks a second per commit.
        let since = LogFilter {
            since: Some("2023-11-14 22:13:23 +0000".into()),
            ..Default::default()
        };
        assert_eq!(
            subjects(&view(&repo, &since)),
            ["chore: tidy src", "feat(b): a feature", "docs: explain it"]
        );
    }

    /// `Letter(a)` added in one commit, moved to the top of the file in a second (its count
    /// unchanged), left alone by a third that changes another line, and removed in a fourth.
    fn pickaxe_repo(sb: &Sandbox) -> std::path::PathBuf {
        let repo = sb.repo("repo");
        let commit = |content: &str, message: &str| {
            std::fs::write(repo.join("grades.py"), content).unwrap();
            git_ok(&repo, &["add", "grades.py"]);
            sb.git_timed(&repo, &["commit", "-q", "-m", message]);
        };
        commit("a = 1\nb = 2\nc = 3\nd = 4\n", "start");
        commit(
            "a = 1\nb = 2\nc = 3\nd = 4\ngrade = Letter(a)\n",
            "add letter",
        );
        commit(
            "grade = Letter(a)\na = 1\nb = 2\nc = 3\nd = 4\n",
            "move letter",
        );
        commit("grade = Letter(a)\na = 1\nb = 2\nc = 3\nd = 5\n", "d is 5");
        commit("a = 1\nb = 2\nc = 3\nd = 5\n", "remove letter");
        repo
    }

    #[test]
    fn searches_the_code_added_removed_or_changed() {
        let sb = Sandbox::new();
        let repo = pickaxe_repo(&sb);
        let search = |search: SearchIn, t: &str, regex: bool, match_case: bool| {
            let filter = LogFilter {
                text: Some(t.into()),
                regex,
                match_case,
                search,
                ..Default::default()
            };
            subjects(&view(&repo, &filter))
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        let both = ["remove letter", "add letter"];
        let three = ["remove letter", "move letter", "add letter"];
        // -S: the count changes when the text is added and removed, not when it moves.
        assert_eq!(search(SearchIn::Added, "Letter(a)", false, true), both);
        // -G: every commit with a changed line that matches, the move too.
        assert_eq!(search(SearchIn::Changed, "Letter(a)", false, true), three);
        // Above, the literal was escaped: as a regex, "(a)" is a group, matching "Lettera".
        assert!(search(SearchIn::Changed, "Letter(a)", true, true).is_empty());
        // Regexes: --pickaxe-regex for -S, -G's own for -G.
        assert_eq!(search(SearchIn::Added, "Let+er\\(", true, true), both);
        assert_eq!(search(SearchIn::Changed, "^grade = L", true, true), three);
        // Match case off reaches the pickaxe too.
        assert!(search(SearchIn::Added, "letter(A)", false, true).is_empty());
        assert_eq!(search(SearchIn::Added, "letter(A)", false, false), both);
        assert!(search(SearchIn::Changed, "LETTER", false, true).is_empty());
        assert_eq!(search(SearchIn::Changed, "LETTER", false, false), three);
        assert_eq!(search(SearchIn::Added, "let+er", true, false), both);
        // Messages are searched as before, the code is not.
        assert_eq!(search(SearchIn::Message, "letter", false, true), three);
        assert!(search(SearchIn::Message, "grade", false, true).is_empty());
        // A hex text is a commit id only for a search of messages.
        let all = view(&repo, &LogFilter::default());
        let oid = all.commits.oid(1)[..8].to_string();
        assert_eq!(search(SearchIn::Message, &oid, false, false), ["d is 5"]);
        assert!(search(SearchIn::Added, &oid, false, false).is_empty());
    }

    #[test]
    fn a_code_search_reports_progress_and_stops_when_cancelled() {
        let sb = Sandbox::new();
        let repo = pickaxe_repo(&sb);
        let options = LayoutOptions::default();
        let filter = LogFilter {
            text: Some("Letter".into()),
            search: SearchIn::Changed,
            ..Default::default()
        };
        assert!(filter.searches_code());
        let (base, _) = graph::load(&repo, &filter.structural(), &options).unwrap();
        let seen = std::cell::RefCell::new(Vec::new());
        let (g, _) = graph::narrow_watched(&base, &repo, &filter, &options, None, &|n| {
            seen.borrow_mut().push(n)
        })
        .unwrap();
        assert_eq!(g.len(), 3);
        assert_eq!(*seen.borrow(), [1, 2, 3]);

        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let err = graph::narrow_watched(&base, &repo, &filter, &options, Some(flag), &|_| {})
            .err()
            .expect("a cancelled search gives no view");
        assert!(
            matches!(err, crate::git::GitError::Cancelled { .. }),
            "{err}"
        );
    }

    #[test]
    fn follows_only_the_chosen_branches() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        git_ok(&repo, &["switch", "-q", "-c", "side"]);
        sb.commit(&repo, "s.txt", "side work");
        git_ok(&repo, &["switch", "-q", "main"]);
        sb.commit(&repo, "m.txt", "main work");
        let g = view(
            &repo,
            &LogFilter {
                branches: vec!["refs/heads/side".into()],
                ..Default::default()
            },
        );
        assert_eq!(subjects(&g), ["side work", "initial"]);
        let collapsed = view(
            &repo,
            &LogFilter {
                collapse_linear: true,
                ..Default::default()
            },
        );
        assert_eq!(collapsed.len(), 3, "nothing linear enough to hide");
    }

    #[test]
    fn collapses_the_clicked_run_and_hides_branches() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        // main: initial, m1..m4 (a linear run); long: l1..l4 off m1 (another run).
        sb.commit(&repo, "m.txt", "m1");
        git_ok(&repo, &["switch", "-q", "-c", "long"]);
        for i in 1..=4 {
            sb.commit(&repo, "l.txt", &format!("l{i}"));
        }
        git_ok(&repo, &["switch", "-q", "main"]);
        for i in 2..=4 {
            sb.commit(&repo, "m.txt", &format!("m{i}"));
        }
        let all = view(&repo, &LogFilter::default());
        assert_eq!(all.len(), 9);
        let row = |g: &Graph, s: &str| (0..g.len()).find(|&r| g.commits.subject(r) == s).unwrap();
        let tip = all.commits.oid(row(&all, "l4")).to_string();

        let collapsed = view(
            &repo,
            &LogFilter {
                collapse_runs: vec![tip.clone()],
                ..Default::default()
            },
        );
        let shown = subjects(&collapsed);
        assert!(shown.contains(&"l4"), "the tip stays: {shown:?}");
        assert!(shown.contains(&"m1"), "the fork point stays: {shown:?}");
        assert!(
            !shown.contains(&"l1") && !shown.contains(&"l2") && !shown.contains(&"l3"),
            "the run between them goes: {shown:?}"
        );
        let tip_row = row(&collapsed, "l4");
        assert!(
            collapsed
                .commits
                .parents(tip_row)
                .iter()
                .any(|e| e.down as usize == row(&collapsed, "m1")),
            "joined to the fork point"
        );
        assert!(
            shown.contains(&"m3"),
            "the other run is left alone: {shown:?}"
        );

        let hidden = view(
            &repo,
            &LogFilter {
                hidden: vec!["refs/heads/long".into()],
                ..Default::default()
            },
        );
        assert!(
            !subjects(&hidden).contains(&"l4"),
            "a hidden branch leaves the log"
        );
        assert!(
            subjects(&hidden).contains(&"m1"),
            "commits other refs reach stay"
        );
        assert!(
            LogFilter {
                hidden: vec!["--all".into()],
                ..Default::default()
            }
            .validate()
            .is_err()
        );
    }
}
