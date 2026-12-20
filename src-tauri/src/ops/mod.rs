//! Operations: every write refrail makes to a repo goes through here.
//!
//! An operation is planned first ([`Ops::plan`]): a preflight reads the repo, decides whether
//! the operation may run at all, and lists the exact git commands it will run with the checks
//! between them. The UI shows that plan; only when the user confirms does [`Ops::run`] execute
//! it, step by step, logging every command to the Console and stopping at the first step that
//! fails. Checks run again at that moment, so a ref that moved after the plan was shown stops
//! the operation instead of being overwritten.
//!
//! Writes keep to the refs-only invariant: `fetch`, `push` (fast-forward, or with a lease on
//! the expected old value), `update-ref` with expected old values (`git replay` output piped
//! into `update-ref --stdin`), and branch and tag create/delete. A branch checked out in any
//! worktree is never moved or deleted. A rebase of a branch on origin also writes commit
//! objects (`merge-tree --write-tree`, `commit-tree`), which change no ref until it is pushed.

pub mod plans;
pub mod rewrite;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::cilog::LogRef;
use crate::console::{Console, ConsoleEntry, EntryKind};
use crate::discovery::parse_worktree_list;
use crate::git::{GitError, git};
use crate::github::{CiSource, CiState};

/// What the user asked for. Branch names are short (`feature-x`), refs full.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Request {
    /// Fast-forward origin's trunk to `origin/<branch>` (review finalize). `ignore_ci`: the
    /// user chose to finalize although the tip's CI failed or is still running.
    Finalize {
        branch: String,
        #[serde(default, rename = "ignoreCi")]
        ignore_ci: bool,
    },
    /// Replay the local branch's own commits onto origin's trunk and push with a lease.
    Rebase { branch: String },
    /// Rebase `origin/<branch>` onto origin's trunk without a checkout, each copy committed by
    /// its own author, and force-push it with a lease. Without `as_authors` every commit must
    /// be the user's; with it (the danger zone) anyone's, after a typed confirmation, with the
    /// old tip kept on origin as a backup branch in the same atomic push.
    RebaseOrigin {
        branch: String,
        #[serde(default, rename = "asAuthors")]
        as_authors: bool,
    },
    /// Push a local branch to origin: a new branch, or a fast-forward of origin's. Never forced.
    Push { branch: String },
    /// Fast-forward local branches to their origin upstreams.
    Sync,
    /// Delete these refs: `refs/heads/…`, `refs/remotes/origin/…` (on origin), `refs/tags/…`.
    Delete { refs: Vec<String> },
    /// Delete branches merged into origin's trunk; None selects every candidate.
    Cleanup { selected: Option<Vec<String>> },
    /// Create a branch or a tag at a commit, optionally pushed.
    Create {
        tag: bool,
        name: String,
        at: String,
        push: bool,
    },
    /// Copy commits (one first-parent run, in any order) onto the local branch `onto` without a
    /// checkout, optionally pushing it.
    CherryPick {
        commits: Vec<String>,
        onto: String,
        push: bool,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub id: u64,
    pub title: String,
    /// The label of the button that runs it.
    pub verb: String,
    /// What the operation will do, a line each.
    pub facts: Vec<String>,
    pub warnings: Vec<String>,
    /// Why it cannot run; the plan then has no steps.
    pub blocked: Option<Blocked>,
    pub steps: Vec<Step>,
    /// Rewrites or deletes something.
    pub destructive: bool,
    /// For a cleanup: the branches to choose from.
    pub choices: Vec<Choice>,
    /// Offered once it ran (finalize offers to delete the branch).
    pub follow_up: Option<FollowUp>,
    /// Pages to look at first: finalize links the tip's unfinished checks and its commit.
    pub links: Vec<Link>,
    /// A phrase the user must type before it runs (the danger zone's rebase as its authors).
    pub confirm: Option<String>,
    /// Text to copy once it ran: the note for the authors of a branch rebased as them.
    pub note: Option<String>,
    /// Finalize blocked behind the trunk: the rebases it can offer instead.
    pub rebase: Option<RebaseOffer>,
}

/// What Finalize offers for a branch behind the trunk: "Rebase onto dev and push" when every
/// commit is the user's, otherwise that disabled and the danger zone's "Rebase as its authors".
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RebaseOffer {
    pub branch: String,
    pub trunk: String,
    /// The commits by anyone else: "3 commits by Volodimir Kutishchev". None when all are the
    /// user's own.
    pub others: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub label: String,
    pub url: String,
    /// A check's state, for its mark.
    pub ci: Option<CiState>,
    /// The check and its commit, for "Show log".
    pub log: Option<LogRef>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Blocked {
    pub reason: String,
    /// Text to copy for whoever can unblock it: the branch's author, or a Claude session.
    pub message: Option<String>,
    /// The message is a prompt for Claude (a hand-off), not a note for a person.
    pub handoff: bool,
    /// For a hand-off: the folder to open Claude in (the worktree that has the branch checked
    /// out, or the repo).
    pub workdir: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    /// Why this step is there.
    pub label: String,
    /// The command line exactly as it runs.
    pub command: String,
    /// A read-only check rather than a write.
    pub check: bool,
    #[serde(skip)]
    action: Action,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    pub full: String,
    pub label: String,
    pub detail: String,
    pub checked: bool,
    /// Why it cannot be chosen.
    pub disabled: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FollowUp {
    pub label: String,
    pub request: Request,
}

#[derive(Debug, Clone)]
enum Action {
    Check(Check),
    Git {
        args: Vec<String>,
        network: bool,
    },
    /// `git replay <args>` piped into `git update-ref --stdin`.
    Replay {
        args: Vec<String>,
    },
    /// One commit copied onto a new parent: merge-tree, then commit-tree as its author.
    Copy(Box<rewrite::Copy>),
}

#[derive(Debug, Clone)]
enum Check {
    /// Each ref still points at its commit (None: does not exist).
    RefsAre(Vec<(String, Option<String>)>),
    /// `ancestor` is an ancestor of `descendant`; otherwise stop with `otherwise`.
    Ancestor {
        ancestor: String,
        descendant: String,
        otherwise: String,
    },
    /// No worktree has these branches (full names) checked out.
    NotCheckedOut(Vec<String>),
}

impl Step {
    fn git(label: impl Into<String>, args: &[&str], network: bool) -> Step {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        Step {
            label: label.into(),
            command: git(&args).describe(),
            check: false,
            action: Action::Git { args, network },
        }
    }

    fn replay(label: impl Into<String>, args: Vec<String>) -> Step {
        Step {
            label: label.into(),
            command: format!(
                "{} | git update-ref --stdin",
                git(std::iter::once("replay".to_string()).chain(args.iter().cloned())).describe()
            ),
            check: false,
            action: Action::Replay { args },
        }
    }

    fn check(label: impl Into<String>, check: Check) -> Step {
        let command = match &check {
            Check::RefsAre(refs) => {
                let mut args = vec!["rev-parse", "--verify", "--quiet"];
                args.extend(refs.iter().map(|(r, _)| r.as_str()));
                git(args).describe()
            }
            Check::Ancestor {
                ancestor,
                descendant,
                ..
            } => git(["merge-base", "--is-ancestor", ancestor, descendant]).describe(),
            Check::NotCheckedOut(_) => git(["worktree", "list", "--porcelain"]).describe(),
        };
        Step {
            label: label.into(),
            command,
            check: true,
            action: Action::Check(check),
        }
    }
}

/// How one step of a run went, sent to the webview as it happens.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepEvent {
    pub plan: u64,
    pub index: usize,
    /// "running", "ok" or "failed".
    pub state: &'static str,
    pub output: String,
    pub ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    pub ok: bool,
    /// What happened, in a sentence.
    pub message: String,
    pub follow_up: Option<FollowUp>,
}

/// A plan in the making; [`Ops::plan`] gives it an id.
struct Draft {
    title: String,
    verb: String,
    facts: Vec<String>,
    warnings: Vec<String>,
    blocked: Option<Blocked>,
    steps: Vec<Step>,
    destructive: bool,
    choices: Vec<Choice>,
    follow_up: Option<FollowUp>,
    links: Vec<Link>,
    confirm: Option<String>,
    note: Option<String>,
    rebase: Option<RebaseOffer>,
}

impl Draft {
    fn new(title: impl Into<String>, verb: impl Into<String>) -> Draft {
        Draft {
            title: title.into(),
            verb: verb.into(),
            facts: Vec::new(),
            warnings: Vec::new(),
            blocked: None,
            steps: Vec::new(),
            destructive: false,
            choices: Vec::new(),
            follow_up: None,
            links: Vec::new(),
            confirm: None,
            note: None,
            rebase: None,
        }
    }

    fn block(mut self, reason: impl Into<String>) -> Draft {
        self.blocked = Some(Blocked {
            reason: reason.into(),
            message: None,
            handoff: false,
            workdir: None,
        });
        self.steps.clear();
        self
    }

    /// Blocked, with a note for the person who can unblock it.
    fn block_with(mut self, reason: impl Into<String>, message: String) -> Draft {
        self.blocked = Some(Blocked {
            reason: reason.into(),
            message: Some(message),
            handoff: false,
            workdir: None,
        });
        self.steps.clear();
        self
    }

    /// Blocked, with a prompt for a Claude session to open in `workdir`.
    fn block_handoff(
        mut self,
        reason: impl Into<String>,
        prompt: String,
        workdir: String,
    ) -> Draft {
        self.blocked = Some(Blocked {
            reason: reason.into(),
            message: Some(prompt),
            handoff: true,
            workdir: Some(workdir),
        });
        self.steps.clear();
        self
    }
}

struct Stored {
    repo: PathBuf,
    name: String,
    plan: Plan,
}

/// Plans kept for running; older ones are forgotten.
const KEPT_PLANS: usize = 32;

#[derive(Default)]
pub struct Ops {
    plans: Mutex<Vec<Stored>>,
    next: AtomicU64,
    running: Mutex<Vec<PathBuf>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Ops {
    /// Reads the repo and plans `request`. Only read-only git runs here.
    /// `ci` tells the finalize gate the tip's CI (GitHub, or nothing).
    pub fn plan(
        &self,
        repo: &Path,
        name: &str,
        request: &Request,
        ci: &dyn CiSource,
    ) -> Result<Plan, GitError> {
        let draft = plans::draft(repo, request, ci)?;
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let plan = Plan {
            id,
            title: draft.title,
            verb: draft.verb,
            facts: draft.facts,
            warnings: draft.warnings,
            steps: if draft.blocked.is_some() {
                Vec::new()
            } else {
                draft.steps
            },
            blocked: draft.blocked,
            destructive: draft.destructive,
            choices: draft.choices,
            follow_up: draft.follow_up,
            links: draft.links,
            confirm: draft.confirm,
            note: draft.note,
            rebase: draft.rebase,
        };
        let mut stored = lock(&self.plans);
        if stored.len() >= KEPT_PLANS {
            stored.remove(0);
        }
        stored.push(Stored {
            repo: repo.to_path_buf(),
            name: name.to_string(),
            plan: plan.clone(),
        });
        Ok(plan)
    }

    /// Runs a plan made by [`Ops::plan`], once. `progress` hears each step start and end.
    /// `typed` is what the user typed for a plan that asks for a phrase; a plan that does runs
    /// only when it matches, whatever the dialog let through.
    pub fn run(
        &self,
        id: u64,
        typed: Option<&str>,
        console: &Console,
        progress: impl Fn(StepEvent),
    ) -> Result<RunResult, String> {
        let stored = {
            let mut plans = lock(&self.plans);
            let index = plans
                .iter()
                .position(|s| s.plan.id == id)
                .ok_or("This plan is gone; plan the operation again.")?;
            if let Some(phrase) = &plans[index].plan.confirm
                && typed != Some(phrase.as_str())
            {
                return Err(format!("Type \"{phrase}\" to confirm; nothing was run."));
            }
            plans.remove(index)
        };
        if stored.plan.blocked.is_some() || stored.plan.steps.is_empty() {
            return Err("This operation is blocked.".into());
        }
        {
            let mut running = lock(&self.running);
            if running.contains(&stored.repo) {
                return Err("Another operation is running in this repo.".into());
            }
            running.push(stored.repo.clone());
        }
        let result = run_steps(&stored, console, &progress);
        lock(&self.running).retain(|r| r != &stored.repo);
        Ok(result)
    }
}

fn run_steps(stored: &Stored, console: &Console, progress: &dyn Fn(StepEvent)) -> RunResult {
    let plan = &stored.plan;
    for (index, step) in plan.steps.iter().enumerate() {
        progress(StepEvent {
            plan: plan.id,
            index,
            state: "running",
            output: String::new(),
            ms: None,
        });
        let started = Instant::now();
        let outcome = execute(&stored.repo, &step.action);
        let ms = started.elapsed().as_millis() as u64;
        let (ok, output) = match outcome {
            Ok(output) => (true, output),
            Err(output) => (false, output),
        };
        console.push(
            ConsoleEntry::new(EntryKind::Command, Some(&stored.name), step.command.clone())
                .failed(!ok)
                .took(ms)
                .output(output.clone()),
        );
        progress(StepEvent {
            plan: plan.id,
            index,
            state: if ok { "ok" } else { "failed" },
            output: output.clone(),
            ms: Some(ms),
        });
        if !ok {
            let done = if index == 0 {
                "Nothing was changed.".to_string()
            } else {
                format!(
                    "Stopped at step {} of {}; the steps before it ran.",
                    index + 1,
                    plan.steps.len()
                )
            };
            let first_line = output.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
            return RunResult {
                ok: false,
                message: format!("{} {done} {first_line}", step.label)
                    .trim()
                    .to_string(),
                follow_up: None,
            };
        }
    }
    RunResult {
        ok: true,
        message: format!("{}: done.", plan.title),
        follow_up: plan.follow_up.clone(),
    }
}

/// Runs one step. Ok carries what git printed; Err why the step failed.
fn execute(repo: &Path, action: &Action) -> Result<String, String> {
    match action {
        Action::Git { args, network } => {
            let mut command = git(args).cwd(repo);
            if *network {
                command = command.network();
            }
            output_of(command)
        }
        Action::Replay { args } => {
            let replay = git(std::iter::once("replay".to_string()).chain(args.iter().cloned()))
                .cwd(repo)
                .timeout(crate::git::SLOW);
            let updates = match replay.output() {
                Ok(out) if out.status.success() => {
                    String::from_utf8_lossy(&out.stdout).into_owned()
                }
                Ok(out) => {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    // Replay writes commits, so git needs to know who is writing them.
                    let identity = [
                        "tell me who you are",
                        "auto-detect email",
                        "empty ident name",
                    ]
                    .iter()
                    .any(|s| stderr.to_lowercase().contains(s));
                    return Err(if identity {
                        format!(
                            "git replay needs your name and email to write the new commits; no ref was changed. \
                             Set them with git config --global user.name and git config --global user.email.\n{stderr}"
                        )
                    } else {
                        format!(
                            "git replay stopped (a conflict, or a commit it cannot replay); no ref was changed.\n{stderr}"
                        )
                    });
                }
                Err(e) => return Err(e.to_string()),
            };
            if !updates.lines().all(|l| l.starts_with("update ")) || updates.trim().is_empty() {
                return Err(format!(
                    "git replay printed something unexpected:\n{updates}"
                ));
            }
            output_of(
                git(["update-ref", "--stdin"])
                    .cwd(repo)
                    .input(updates.clone()),
            )
            .map(|out| format!("{}{out}", updates.trim_end()))
        }
        Action::Check(check) => run_check(repo, check),
        Action::Copy(copy) => rewrite::write(repo, copy),
    }
}

fn output_of(command: crate::git::Git) -> Result<String, String> {
    match command.output() {
        Ok(out) => {
            let mut text = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if !stderr.is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&stderr);
            }
            if out.status.success() {
                Ok(text)
            } else if text.is_empty() {
                Err(format!("git exited with {}", out.status))
            } else {
                Err(text)
            }
        }
        Err(e) => Err(e.to_string()),
    }
}

fn run_check(repo: &Path, check: &Check) -> Result<String, String> {
    match check {
        Check::RefsAre(refs) => {
            for (name, expected) in refs {
                let actual = plans::rev(repo, name).map_err(|e| e.to_string())?;
                if &actual != expected {
                    let short = |o: &Option<String>| {
                        o.as_deref()
                            .map_or("nothing".to_string(), |o| o[..8.min(o.len())].to_string())
                    };
                    return Err(format!(
                        "{name} is {} now, not {} as planned: it moved since the plan was made. Nothing more was changed; plan the operation again.",
                        short(&actual),
                        short(expected)
                    ));
                }
            }
            Ok(format!("{} unchanged", refs.len()))
        }
        Check::Ancestor {
            ancestor,
            descendant,
            otherwise,
        } => match plans::is_ancestor(repo, ancestor, descendant) {
            Ok(true) => Ok("yes".into()),
            Ok(false) => Err(otherwise.clone()),
            Err(e) => Err(e.to_string()),
        },
        Check::NotCheckedOut(branches) => {
            let text = git(["worktree", "list", "--porcelain"])
                .cwd(repo)
                .text()
                .map_err(|e| e.to_string())?;
            for wt in parse_worktree_list(&text) {
                if let Some(b) = wt.branch.as_ref().filter(|b| branches.contains(b)) {
                    return Err(format!(
                        "{} is checked out in {}; refrail never moves or deletes a checked-out branch.",
                        b.trim_start_matches("refs/heads/"),
                        wt.path
                    ));
                }
            }
            Ok("none checked out".into())
        }
    }
}

/// Worktrees by the branch (full name) they have checked out.
pub fn checked_out(repo: &Path) -> Result<HashMap<String, String>, GitError> {
    let text = git(["worktree", "list", "--porcelain"]).cwd(repo).text()?;
    Ok(parse_worktree_list(&text)
        .into_iter()
        .filter_map(|wt| Some((wt.branch?, wt.path)))
        .collect())
}
