//! The catch-up digest: what arrived on origin since the repo was last opened (the commits with
//! a "new" dot), summarized by Claude, and kept per repo and set of commits as a summary
//! ([`summary`]), so opening the repo again shows it at once and the Log marks it on the newest.

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use super::summary::{self, NEW};
use super::{Answered, Ask, ask, key};
use crate::git::{self, git};
use crate::refs;
use crate::store::Store;

const KIND: &str = "digest";
/// Commits written into the prompt at most, the newest.
pub const MAX_COMMITS: usize = 150;
/// Commits walked back from origin's tips to find them.
const WALK: usize = 4000;
/// Message body lines kept per commit.
const BODY_LINES: usize = 6;
/// A summary needs no deep reasoning: the faster model.
const MODEL: &str = "sonnet";
/// 30 commits cost $0.34 when measured (Claude read the checkout too); 150 take more.
const BUDGET_USD: f64 = 1.5;
/// 30 commits took 39 s when measured.
const TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DigestState {
    /// Commits new since the previous open (the "new" dots); 0 when the repo is not open.
    pub unseen: u32,
    /// Those commits, so the UI can find the short hashes the digest cites.
    pub oids: Vec<String>,
    pub digest: Option<Answered>,
}

/// One new commit as the prompt shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub oid: String,
    pub short: String,
    /// The origin branch it came in on.
    pub branch: String,
    pub date: String,
    pub author: String,
    pub subject: String,
    pub body: Vec<String>,
}

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "headline": { "type": "string", "description": "One line: what happened while they were away." },
            "sections": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "title": { "type": "string", "description": "A theme or a branch." },
                        "points": { "type": "array", "items": { "type": "string" } },
                        "commits": { "type": "array", "items": { "type": "string" }, "description": "Short hashes." }
                    },
                    "required": ["title", "points"]
                }
            },
            "attention": {
                "type": "array",
                "items": { "type": "string" },
                "description": "What they should look at themselves: risky changes, migrations, configuration, their own branches."
            }
        },
        "required": ["headline", "sections"]
    })
}

/// The commits among `unseen`, newest first, each with the origin branch it came in on.
pub fn collect(repo: &Path, unseen: &HashSet<String>) -> Result<Vec<Row>, String> {
    let walk = format!("--max-count={WALK}");
    let text = git([
        "log",
        "--source",
        // Patterns for --remotes leave out "refs/remotes/".
        "--exclude=origin/HEAD",
        "--remotes=origin",
        "--no-color",
        "--no-show-signature",
        "--use-mailmap",
        "--encoding=UTF-8",
        "--date=short",
        "--format=%x1e%H%x00%h%x00%S%x00%ad%x00%aN%x00%s%x00%b",
        &walk,
    ])
    .cwd(repo)
    .timeout(git::SLOW)
    .text()
    .map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    let mut found = 0;
    for record in text.split('\u{1e}') {
        let mut f = record.split('\0');
        let (Some(oid), Some(short), Some(source), Some(date), Some(author), Some(subject)) =
            (f.next(), f.next(), f.next(), f.next(), f.next(), f.next())
        else {
            continue;
        };
        if !unseen.contains(oid) {
            continue;
        }
        found += 1;
        if rows.len() < MAX_COMMITS {
            let body = f
                .next()
                .unwrap_or("")
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.to_ascii_lowercase().starts_with("co-authored-by"))
                .take(BODY_LINES)
                .map(str::to_string)
                .collect();
            rows.push(Row {
                oid: oid.to_string(),
                short: short.to_string(),
                branch: source
                    .trim_start_matches("refs/remotes/")
                    .trim_start_matches("origin/")
                    .to_string(),
                date: date.to_string(),
                author: author.to_string(),
                subject: subject.to_string(),
                body,
            });
        }
        if found == unseen.len() {
            break;
        }
    }
    Ok(rows)
}

pub fn prompt(repo: &str, me: Option<&str>, rows: &[Row], total: usize) -> String {
    let who = me.unwrap_or("a developer");
    let mut p = format!(
        "You are helping {who} catch up on the git repository {repo}. Below are the commits that arrived on origin \
         since they last looked, grouped by the origin branch each came in on, newest first.\n\n\
         Write a short digest in English: a one-line headline; then sections by theme or by branch, each with one to \
         four points that say what changed and why it matters; then, under attention, anything they should look at \
         themselves (risky changes, database migrations, configuration, changes to their own branches). Refer to \
         commits by their short hash. Say only what the commits support. You may read files in this checkout for \
         context, but it may be on another branch.\n"
    );
    if total > rows.len() {
        p.push_str(&format!(
            "\nThere are {total} new commits; the newest {} are listed.\n",
            rows.len()
        ));
    }
    let mut branches: Vec<&str> = Vec::new();
    for r in rows {
        if !branches.contains(&r.branch.as_str()) {
            branches.push(&r.branch);
        }
    }
    for b in branches {
        let of: Vec<&Row> = rows.iter().filter(|r| r.branch == b).collect();
        p.push_str(&format!("\n## origin/{b} ({})\n", of.len()));
        for r in of {
            p.push_str(&format!(
                "- {} {} {}: {}\n",
                r.short, r.date, r.author, r.subject
            ));
            for line in &r.body {
                p.push_str(&format!("    {line}\n"));
            }
        }
    }
    p
}

/// The digest of the commits in `unseen`: from the cache, or (when `run`) from Claude.
pub fn digest(
    store: &Store,
    id: &str,
    repo: &Path,
    name: &str,
    unseen: Option<&HashSet<String>>,
    run: bool,
) -> Result<DigestState, String> {
    let Some(unseen) = unseen.filter(|u| !u.is_empty()) else {
        return Ok(DigestState {
            unseen: 0,
            oids: Vec::new(),
            digest: None,
        });
    };
    let mut oids: Vec<&str> = unseen.iter().map(String::as_str).collect();
    oids.sort_unstable();
    let k = key(&oids);
    let kept: Option<Answered> = store
        .summary_by_key(id, &k)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s.answer).ok());
    let cached = kept.or_else(|| {
        // A digest from before phase 53, in the old cache: kept as a summary now, while the set
        // it covered is still known.
        let old: Option<Answered> = store
            .claude_answer(id, KIND, &k)
            .ok()
            .flatten()
            .and_then(|j| serde_json::from_str(&j).ok());
        if let Some(a) = &old
            && let Ok(rows) = collect(repo, unseen)
        {
            keep(store, id, &k, &rows, a);
        }
        old
    });
    if cached.is_some() || !run {
        return Ok(DigestState {
            unseen: unseen.len() as u32,
            oids: oids.iter().map(|o| o.to_string()).collect(),
            digest: cached,
        });
    }
    let rows = collect(repo, unseen)?;
    let me = refs::identity(repo)
        .ok()
        .and_then(|i| i.names.first().cloned());
    let answered = ask(
        repo,
        &Ask {
            prompt: &prompt(name, me.as_deref(), &rows, unseen.len()),
            schema: &schema(),
            model: Some(MODEL),
            budget_usd: BUDGET_USD,
            timeout: TIMEOUT,
        },
    )?;
    keep(store, id, &k, &rows, &answered);
    Ok(DigestState {
        unseen: unseen.len() as u32,
        oids: oids.iter().map(|o| o.to_string()).collect(),
        digest: Some(answered),
    })
}

/// Keeps a digest as a summary of the commits it listed, marked on the newest of them. A
/// failure to write only loses the mark.
fn keep(store: &Store, id: &str, k: &str, rows: &[Row], answered: &Answered) {
    if let Some(newest) = rows.first() {
        let oids: Vec<String> = rows.iter().map(|r| r.oid.clone()).collect();
        let _ = summary::keep(store, id, k, &newest.oid, NEW, &oids, answered);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    #[test]
    fn finds_the_new_commits_and_their_branches() {
        let sb = Sandbox::new();
        let origin = sb.bare("origin.git");
        let repo = sb.repo("r");
        git_ok(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git_ok(&repo, &["checkout", "-q", "-b", "dev"]);
        let old = sb.commit(&repo, "a.txt", "feat: old");
        let one = sb.commit(
            &repo,
            "b.txt",
            "feat: one\n\nwhy it matters\n\nCo-Authored-By: X <x@y>",
        );
        git_ok(&repo, &["checkout", "-q", "-b", "topic"]);
        let two = sb.commit(&repo, "c.txt", "fix: two");
        git_ok(&repo, &["push", "-q", "origin", "dev", "topic"]);
        git_ok(&repo, &["remote", "set-head", "origin", "dev"]);

        let unseen: HashSet<String> = [one.clone(), two.clone()].into_iter().collect();
        let rows = collect(&repo, &unseen).unwrap();
        assert_eq!(rows.len(), 2);
        let by = |s: &str| rows.iter().find(|r| r.subject == s).unwrap();
        assert_eq!(by("fix: two").branch, "topic");
        assert_eq!(by("feat: one").branch, "dev", "not origin/HEAD");
        assert_eq!(
            by("feat: one").body,
            vec!["why it matters"],
            "trailers left out"
        );
        assert!(rows.iter().all(|r| !old.starts_with(&r.short)));

        let p = prompt("r", Some("Test"), &rows, 2);
        assert!(p.contains("helping Test catch up"));
        assert!(p.contains("## origin/topic (1)"));
        assert!(p.contains("## origin/dev (1)"));
        assert!(p.contains("    why it matters"));
        assert!(prompt("r", None, &rows, 9).contains("There are 9 new commits; the newest 2"));
    }

    #[test]
    fn answers_from_the_kept_summary_and_moves_an_old_digest_there() {
        let sb = Sandbox::new();
        let origin = sb.bare("origin.git");
        let repo = sb.repo("r");
        git_ok(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        let older = sb.commit(&repo, "a.txt", "feat: older");
        let newest = sb.commit(&repo, "b.txt", "fix: newest");
        git_ok(&repo, &["push", "-q", "origin", "main"]);

        let store = Store::in_memory();
        let unseen: HashSet<String> = [older.clone(), newest.clone()].into_iter().collect();
        let none = digest(&store, "r", &repo, "r", Some(&unseen), false).unwrap();
        assert_eq!(none.unseen, 2);
        assert!(none.digest.is_none());

        // A digest cached before phase 53 is moved into the summaries, marked on the newest.
        let answered = Answered {
            value: json!({ "headline": "One fix" }),
            cost_usd: Some(0.01),
            ms: 900,
            model: None,
            at: 1,
        };
        let mut sorted = [older.as_str(), newest.as_str()];
        sorted.sort_unstable();
        let k = key(&sorted);
        store
            .save_claude_answer("r", KIND, &k, &serde_json::to_string(&answered).unwrap())
            .unwrap();
        let cached = digest(&store, "r", &repo, "r", Some(&unseen), false).unwrap();
        assert_eq!(cached.digest.as_ref(), Some(&answered));
        let kept = store.summary_by_key("r", &k).unwrap().expect("kept");
        assert_eq!(kept.anchor, newest);
        assert_eq!(kept.kind, NEW);
        assert_eq!(kept.oids, format!("{newest}\n{older}"));

        // From then on the summary answers, and Claude is not asked again.
        store
            .save_claude_answer("r", KIND, &k, "not json any more")
            .unwrap();
        let again = digest(&store, "r", &repo, "r", Some(&unseen), true).unwrap();
        assert_eq!(again.digest, Some(answered), "Claude is not asked again");
        let empty = digest(&store, "r", &repo, "r", None, true).unwrap();
        assert_eq!(empty.unseen, 0);
    }
}
