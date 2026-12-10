//! Summaries kept on their commits (phase 53): every "Summarize with Claude", of the new commits
//! (the catch-up digest) or of commits picked in the Log, is saved with the commits it covered
//! and the one its mark sits on, so the Log shows it again after a restart or a repo switch.
//!
//! A pick is summarized from its messages and the files each commit changed, never its diffs.
//! Every picked commit is in the prompt by its subject line; bodies and file lists are added
//! newest first while the prompt stays under [`PROMPT_CHARS`].

use std::path::Path;
use std::time::Duration;

use serde::Serialize;

use super::{Answered, Ask, ask, digest, key};
use crate::git::{self, git};
use crate::refs;
use crate::store::{Store, StoredSummary};

/// A summary of the commits new since the repo was last opened.
pub const NEW: &str = "new";
/// A summary of commits picked in the Log.
pub const PICKED: &str = "picked";
/// Commits a pick may have at most.
pub const MAX_PICK: usize = 1000;
/// The prompt of a pick stays under this many characters (about 50,000 to 80,000 tokens).
pub const PROMPT_CHARS: usize = 200_000;
/// Files listed per commit at most.
const FILES: usize = 10;
/// Message body lines kept per commit, as the digest keeps.
const BODY_LINES: usize = 6;
/// A summary needs no deep reasoning: the faster model, as the digest.
const MODEL: &str = "sonnet";
/// Up to this many commits a pick has the digest's cost cap; beyond, [`BIG_BUDGET_USD`].
const SMALL: usize = 150;
const BUDGET_USD: f64 = 1.5;
const BIG_BUDGET_USD: f64 = 3.0;
const TIMEOUT: Duration = Duration::from_secs(300);

/// A kept summary, whole: for the popup.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub id: i64,
    /// [`NEW`] or [`PICKED`].
    pub kind: String,
    pub anchor: String,
    /// The commits it covered, the anchor first.
    pub oids: Vec<String>,
    pub answer: Answered,
}

impl Summary {
    pub fn from_stored(s: StoredSummary) -> Result<Summary, String> {
        let answer = serde_json::from_str(&s.answer)
            .map_err(|e| format!("The kept summary cannot be read ({e})."))?;
        Ok(Summary {
            id: s.id,
            kind: s.kind,
            anchor: s.anchor,
            oids: s.oids.lines().map(str::to_string).collect(),
            answer,
        })
    }
}

/// Where a kept summary shows in one view of the Log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Mark {
    pub id: i64,
    /// The row its mark sits on: the anchor's, or the topmost covered row the view shows.
    pub row: u32,
    /// The rows of its commits that the view shows, top first.
    pub rows: Vec<u32>,
    /// The commits it covered, shown or not.
    pub count: u32,
    pub kind: String,
    pub headline: String,
    pub at: i64,
}

/// The marks of a view: `find` gives a commit's row in it. A summary none of whose commits the
/// view shows has no mark. Newest first, as the store lists them.
pub fn marks(summaries: Vec<StoredSummary>, find: impl Fn(&str) -> Option<u32>) -> Vec<Mark> {
    summaries
        .into_iter()
        .filter_map(|s| {
            let mut rows: Vec<u32> = s.oids.lines().filter_map(&find).collect();
            rows.sort_unstable();
            rows.dedup();
            let row = find(&s.anchor).or_else(|| rows.first().copied())?;
            let headline = serde_json::from_str::<serde_json::Value>(&s.answer)
                .ok()
                .and_then(|a| a["value"]["headline"].as_str().map(str::to_string))
                .unwrap_or_default();
            Some(Mark {
                id: s.id,
                row,
                count: s.oids.lines().count() as u32,
                rows,
                kind: s.kind,
                headline,
                at: s.at,
            })
        })
        .collect()
}

/// One picked commit as the prompt shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picked {
    pub short: String,
    pub date: String,
    pub author: String,
    /// The refs pointing at it, as `git log` decorates it; empty for none.
    pub refs: String,
    pub subject: String,
    pub merge: bool,
    pub body: Vec<String>,
    /// "path +added -removed" (or "path (binary)"), at most [`FILES`].
    pub files: Vec<String>,
    /// Files changed beyond those listed.
    pub more_files: usize,
}

/// The picked commits, newest first (by commit date), with their messages and files changed.
pub fn collect(repo: &Path, oids: &[String]) -> Result<Vec<Picked>, String> {
    let mut input = oids.join("\n");
    input.push('\n');
    let text = git([
        "log",
        "--no-walk=sorted",
        "--stdin",
        "--no-color",
        "--no-show-signature",
        "--use-mailmap",
        "--encoding=UTF-8",
        "--date=short",
        "--numstat",
        "--format=%x1e%h%x00%ad%x00%aN%x00%D%x00%P%x00%s%x00%b%x00",
    ])
    .cwd(repo)
    .input(input)
    .timeout(git::SLOW)
    .text()
    .map_err(|e| e.to_string())?;
    Ok(text.split('\u{1e}').filter_map(parse_one).collect())
}

fn parse_one(record: &str) -> Option<Picked> {
    let mut f = record.split('\0');
    let short = f.next()?.trim();
    if short.is_empty() {
        return None;
    }
    let (date, author, refs, parents, subject) =
        (f.next()?, f.next()?, f.next()?, f.next()?, f.next()?);
    let body = f
        .next()
        .unwrap_or("")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.to_ascii_lowercase().starts_with("co-authored-by"))
        .take(BODY_LINES)
        .map(str::to_string)
        .collect();
    let mut files = Vec::new();
    let mut more_files = 0;
    for line in f.next().unwrap_or("").lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if files.len() == FILES {
            more_files += 1;
        } else if added == "-" {
            files.push(format!("{path} (binary)"));
        } else {
            files.push(format!("{path} +{added} -{removed}"));
        }
    }
    Some(Picked {
        short: short.to_string(),
        date: date.to_string(),
        author: author.to_string(),
        refs: refs.trim().to_string(),
        subject: subject.to_string(),
        merge: parents.split_whitespace().count() > 1,
        body,
        files,
        more_files,
    })
}

/// The prompt for a pick: every commit by its subject line, and as many bodies and file lists,
/// newest first, as fit under [`PROMPT_CHARS`].
pub fn prompt(repo: &str, me: Option<&str>, rows: &[Picked]) -> String {
    let who = me.unwrap_or("a developer");
    let n = rows.len();
    let mut head = format!(
        "You are helping {who} understand {n} {} they picked in the git repository {repo}. They \
         are not necessarily one branch or one run of history; they are listed newest first.\n\n\
         Write a short summary in English: a one-line headline; then sections by theme, each with \
         one to four points that say what changed and why it matters; then, under attention, \
         anything worth a closer look (risky changes, database migrations, configuration). Refer \
         to commits by their short hash. Say only what the commits support. You may read files in \
         this checkout for context, but it may be on another branch.\n",
        if n == 1 { "commit" } else { "commits" }
    );
    let lines: Vec<String> = rows.iter().map(line).collect();
    let details: Vec<String> = rows.iter().map(detail).collect();
    // Room for the note on what was cut, should there be one.
    let mut used = head.len() + 200 + lines.iter().map(String::len).sum::<usize>();
    let mut full = 0;
    for d in &details {
        if used + d.len() > PROMPT_CHARS {
            break;
        }
        used += d.len();
        full += 1;
    }
    if full < n {
        head.push_str(&format!(
            "\nMessage bodies and changed files are given for the newest {full} commits only; the \
             other {} are listed by their subject line.\n",
            n - full
        ));
    }
    head.push('\n');
    for (i, l) in lines.iter().enumerate() {
        head.push_str(l);
        if i < full {
            head.push_str(&details[i]);
        }
    }
    head
}

fn line(r: &Picked) -> String {
    let refs = if r.refs.is_empty() {
        String::new()
    } else {
        format!(" ({})", r.refs)
    };
    let merge = if r.merge { " [a merge]" } else { "" };
    format!(
        "- {} {} {}{refs}: {}{merge}\n",
        r.short, r.date, r.author, r.subject
    )
}

fn detail(r: &Picked) -> String {
    let mut d = String::new();
    for b in &r.body {
        d.push_str(&format!("    {b}\n"));
    }
    if !r.files.is_empty() {
        d.push_str(&format!("    files: {}", r.files.join(", ")));
        if r.more_files > 0 {
            d.push_str(&format!(", and {} more", r.more_files));
        }
        d.push('\n');
    }
    d
}

/// The key of a set of commits, whatever their order.
pub fn set_key(oids: &[String]) -> String {
    let mut sorted: Vec<&str> = oids.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    sorted.dedup();
    key(&sorted)
}

/// Summarizes the commits picked, `oids` top first as the Log shows them (the first is where
/// the mark goes). A set summarized before is answered from the store unless `again`. Returns
/// the summary and whether Claude was asked.
pub fn summarize(
    store: &Store,
    id: &str,
    repo: &Path,
    name: &str,
    oids: &[String],
    again: bool,
) -> Result<(Summary, bool), String> {
    let Some(anchor) = oids.first() else {
        return Err("No commit is picked.".into());
    };
    if oids.len() > MAX_PICK {
        return Err(format!(
            "Pick at most {MAX_PICK} commits to summarize ({} are picked).",
            oids.len()
        ));
    }
    let k = set_key(oids);
    if !again && let Some(kept) = store.summary_by_key(id, &k).map_err(|e| e.to_string())? {
        return Ok((Summary::from_stored(kept)?, false));
    }
    let rows = collect(repo, oids)?;
    if rows.is_empty() {
        return Err("None of the picked commits could be read.".into());
    }
    let me = refs::identity(repo)
        .ok()
        .and_then(|i| i.names.first().cloned());
    let answered = ask(
        repo,
        &Ask {
            prompt: &prompt(name, me.as_deref(), &rows),
            schema: &digest::schema(),
            model: Some(MODEL),
            budget_usd: if oids.len() <= SMALL {
                BUDGET_USD
            } else {
                BIG_BUDGET_USD
            },
            timeout: TIMEOUT,
        },
    )?;
    let saved = keep(store, id, &k, anchor, PICKED, oids, &answered)?;
    Ok((saved, true))
}

/// Saves a summary in the store, returning it as the popup reads it.
pub fn keep(
    store: &Store,
    id: &str,
    key: &str,
    anchor: &str,
    kind: &str,
    oids: &[String],
    answered: &Answered,
) -> Result<Summary, String> {
    let answer = serde_json::to_string(answered).map_err(|e| e.to_string())?;
    let mut list: Vec<String> = vec![anchor.to_string()];
    list.extend(oids.iter().filter(|o| *o != anchor).cloned());
    let stored = StoredSummary {
        id: 0,
        key: key.to_string(),
        anchor: anchor.to_string(),
        kind: kind.to_string(),
        oids: list.join("\n"),
        answer,
        at: answered.at,
    };
    let saved = store
        .save_summary(id, &stored)
        .map_err(|e| format!("The summary could not be kept: {e}"))?;
    Ok(Summary {
        id: saved,
        kind: stored.kind,
        anchor: stored.anchor,
        oids: list,
        answer: answered.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};
    use serde_json::json;

    fn answered(headline: &str) -> Answered {
        Answered {
            value: json!({ "headline": headline, "sections": [] }),
            cost_usd: Some(0.01),
            ms: 900,
            model: None,
            at: 5,
        }
    }

    #[test]
    fn reads_the_picked_commits_newest_first_with_their_files() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        let one = sb.commit(
            &repo,
            "a.txt",
            "feat: one\n\nwhy it matters\n\nCo-Authored-By: X <x@y>",
        );
        let _skipped = sb.commit(&repo, "b.txt", "fix: not picked");
        git_ok(&repo, &["checkout", "-q", "-b", "topic"]);
        let three = sb.commit(&repo, "c.txt", "fix: three");
        git_ok(&repo, &["tag", "v1"]);

        let rows = collect(&repo, &[one.clone(), three.clone()]).unwrap();
        assert_eq!(
            rows.iter().map(|r| r.subject.as_str()).collect::<Vec<_>>(),
            ["fix: three", "feat: one"],
            "only the picked, newest first"
        );
        assert!(three.starts_with(&rows[0].short));
        assert!(rows[0].refs.contains("tag: v1"), "{}", rows[0].refs);
        assert_eq!(rows[0].files, ["c.txt +1 -0"]);
        assert_eq!(rows[1].body, ["why it matters"], "trailers left out");
        assert!(!rows[1].merge);

        let p = prompt("r", Some("Test"), &rows);
        assert!(
            p.contains("helping Test understand 2 commits they picked in the git repository r")
        );
        assert!(p.contains(": fix: three\n    files: c.txt +1 -0\n"));
        assert!(p.contains("    why it matters\n"));
        assert!(!p.contains("not picked"));
        assert!(!p.contains("listed by their subject line"), "nothing cut");
    }

    #[test]
    fn a_big_pick_lists_every_subject_and_cuts_the_details_oldest_first() {
        let rows: Vec<Picked> = (0..1000)
            .map(|i| Picked {
                short: format!("{i:07x}"),
                date: "2026-12-10".into(),
                author: "Olga".into(),
                refs: String::new(),
                subject: format!("feat: change number {i}"),
                merge: false,
                body: vec!["x".repeat(300); 6],
                files: vec!["src/some/longer/path/file.rs +10 -2".into(); 10],
                more_files: 3,
            })
            .collect();
        let p = prompt("r", None, &rows);
        assert!(p.len() <= PROMPT_CHARS, "{} characters", p.len());
        for i in [0, 500, 999] {
            assert!(p.contains(&format!("feat: change number {i}\n")), "{i}");
        }
        let full = p.matches("    files: ").count();
        assert!(full > 0 && full < 1000);
        assert!(p.contains(&format!(
            "given for the newest {full} commits only; the other {} are listed",
            1000 - full
        )));
        assert!(
            p.contains("feat: change number 0\n    x"),
            "the newest has its body"
        );
        assert!(
            p.contains("feat: change number 999\n- ") || p.ends_with("feat: change number 999\n")
        );
        assert!(p.contains(", and 3 more\n"));
    }

    #[test]
    fn a_kept_set_is_answered_without_asking_claude() {
        let store = Store::in_memory();
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let picked = vec![b.clone(), a.clone()];
        let k = set_key(&picked);
        assert_eq!(k, set_key(&[a.clone(), b.clone()]), "order does not matter");
        keep(&store, "r", &k, &b, PICKED, &picked, &answered("Kept")).unwrap();
        // The repo path does not exist: asking Claude or git would fail.
        let (s, ran) = summarize(&store, "r", Path::new("/nowhere"), "r", &picked, false).unwrap();
        assert!(!ran);
        assert_eq!(s.answer.value["headline"], "Kept");
        assert_eq!(s.anchor, b);
        assert_eq!(s.oids, [b.clone(), a.clone()]);
        assert!(
            summarize(&store, "r", Path::new("/nowhere"), "r", &picked, true).is_err(),
            "again asks"
        );
        let many: Vec<String> = (0..=MAX_PICK).map(|i| format!("{i:040x}")).collect();
        assert!(
            summarize(&store, "r", Path::new("."), "r", &many, false)
                .unwrap_err()
                .contains("at most 1000")
        );
        assert!(summarize(&store, "r", Path::new("."), "r", &[], false).is_err());
    }

    #[test]
    fn a_mark_sits_on_its_anchor_or_the_topmost_commit_shown() {
        let store = Store::in_memory();
        let (a, b, c) = ("a".repeat(40), "b".repeat(40), "c".repeat(40));
        let first = keep(
            &store,
            "r",
            "k1",
            &a,
            PICKED,
            &[a.clone(), b.clone(), c.clone()],
            &answered("Three"),
        )
        .unwrap();
        let mut later = answered("Other");
        later.at = 9;
        keep(&store, "r", "k2", &c, NEW, std::slice::from_ref(&c), &later).unwrap();

        // Every commit shown: a at row 2, b at row 7, c at row 4.
        let all = |o: &str| match o.as_bytes()[0] {
            b'a' => Some(2),
            b'b' => Some(7),
            b'c' => Some(4),
            _ => None,
        };
        let m = marks(store.summaries("r").unwrap(), all);
        assert_eq!(m.len(), 2);
        assert_eq!(
            (m[0].headline.as_str(), m[0].row),
            ("Other", 4),
            "newest first"
        );
        assert_eq!(m[1].id, first.id);
        assert_eq!(
            (m[1].row, m[1].rows.clone(), m[1].count),
            (2, vec![2, 4, 7], 3)
        );

        // A filter hides a: the mark moves to the topmost covered row shown.
        let no_a = |o: &str| if o.starts_with('a') { None } else { all(o) };
        let m = marks(store.summaries("r").unwrap(), no_a);
        assert_eq!(
            (m[1].row, m[1].rows.clone(), m[1].count),
            (4, vec![4, 7], 3)
        );

        // A view showing none of a summary's commits has no mark for it.
        let only_b = |o: &str| if o.starts_with('b') { Some(0) } else { None };
        let m = marks(store.summaries("r").unwrap(), only_b);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].id, m[0].row), (first.id, 0));
    }
}
