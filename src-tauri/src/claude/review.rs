//! The pre-finalize review: Claude reads what a finalize would land on the trunk (the branch's
//! commits and its diff from the merge-base) and lists the risks, before the button is pressed.
//! Cached per repo and (trunk tip, branch tip): the same pair is never reviewed twice.

use std::path::Path;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use super::{Answered, Ask, ask, commit_lines, key};
use crate::git::{self, git};
use crate::ops::{checked_out, plans};
use crate::store::Store;

const KIND: &str = "review";
/// The diff written into the prompt at most, in characters; Claude can read the rest.
pub const MAX_DIFF: usize = 120_000;
const MAX_COMMITS: usize = 100;
/// A review is worth the strongest model: Claude Code's default.
const MODEL: Option<&str> = None;
/// A 3,600-line feature ran past $2 when measured: the default model reads around the diff.
const BUDGET_USD: f64 = 5.0;
/// A 3,600-line feature took 270 s when measured.
const TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewState {
    pub branch: String,
    pub trunk: String,
    pub trunk_tip: String,
    pub tip: String,
    /// Where fixes would be handed off: the worktree that has the branch checked out, else the
    /// repo.
    pub workdir: String,
    pub review: Option<Answered>,
    /// A prompt that hands the review's risks to a Claude session, when it found any.
    pub handoff: Option<String>,
}

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "summary": { "type": "string", "description": "Two or three sentences: what the branch does and how safe it looks." },
            "risks": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "severity": { "type": "string", "enum": ["high", "medium", "low"] },
                        "title": { "type": "string" },
                        "detail": { "type": "string" },
                        "file": { "type": "string" },
                        "line": { "type": "integer" }
                    },
                    "required": ["severity", "title", "detail"]
                }
            }
        },
        "required": ["summary", "risks"]
    })
}

/// What the prompt shows: the commits, the files and the diff (cut at [`MAX_DIFF`]).
pub struct Material {
    pub commits: String,
    pub stat: String,
    pub diff: String,
    pub cut: bool,
}

const DIFF_OPTIONS: [&str; 4] = ["--no-color", "--no-ext-diff", "--no-textconv", "-M"];

pub fn material(repo: &Path, trunk_tip: &str, tip: &str) -> Result<Material, String> {
    let e = |e: git::GitError| e.to_string();
    let base = git(["merge-base", trunk_tip, tip])
        .cwd(repo)
        .text()
        .map_err(e)?
        .trim()
        .to_string();
    let not = format!("^{trunk_tip}");
    let commits = commit_lines(repo, &[tip, &not], MAX_COMMITS)?;
    let mut stat_args = vec!["diff", "--stat=160"];
    stat_args.extend_from_slice(&DIFF_OPTIONS);
    stat_args.extend_from_slice(&[base.as_str(), tip]);
    let stat = git(stat_args)
        .cwd(repo)
        .timeout(git::SLOW)
        .text()
        .map_err(e)?;
    let mut diff_args = vec!["diff"];
    diff_args.extend_from_slice(&DIFF_OPTIONS);
    diff_args.extend_from_slice(&[base.as_str(), tip]);
    let mut diff = git(diff_args)
        .cwd(repo)
        .timeout(git::SLOW)
        .text()
        .map_err(e)?;
    let cut = diff.len() > MAX_DIFF;
    if cut {
        let mut end = MAX_DIFF;
        while !diff.is_char_boundary(end) {
            end -= 1;
        }
        let end = diff[..end].rfind('\n').map_or(end, |n| n + 1);
        diff.truncate(end);
    }
    Ok(Material {
        commits,
        stat,
        diff,
        cut,
    })
}

pub fn prompt(repo: &str, branch: &str, trunk: &str, m: &Material) -> String {
    format!(
        "You are reviewing the branch {branch} of {repo} before it is fast-forwarded into {trunk}: its commits land \
         on {trunk} exactly as they are. The working directory is a checkout of this repository that may be on another \
         branch; the diff below is what lands. Read files here only where the diff leaves a question open; do not survey \
         the code base.\n\n\
         List the risks a careful reviewer would raise: bugs and regressions, breaking changes (APIs, database \
         migrations, configuration, stored data), security problems, missing or weakened tests, and changes that go \
         against how the code base already does things. Give each a severity (high: would break something or lose \
         data; medium: likely a bug or a real gap; low: worth a look), a short title, a detail of one to three \
         sentences, and the file and line when it applies. Leave out style and naming nits. If nothing stands out, \
         say so in the summary and list no risks. Write in English.\n\n\
         Commits:\n{}\nFiles changed:\n{}\nThe diff{}:\n{}",
        m.commits,
        m.stat,
        if m.cut {
            format!(" (cut at {MAX_DIFF} characters; read the files for the rest)")
        } else {
            String::new()
        },
        m.diff
    )
}

/// A prompt that hands the review's risks to a Claude session to fix.
pub fn handoff(workdir: &str, branch: &str, trunk: &str, risks: &Value) -> String {
    let mut p = format!(
        "In {workdir}, on the branch {branch}, address these points from a review before it is finalized into \
         origin/{trunk}. Check out {branch} first if this checkout is on another branch, fix what is real, run the \
         tests, commit, and push the branch."
    );
    for (i, r) in risks.as_array().into_iter().flatten().enumerate() {
        let at = match (r["file"].as_str(), r["line"].as_u64()) {
            (Some(f), Some(l)) => format!(" ({f}:{l})"),
            (Some(f), None) => format!(" ({f})"),
            _ => String::new(),
        };
        p.push_str(&format!(
            " {}. [{}] {}: {}{at}",
            i + 1,
            r["severity"].as_str().unwrap_or("?"),
            r["title"].as_str().unwrap_or(""),
            r["detail"].as_str().unwrap_or("")
        ));
    }
    p
}

/// The review of `origin/<branch>` against origin's trunk: from the cache, or (when `run`) from
/// Claude.
pub fn review(
    store: &Store,
    id: &str,
    repo: &Path,
    name: &str,
    branch: &str,
    run: bool,
) -> Result<ReviewState, String> {
    let e = |e: git::GitError| e.to_string();
    let (trunk, trunk_tip) = plans::trunk(repo)
        .map_err(e)?
        .ok_or("origin has no dev, main or master")?;
    let tip = plans::rev(repo, &format!("refs/remotes/origin/{branch}"))
        .map_err(e)?
        .ok_or_else(|| format!("origin/{branch} does not exist"))?;
    let workdir = checked_out(repo)
        .map_err(e)?
        .remove(&format!("refs/heads/{branch}"))
        .unwrap_or_else(|| repo.display().to_string());
    let k = key(&[&trunk_tip, &tip]);
    let mut state = ReviewState {
        branch: branch.to_string(),
        trunk: trunk.clone(),
        trunk_tip: trunk_tip.clone(),
        tip: tip.clone(),
        workdir,
        review: store
            .claude_answer(id, KIND, &k)
            .ok()
            .flatten()
            .and_then(|j| serde_json::from_str(&j).ok()),
        handoff: None,
    };
    if state.review.is_some() || !run {
        state.handoff = state.handoff_prompt();
        return Ok(state);
    }
    let m = material(repo, &trunk_tip, &tip)?;
    let answered = ask(
        repo,
        &Ask {
            prompt: &prompt(name, branch, &trunk, &m),
            schema: &schema(),
            model: MODEL,
            budget_usd: BUDGET_USD,
            timeout: TIMEOUT,
        },
    )?;
    if let Ok(json) = serde_json::to_string(&answered) {
        let _ = store.save_claude_answer(id, KIND, &k, &json);
    }
    state.review = Some(answered);
    state.handoff = state.handoff_prompt();
    Ok(state)
}

impl ReviewState {
    fn handoff_prompt(&self) -> Option<String> {
        let risks = &self.review.as_ref()?.value["risks"];
        (risks.as_array().is_some_and(|r| !r.is_empty()))
            .then(|| handoff(&self.workdir, &self.branch, &self.trunk, risks))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    #[test]
    fn shows_what_a_finalize_would_land() {
        let sb = Sandbox::new();
        let origin = sb.bare("origin.git");
        let repo = sb.repo("r");
        git_ok(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git_ok(&repo, &["checkout", "-q", "-b", "dev"]);
        git_ok(&repo, &["checkout", "-q", "-b", "feature"]);
        sb.commit(&repo, "api.py", "feat: a new endpoint");
        sb.commit(&repo, "README.md", "docs: say so");
        git_ok(&repo, &["checkout", "-q", "dev"]);
        sb.commit(&repo, "other.txt", "chore: dev moves on");
        git_ok(&repo, &["push", "-q", "origin", "dev", "feature"]);
        let rev = |r: &str| git_ok(&repo, &["rev-parse", r]).trim().to_string();

        let m = material(&repo, &rev("origin/dev"), &rev("origin/feature")).unwrap();
        assert!(m.commits.contains("feat: a new endpoint"));
        assert!(m.commits.contains("docs: say so"));
        assert!(
            !m.commits.contains("dev moves on"),
            "the trunk's own commits are not the branch's"
        );
        assert!(m.stat.contains("api.py") && m.stat.contains("README.md"));
        assert!(
            !m.diff.contains("other.txt"),
            "from the merge-base, not from the trunk's tip"
        );
        assert!(!m.cut);
        let p = prompt("r", "feature", "dev", &m);
        assert!(p.contains("fast-forwarded into dev"));
        assert!(p.contains("+feat: a new endpoint"));

        // Nothing cached and not asked to run: the state alone, with where fixes would go.
        let store = Store::in_memory();
        let s = review(&store, "r", &repo, "r", "feature", false).unwrap();
        assert_eq!(s.trunk, "dev");
        assert_eq!(s.tip, rev("origin/feature"));
        assert!(s.review.is_none());
        assert!(review(&store, "r", &repo, "r", "missing", false).is_err());
    }

    #[test]
    fn hands_the_risks_off() {
        let risks = json!([
            { "severity": "high", "title": "Drops a column", "detail": "The migration loses data.", "file": "m.py", "line": 12 },
            { "severity": "low", "title": "No test", "detail": "Add one." }
        ]);
        let p = handoff("C:/w", "feature", "dev", &risks);
        assert!(p.starts_with("In C:/w, on the branch feature"));
        assert!(p.contains("1. [high] Drops a column: The migration loses data. (m.py:12)"));
        assert!(p.contains("2. [low] No test: Add one."));
    }
}
