//! The operations' preflights: what each reads, when it is blocked, and the exact steps
//! it runs. Only read-only git runs here; the writes are the steps.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use super::{Check, Choice, Draft, FollowUp, Link, Request, Step, checked_out};
use crate::cilog::LogRef;
use crate::git::{self, GitError, git};
use crate::github::{Ci, CiSource, CiState};
use crate::merge;
use crate::schedule::rules::TRUNKS;
use crate::stats::spent;

pub(super) fn draft(repo: &Path, request: &Request, ci: &dyn CiSource) -> Result<Draft, GitError> {
    match request {
        Request::Finalize { branch, ignore_ci } => finalize(repo, branch, *ignore_ci, ci),
        Request::Rebase { branch } => rebase(repo, branch),
        Request::RebaseOrigin { branch, as_authors } => {
            super::rewrite::rebase_origin(repo, branch, *as_authors)
        }
        Request::Push { branch } => push(repo, branch),
        Request::Sync => sync(repo),
        Request::Delete { refs } => delete(repo, refs),
        Request::Cleanup { selected } => cleanup(repo, selected.as_deref()),
        Request::Create {
            tag,
            name,
            at,
            push,
        } => create(repo, *tag, name, at, *push),
        Request::CherryPick {
            commits,
            onto,
            push,
        } => cherry_pick(repo, commits, onto, *push),
    }
}

// ---------------------------------------------------------------------------------------------
// Reading the repo

/// The commit (or tag object) `name` points at, or None when it does not exist.
pub fn rev(repo: &Path, name: &str) -> Result<Option<String>, GitError> {
    if name.starts_with('-') {
        return Ok(None);
    }
    let command = git(["rev-parse", "--verify", "--quiet", name]).cwd(repo);
    let describe = command.describe();
    let out = command.output()?;
    match out.status.code() {
        Some(0) => Ok(Some(
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
        )),
        Some(1) => Ok(None),
        code => Err(GitError::Failed {
            command: describe,
            code,
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }),
    }
}

pub fn is_ancestor(repo: &Path, ancestor: &str, descendant: &str) -> Result<bool, GitError> {
    let command = git(["merge-base", "--is-ancestor", ancestor, descendant]).cwd(repo);
    let describe = command.describe();
    let out = command.output()?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        code => Err(GitError::Failed {
            command: describe,
            code,
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }),
    }
}

/// Commits `to` has that `from` does not.
pub(super) fn count(repo: &Path, from: &str, to: &str) -> Result<u32, GitError> {
    count_with(repo, &[to, &format!("^{from}")], false)
}

pub(super) fn count_with(repo: &Path, revs: &[&str], merges: bool) -> Result<u32, GitError> {
    let mut args = vec!["rev-list", "--count"];
    if merges {
        args.push("--merges");
    }
    args.push("--end-of-options");
    args.extend_from_slice(revs);
    let command = git(args).cwd(repo);
    let describe = command.describe();
    let text = command.text()?;
    text.trim().parse().map_err(|_| GitError::Output {
        command: describe,
        message: format!("expected a count, got {text:?}"),
    })
}

/// Commits `oid` reaches that no origin branch does.
pub fn on_no_origin_branch(repo: &Path, oid: &str) -> Result<u32, GitError> {
    // A full commit id from rev-parse, so it cannot be read as an option.
    let command = git(["rev-list", "--count", oid, "--not", "--remotes=origin"]).cwd(repo);
    let describe = command.describe();
    let text = command.text()?;
    text.trim().parse().map_err(|_| GitError::Output {
        command: describe,
        message: format!("expected a count, got {text:?}"),
    })
}

/// "Alice", "Alice and Bob", "Alice, Bob and 3 others": who wrote `to` but not `from`.
fn authors(repo: &Path, from: &str, to: &str) -> Result<String, GitError> {
    let text = git([
        "log",
        "--format=%aN",
        "--max-count=500",
        "--end-of-options",
        to,
        &format!("^{from}"),
    ])
    .cwd(repo)
    .text()?;
    let mut names: Vec<&str> = Vec::new();
    for name in text.lines() {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(match names.len() {
        0 => String::new(),
        1 => names[0].to_string(),
        2 => format!("{} and {}", names[0], names[1]),
        n => format!("{}, {} and {} others", names[0], names[1], n - 2),
    })
}

/// The first of dev, main, master that origin has.
pub fn trunk(repo: &Path) -> Result<Option<(String, String)>, GitError> {
    for t in TRUNKS {
        if let Some(oid) = rev(repo, &format!("refs/remotes/origin/{t}"))? {
            return Ok(Some((t.to_string(), oid)));
        }
    }
    Ok(None)
}

pub(super) fn short(oid: &str) -> &str {
    &oid[..8.min(oid.len())]
}

/// Where to look at a commit's CI: each check that has not passed and has a page of its own
/// (a pipeline, a run), then the commit's page on GitHub, which lists them all.
fn ci_links(found: &Ci, commit: Option<String>, tip: &str) -> Vec<Link> {
    let mut links: Vec<Link> = found
        .checks
        .iter()
        .filter(|c| c.state != CiState::Success)
        .filter_map(|c| {
            Some(Link {
                label: c.name.clone(),
                url: c.url.clone()?,
                ci: Some(c.state),
                log: Some(LogRef {
                    oid: tip.to_string(),
                    check: c.clone(),
                }),
            })
        })
        .collect();
    if let Some(url) = commit {
        links.push(Link {
            label: format!("{} on GitHub", short(tip)),
            url,
            ci: None,
            log: None,
        });
    }
    links
}

pub(super) fn plural(n: u32, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// Whether this git can replay without a checkout, and whether it needs `--ref-action=print`
/// to print the ref updates instead of making them itself (git 2.52 and newer).
fn replay_support() -> Option<bool> {
    static SUPPORT: OnceLock<Option<bool>> = OnceLock::new();
    *SUPPORT.get_or_init(|| {
        if !git::info().ok()?.replay_supported {
            return None;
        }
        let out = git(["replay", "-h"]).output().ok()?;
        let help = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Some(help.contains("--ref-action"))
    })
}

fn has_origin(repo: &Path) -> Result<bool, GitError> {
    Ok(git(["remote"])
        .cwd(repo)
        .text()?
        .lines()
        .any(|l| l.trim() == "origin"))
}

// ---------------------------------------------------------------------------------------------
// The team's commit rules

/// The types a subject may start with: `type(scope): text`.
const COMMIT_TYPES: [&str; 11] = [
    "feat", "fix", "docs", "style", "refactor", "perf", "test", "build", "ci", "chore", "revert",
];
/// The trunk's newest non-merge commits read to tell whether the repo writes `time:` lines.
const TIME_SAMPLE: usize = 200;
/// The share of them with a `time:` line from which the repo counts as writing them.
const TIME_SHARE: f64 = 0.3;
/// A finalize's own commits read for the rules; past them the rest is not looked at.
const RULES_MAX: usize = 500;
/// Commits named in a rule's warning.
const NAMED: usize = 5;

/// Whether a subject is `type(scope): text`: a known type, an optional scope in parentheses, an
/// optional `!`, then a colon, a space and some text.
fn conventional(subject: &str) -> bool {
    let Some((head, text)) = subject.split_once(':') else {
        return false;
    };
    if !text.starts_with(' ') || text.trim().is_empty() {
        return false;
    }
    let head = head.strip_suffix('!').unwrap_or(head);
    let kind = match head.split_once('(') {
        None => head,
        Some((kind, scope)) => match scope.strip_suffix(')') {
            Some(scope) if !scope.is_empty() && !scope.contains(['(', ')']) => kind,
            _ => return false,
        },
    };
    COMMIT_TYPES.contains(&kind)
}

/// A commit for a rule's warning: its short id and subject.
struct Own {
    oid: String,
    subject: String,
    timed: bool,
    /// Its committer is not its author (by name or email, as stored): JetBrains marks the
    /// author with `*`, GitHub says "authored by … committed by …".
    starred: bool,
}

/// The first few (id, subject) as a1b2c3d4 "wip", then "and 3 more".
pub(super) fn named<'a>(commits: impl ExactSizeIterator<Item = (&'a str, &'a str)>) -> String {
    let total = commits.len();
    let shown: Vec<String> = commits
        .take(NAMED)
        .map(|(oid, subject)| format!("{} \"{subject}\"", short(oid)))
        .collect();
    let more = total.saturating_sub(NAMED);
    if more > 0 {
        format!("{} and {more} more", shown.join(", "))
    } else {
        shown.join(", ")
    }
}

/// Non-merge commits of `tip` that `base` lacks (at most `max`), newest first, each with
/// whether its message has a `time:` line.
fn own_commits(repo: &Path, base: &str, tip: &str, max: usize) -> Result<Vec<Own>, GitError> {
    let max = format!("--max-count={max}");
    let mut args = vec![
        "log",
        "--no-merges",
        &max,
        "--format=%H%x00%s%x00%an%x00%ae%x00%cn%x00%ce%x00%B%x01",
        "--end-of-options",
        tip,
    ];
    let not = format!("^{base}");
    if !base.is_empty() {
        args.push(&not);
    }
    let text = git(args).cwd(repo).text()?;
    Ok(text
        .split('\x01')
        .filter_map(|record| {
            let mut fields = record.trim_start_matches('\n').splitn(7, '\0');
            let oid = fields.next()?.trim();
            if oid.is_empty() {
                return None;
            }
            let subject = fields.next().unwrap_or_default().to_string();
            let mut next = || fields.next().unwrap_or_default();
            let (an, ae, cn, ce) = (next(), next(), next(), next());
            let starred = an != cn || !ae.eq_ignore_ascii_case(ce);
            let timed = !spent::values(next()).is_empty();
            Some(Own {
                oid: oid.to_string(),
                subject,
                timed,
                starred,
            })
        })
        .collect())
}

/// The team's commit rules over what a finalize brings onto the trunk, as warnings that never
/// block: subjects that are not `type(scope): text`, and, in a repo whose trunk writes them,
/// commits with no `time:` line.
fn rules_warnings(
    d: &mut Draft,
    repo: &Path,
    trunk: &str,
    dev: &str,
    tip: &str,
) -> Result<(), GitError> {
    let own = own_commits(repo, dev, tip, RULES_MAX)?;
    if own.is_empty() {
        return Ok(());
    }
    let total = own.len();
    let of = |n: usize| format!("{n} of {}", plural(total as u32, "commit", "commits"));
    let untyped: Vec<&Own> = own.iter().filter(|c| !conventional(&c.subject)).collect();
    let pairs =
        |commits: &[&Own]| named(commits.iter().map(|c| (c.oid.as_str(), c.subject.as_str())));
    if !untyped.is_empty() {
        d.warnings.push(format!(
            "{} {} not start with type(scope): {}.",
            of(untyped.len()),
            if untyped.len() == 1 { "does" } else { "do" },
            pairs(&untyped)
        ));
    }
    let starred: Vec<&Own> = own.iter().filter(|c| c.starred).collect();
    if !starred.is_empty() {
        d.warnings.push(format!(
            "{} {} a committer other than {} author (JetBrains marks {} with *): {}.",
            of(starred.len()),
            if starred.len() == 1 { "has" } else { "have" },
            if starred.len() == 1 { "its" } else { "their" },
            if starred.len() == 1 { "it" } else { "them" },
            pairs(&starred)
        ));
    }
    let trunk_commits = own_commits(repo, "", dev, TIME_SAMPLE)?;
    let timed = trunk_commits.iter().filter(|c| c.timed).count();
    let share = timed as f64 / trunk_commits.len().max(1) as f64;
    if share >= TIME_SHARE {
        let untimed: Vec<&Own> = own.iter().filter(|c| !c.timed).collect();
        if !untimed.is_empty() {
            d.warnings.push(format!(
                "{} {} no time: line, which {}% of origin/{trunk}'s last {} have: {}.",
                of(untimed.len()),
                if untimed.len() == 1 { "has" } else { "have" },
                (share * 100.0).round(),
                plural(trunk_commits.len() as u32, "commit", "commits"),
                pairs(&untimed)
            ));
        }
    }
    Ok(())
}

/// Whether `tip` merges into origin's trunk: a fact when it does, a warning naming the files
/// when it does not. `after` follows a clean answer.
fn merge_fact(d: &mut Draft, repo: &Path, trunk: &str, dev: &str, tip: &str, after: &str) {
    match merge::check(repo, dev, tip) {
        Ok(found) if found.clean => d
            .facts
            .push(format!("{}{after}", merge::describe(trunk, &found))),
        Ok(found) => d.warnings.push(merge::describe(trunk, &found)),
        Err(e) => d.facts.push(format!(
            "Whether it merges cleanly with origin/{trunk} is unknown: {e}"
        )),
    }
}

/// A prompt for a Claude session to do what refrail will not.
pub(super) fn handoff(place: &str, branch: &str, trunk: &str, why: &str) -> String {
    format!(
        "In {place}, rebase the branch {branch} onto origin/{trunk}. refrail could not do it: {why}. \
         Run `git fetch origin` and `git rebase origin/{trunk}`, resolve any conflicts keeping each commit's intent, \
         run the tests, then push with `git push --force-with-lease`. Leave other branches alone."
    )
}

// ---------------------------------------------------------------------------------------------
// Cherry-pick

/// Commits picked at once, at most.
const PICK_MAX: usize = 100;

/// A picked commit: its id, its parents and its subject.
struct Picked {
    oid: String,
    parents: Vec<String>,
    subject: String,
}

/// The commits as git reads them, in the order given.
fn read_picked(repo: &Path, commits: &[&str]) -> Result<Vec<Picked>, GitError> {
    let mut args = vec![
        "log",
        "--no-walk=unsorted",
        "--format=%H%x00%P%x00%s",
        "--end-of-options",
    ];
    args.extend(commits.iter().copied());
    let text = git(args).cwd(repo).text()?;
    Ok(text
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\0');
            let oid = fields.next()?.trim();
            if oid.is_empty() {
                return None;
            }
            Some(Picked {
                oid: oid.to_string(),
                parents: fields
                    .next()
                    .unwrap_or_default()
                    .split_whitespace()
                    .map(String::from)
                    .collect(),
                subject: fields.next().unwrap_or_default().to_string(),
            })
        })
        .collect())
}

/// The picked commits oldest first, when they are one run, each the parent of the next; None
/// when there is a gap or a fork. Every commit has one parent here.
fn run_order(picked: Vec<Picked>) -> Option<Vec<Picked>> {
    let index: HashMap<&str, usize> = picked
        .iter()
        .enumerate()
        .map(|(i, p)| (p.oid.as_str(), i))
        .collect();
    let mut child: HashMap<usize, usize> = HashMap::new();
    let mut oldest = Vec::new();
    for (i, p) in picked.iter().enumerate() {
        match index.get(p.parents[0].as_str()) {
            // Two picked commits on one parent: a fork, not a run.
            Some(&parent) => {
                if child.insert(parent, i).is_some() {
                    return None;
                }
            }
            None => oldest.push(i),
        }
    }
    if oldest.len() != 1 {
        return None;
    }
    let mut at = oldest[0];
    let mut order = vec![at];
    while let Some(&next) = child.get(&at) {
        order.push(next);
        at = next;
    }
    if order.len() != picked.len() {
        return None;
    }
    let mut slots: Vec<Option<Picked>> = picked.into_iter().map(Some).collect();
    Some(order.into_iter().filter_map(|i| slots[i].take()).collect())
}

/// Commits of `base..to` whose change `onto` already has under another id (`git cherry`, by
/// patch id).
pub(super) fn same_change(
    repo: &Path,
    onto: &str,
    base: &str,
    to: &str,
) -> Result<Vec<String>, GitError> {
    let text = git(["cherry", onto, to, base]).cwd(repo).text()?;
    Ok(text
        .lines()
        .filter_map(|l| l.strip_prefix("- "))
        .map(|oid| oid.trim().to_string())
        .collect())
}

/// A prompt for a Claude session to cherry-pick onto a branch checked out in `place`.
fn pick_handoff(place: &str, onto: &str, run: &[Picked], push: bool) -> String {
    let (what, command) = match run {
        [one] => (
            format!("the commit {}", short(&one.oid)),
            format!("git cherry-pick {}", one.oid),
        ),
        _ => (
            format!(
                "the {} commits from {} to {}",
                run.len(),
                short(&run[0].oid),
                short(&run[run.len() - 1].oid)
            ),
            format!(
                "git cherry-pick {}..{}",
                run[0].parents[0],
                run[run.len() - 1].oid
            ),
        ),
    };
    let push = if push {
        format!(", then push it with `git push origin {onto}`")
    } else {
        String::new()
    };
    format!(
        "In {place}, cherry-pick {what} onto the branch {onto}, which is checked out there. refrail could not do it: \
         it never moves a checked-out branch. Run `{command}`, resolve any conflicts keeping each commit's intent, \
         and run the tests{push}. Leave other branches alone."
    )
}

// ---------------------------------------------------------------------------------------------
// The operations

fn finalize(
    repo: &Path,
    branch: &str,
    ignore_ci: bool,
    ci: &dyn CiSource,
) -> Result<Draft, GitError> {
    let mut d = Draft::new(format!("Finalize {branch}"), "Finalize");
    let Some((trunk, dev)) = trunk(repo)? else {
        return Ok(d.block("origin has no dev, main or master to finalize into."));
    };
    d.title = format!("Finalize {branch} into origin/{trunk}");
    d.verb = format!("Push to origin/{trunk}");
    if TRUNKS.contains(&branch) {
        return Ok(d.block(format!(
            "{branch} is a trunk branch, not a branch to finalize."
        )));
    }
    let remote_ref = format!("refs/remotes/origin/{branch}");
    let Some(tip) = rev(repo, &remote_ref)? else {
        return Ok(d.block(format!(
            "origin/{branch} does not exist: push the branch, or fetch if it was pushed elsewhere."
        )));
    };
    let trunk_ref = format!("refs/remotes/origin/{trunk}");
    let mut delete = vec![remote_ref.clone()];
    if rev(repo, &format!("refs/heads/{branch}"))?.is_some() {
        delete.push(format!("refs/heads/{branch}"));
    }
    let follow_up = FollowUp {
        label: format!("Delete {branch}"),
        request: Request::Delete { refs: delete },
    };
    let ahead = count(repo, &dev, &tip)?;
    if ahead == 0 {
        d.follow_up = Some(follow_up);
        return Ok(d.block(format!(
            "origin/{trunk} already contains origin/{branch}: there is nothing to finalize."
        )));
    }
    let behind = count(repo, &tip, &dev)?;
    let by = authors(repo, &dev, &tip)?;
    rules_warnings(&mut d, repo, &trunk, &dev, &tip)?;
    if behind > 0 {
        d.facts.push(format!(
            "origin/{branch} has {} by {by} that origin/{trunk} does not.",
            plural(ahead, "commit", "commits")
        ));
    } else {
        d.facts.push(format!(
            "{} by {by} {} on origin/{trunk}, which moves from {} to {}.",
            plural(ahead, "commit", "commits"),
            if ahead == 1 { "lands" } else { "land" },
            short(&dev),
            short(&tip)
        ));
    }
    if behind > 0 {
        merge_fact(&mut d, repo, &trunk, &dev, &tip, "");
        d.rebase = Some(super::RebaseOffer {
            branch: branch.to_string(),
            trunk: trunk.clone(),
            others: super::rewrite::others(repo, &dev, &tip)?,
        });
        let message = format!(
            "{branch} cannot be finalized yet: it is {} behind origin/{trunk}. Please rebase it onto origin/{trunk} \
             (git fetch origin && git rebase origin/{trunk}), push it with --force-with-lease, and ask again.",
            plural(behind, "commit", "commits")
        );
        return Ok(d.block_with(format!("Behind {trunk} by {behind}"), message));
    }
    // The CI gate: the tip's checks, asked again now (a failed one may have been re-run).
    match ci.ci(repo, std::slice::from_ref(&tip), true) {
        None => {}
        Some(Err(why)) => d.warnings.push(format!("CI was not checked: {why}.")),
        Some(Ok(found)) => match found.get(&tip).cloned().flatten() {
            None => d
                .facts
                .push(format!("No CI checks ran on {}.", short(&tip))),
            Some(c) if c.state == CiState::Success => {
                d.facts.push(format!(
                    "CI passed on {}: {}.",
                    short(&tip),
                    plural(c.total, "check", "checks")
                ));
                d.links = ci_links(&c, ci.commit_url(repo, &tip), &tip);
            }
            Some(c) => {
                d.links = ci_links(&c, ci.commit_url(repo, &tip), &tip);
                let names = c.named(c.state);
                let names = if names.is_empty() {
                    String::new()
                } else {
                    format!(": {}", names.join(", "))
                };
                let (what, next) = match c.state {
                    CiState::Failure => (
                        "failed",
                        "Please look at the checks, push a fix, and ask again.",
                    ),
                    CiState::Waiting => (
                        "is waiting for approval",
                        "Please approve the pipeline (or ask someone who can), and ask again.",
                    ),
                    _ => (
                        "is still running",
                        "Please wait for the checks to finish, and ask again.",
                    ),
                };
                if ignore_ci {
                    d.warnings.push(format!(
                        "CI {what} on {}{names}. You chose to finalize anyway.",
                        short(&tip)
                    ));
                } else {
                    d.follow_up = Some(FollowUp {
                        label: "Finalize anyway".into(),
                        request: Request::Finalize {
                            branch: branch.to_string(),
                            ignore_ci: true,
                        },
                    });
                    let message = format!(
                        "{branch} cannot be finalized yet: CI {what} on {}{names}. {next}",
                        short(&tip)
                    );
                    let reason = format!("CI {what}{names}");
                    return Ok(d.block_with(reason, message));
                }
            }
        },
    }
    d.facts.push(format!(
        "GitHub marks the branch's pull request as merged once {trunk} contains its head."
    ));
    let target = format!("{tip}:refs/heads/{trunk}");
    d.steps = vec![
        Step::git(
            "Fetch, so the checks below see origin as it is now",
            &["fetch", "--prune", "origin"],
            true,
        ),
        Step::check(
            format!(
                "Nobody pushed to origin/{branch} since this plan (still {})",
                short(&tip)
            ),
            Check::RefsAre(vec![(remote_ref, Some(tip.clone()))]),
        ),
        Step::check(
            format!("origin/{trunk} is still behind the tip, so the push is a fast-forward"),
            Check::Ancestor {
                ancestor: trunk_ref,
                descendant: tip.clone(),
                otherwise: format!(
                    "origin/{trunk} moved since the plan and {branch} is behind it now: rebase the branch, then finalize again."
                ),
            },
        ),
        Step::git(
            format!(
                "Fast-forward {trunk} on origin to {}; git refuses a push that is not a fast-forward",
                short(&tip)
            ),
            &["push", "origin", &target],
            true,
        ),
    ];
    d.follow_up = Some(follow_up);
    Ok(d)
}

fn rebase(repo: &Path, branch: &str) -> Result<Draft, GitError> {
    let mut d = Draft::new(format!("Rebase {branch}"), "Rebase and push");
    d.destructive = true;
    let Some(print_flag) = replay_support() else {
        return Ok(
            d.block("Rebasing without a checkout uses git replay, which needs git 2.44 or newer.")
        );
    };
    let Some((trunk, dev)) = trunk(repo)? else {
        return Ok(d.block("origin has no dev, main or master to rebase onto."));
    };
    d.title = format!("Rebase {branch} onto origin/{trunk}");
    if TRUNKS.contains(&branch) {
        return Ok(d.block(format!("{branch} is a trunk branch.")));
    }
    let local_ref = format!("refs/heads/{branch}");
    let Some(old) = rev(repo, &local_ref)? else {
        return Ok(d.block(format!("There is no local branch {branch}.")));
    };
    if let Some(path) = checked_out(repo)?.get(&local_ref) {
        let why = "the branch is checked out there, and refrail never moves a checked-out branch";
        return Ok(d.block_handoff(
            format!("{branch} is checked out in {path}"),
            handoff(path, branch, &trunk, why),
            path.clone(),
        ));
    }
    let own = count(repo, &dev, &old)?;
    let behind = count(repo, &old, &dev)?;
    if own == 0 {
        return Ok(d.block(format!(
            "{branch} has no commits of its own on top of origin/{trunk}: Sync local branches fast-forwards it."
        )));
    }
    if behind == 0 {
        return Ok(d.block(format!("{branch} is already on top of origin/{trunk}.")));
    }
    let merges = count_with(repo, &[&old, &format!("^{dev}")], true)?;
    if merges > 0 {
        let why = format!(
            "it has {}, which git replay does not replay",
            plural(merges, "merge commit", "merge commits")
        );
        return Ok(d.block_handoff(
            format!(
                "{branch} has {}",
                plural(merges, "merge commit", "merge commits")
            ),
            handoff(&repo.display().to_string(), branch, &trunk, &why),
            repo.display().to_string(),
        ));
    }
    d.facts.push(format!(
        "{} of {branch} {} replayed onto origin/{trunk} ({}); {branch} is {} behind it now.",
        plural(own, "commit", "commits"),
        if own == 1 { "is" } else { "are" },
        short(&dev),
        plural(behind, "commit", "commits")
    ));
    merge_fact(
        &mut d,
        repo,
        &trunk,
        &dev,
        &old,
        " A replayed commit can still conflict on its own; the replay then stops and no ref moves.",
    );
    d.facts.push(
        "No working tree is touched: git replay writes the new commits and only the branch ref moves."
            .into(),
    );
    let remote_ref = format!("refs/remotes/origin/{branch}");
    let remote = rev(repo, &remote_ref)?;
    let mut expect = vec![(local_ref.clone(), Some(old.clone()))];
    if let Some(remote) = &remote {
        if remote != &old {
            if !is_ancestor(repo, remote, &old)? {
                return Ok(d.block(format!(
                    "origin/{branch} has commits your local {branch} does not (someone pushed to it): bring them in first."
                )));
            }
            d.warnings.push(format!(
                "Local {branch} has {} not on origin yet; they are rebased and pushed too.",
                plural(count(repo, remote, &old)?, "commit", "commits")
            ));
        }
        expect.push((remote_ref, Some(remote.clone())));
    } else {
        d.facts
            .push(format!("origin has no {branch}, so nothing is pushed."));
    }
    let mut args = Vec::new();
    if print_flag {
        args.push("--ref-action=print".to_string());
    }
    args.extend([
        "--onto".to_string(),
        dev.clone(),
        format!("{dev}..{local_ref}"),
    ]);
    d.steps = vec![
        Step::check(
            format!("{branch} is not checked out in any worktree"),
            Check::NotCheckedOut(vec![local_ref.clone()]),
        ),
        Step::check(
            format!("{branch} has not moved since this plan"),
            Check::RefsAre(expect),
        ),
        Step::replay(
            format!(
                "Replay the commits onto origin/{trunk}; update-ref moves {branch} only if it is still {}",
                short(&old)
            ),
            args,
        ),
    ];
    if let Some(remote) = remote {
        let lease = format!("--force-with-lease={local_ref}:{remote}");
        let refspec = format!("{local_ref}:{local_ref}");
        d.steps.push(Step::git(
            format!(
                "Push the rewritten branch; the lease refuses it if origin/{branch} is no longer {}",
                short(&remote)
            ),
            &["push", &lease, "origin", &refspec],
            true,
        ));
    }
    Ok(d)
}

fn cherry_pick(repo: &Path, commits: &[String], onto: &str, push: bool) -> Result<Draft, GitError> {
    let verb = if push {
        "Cherry-pick and push"
    } else {
        "Cherry-pick"
    };
    let mut d = Draft::new("Cherry-pick", verb);
    let Some(print_flag) = replay_support() else {
        return Ok(d.block(
            "Cherry-picking without a checkout uses git replay, which needs git 2.44 or newer.",
        ));
    };
    let mut unique: Vec<&str> = Vec::new();
    for c in commits {
        if !unique.contains(&c.as_str()) {
            unique.push(c);
        }
    }
    if unique.is_empty() {
        return Ok(d.block("Pick a commit first."));
    }
    if unique.len() > PICK_MAX {
        return Ok(d.block(format!("At most {PICK_MAX} commits are picked at once.")));
    }
    if let Some(bad) = unique.iter().find(|c| c.is_empty() || c.starts_with('-')) {
        return Ok(d.block(format!("{bad:?} is not a commit.")));
    }
    let picked = match read_picked(repo, &unique) {
        Ok(picked) => picked,
        Err(e) => return Ok(d.block(format!("The picked commits cannot be read: {e}"))),
    };
    if let Some(m) = picked.iter().find(|p| p.parents.len() > 1) {
        return Ok(d.block(format!(
            "{} \"{}\" is a merge commit, which git replay does not replay.",
            short(&m.oid),
            m.subject
        )));
    }
    if let Some(r) = picked.iter().find(|p| p.parents.is_empty()) {
        return Ok(d.block(format!(
            "{} \"{}\" is the first commit of the history: it has no parent to copy it from.",
            short(&r.oid),
            r.subject
        )));
    }
    let Some(run) = run_order(picked) else {
        return Ok(d.block(
            "The picked commits are not one run, each the parent of the next: pick one run at a time.",
        ));
    };
    let n = run.len();
    let (oldest, newest) = (&run[0], &run[n - 1]);
    let base = oldest.parents[0].clone();
    let what = if n == 1 {
        format!("{} \"{}\"", short(&oldest.oid), oldest.subject)
    } else {
        format!("{n} commits")
    };
    d.title = format!("Cherry-pick {what}");
    if onto.is_empty() {
        return Ok(d.block("Choose a local branch to copy onto."));
    }
    d.title = format!("Cherry-pick {what} onto {onto}");
    if TRUNKS.contains(&onto) {
        return Ok(d.block(format!(
            "{onto} is a trunk branch: refrail moves a trunk only by finalizing a branch into origin's."
        )));
    }
    let onto_ref = format!("refs/heads/{onto}");
    let Some(tip) = rev(repo, &onto_ref)? else {
        return Ok(d.block(format!("There is no local branch {onto}.")));
    };
    if let Some(path) = checked_out(repo)?.get(&onto_ref) {
        return Ok(d.block_handoff(
            format!("{onto} is checked out in {path}"),
            pick_handoff(path, onto, &run, push),
            path.clone(),
        ));
    }
    // The commits the branch has already are the run's oldest ones.
    let mut there = 0;
    for p in &run {
        if !is_ancestor(repo, &p.oid, &tip)? {
            break;
        }
        there += 1;
    }
    let pairs =
        |commits: &[&Picked]| named(commits.iter().map(|p| (p.oid.as_str(), p.subject.as_str())));
    if there == n {
        return Ok(d.block(format!(
            "{onto} already has {}.",
            if n == 1 {
                "this commit"
            } else {
                "these commits"
            }
        )));
    }
    if there > 0 {
        let had: Vec<&Picked> = run[..there].iter().collect();
        return Ok(d.block(format!(
            "{onto} already has {}: pick the commits after {}.",
            pairs(&had),
            short(&run[there - 1].oid)
        )));
    }
    let same = same_change(repo, &tip, &base, &newest.oid)?;
    let dropped: Vec<&Picked> = run.iter().filter(|p| same.contains(&p.oid)).collect();
    if dropped.len() == n {
        return Ok(d.block(format!(
            "{onto} already has the change of {} under another id: there is nothing to copy.",
            if n == 1 {
                "this commit"
            } else {
                "each of these commits"
            }
        )));
    }
    if n == 1 {
        d.facts.push(format!(
            "{what} is copied onto {onto} (now {}).",
            short(&tip)
        ));
    } else {
        let all: Vec<&Picked> = run.iter().collect();
        d.facts.push(format!(
            "{n} commits are copied onto {onto} (now {}), oldest first: {}.",
            short(&tip),
            pairs(&all)
        ));
    }
    if !dropped.is_empty() {
        let k = dropped.len();
        d.warnings.push(format!(
            "{k} of {n} commits {} already on {onto} under another id with the same change: {}. git replay leaves {} out.",
            if k == 1 { "is" } else { "are" },
            pairs(&dropped),
            if k == 1 { "it" } else { "them" }
        ));
    }
    match merge::pick(repo, &tip, &base, &newest.oid) {
        Ok(found) if found.clean => d.facts.push(if n == 1 {
            format!("It applies cleanly to {onto}.")
        } else {
            format!(
                "Together they apply cleanly to {onto}; one of them can still conflict on its own, and the replay then stops with no ref moved."
            )
        }),
        Ok(found) => d.warnings.push(format!(
            "{} with {onto} in {}: {}. The replay stops at the conflict, and no ref moves.",
            if n == 1 { "It conflicts" } else { "Together they conflict" },
            plural(found.conflicts.len() as u32, "file", "files"),
            merge::listed(&found.conflicts)
        )),
        Err(e) => d.facts.push(format!(
            "Whether it applies cleanly to {onto} is unknown: {e}"
        )),
    }
    d.facts.push(format!(
        "No working tree is touched: git replay writes the new commits and only {onto} moves."
    ));
    if push {
        if !has_origin(repo)? {
            return Ok(d.block("This repo has no origin to push to: leave Push unticked."));
        }
        let remote = rev(repo, &format!("refs/remotes/origin/{onto}"))?;
        match remote {
            Some(remote) if !is_ancestor(repo, &remote, &tip)? => {
                return Ok(d.block(format!(
                    "origin/{onto} has commits your local {onto} does not: bring them in first, or leave Push unticked."
                )));
            }
            Some(remote) if remote != tip => d.facts.push(format!(
                "Local {onto} has {} not on origin yet; they are pushed too.",
                plural(count(repo, &remote, &tip)?, "commit", "commits")
            )),
            Some(_) => {}
            None => d
                .facts
                .push(format!("origin has no {onto}; the push creates it.")),
        }
    }
    let mut args = Vec::new();
    if print_flag {
        args.push("--ref-action=print".to_string());
    }
    args.extend([
        "--advance".to_string(),
        onto_ref.clone(),
        format!("{base}..{}", newest.oid),
    ]);
    d.steps = vec![
        Step::check(
            format!("{onto} is not checked out in any worktree"),
            Check::NotCheckedOut(vec![onto_ref.clone()]),
        ),
        Step::check(
            format!("{onto} has not moved since this plan"),
            Check::RefsAre(vec![(onto_ref.clone(), Some(tip.clone()))]),
        ),
        Step::replay(
            format!(
                "Copy the commits onto {onto}; update-ref moves {onto} only if it is still {}",
                short(&tip)
            ),
            args,
        ),
    ];
    if push {
        let refspec = format!("{onto_ref}:{onto_ref}");
        d.steps.push(Step::git(
            format!("Push {onto}; origin takes it only as a fast-forward"),
            &["push", "origin", &refspec],
            true,
        ));
    }
    Ok(d)
}

fn sync(repo: &Path) -> Result<Draft, GitError> {
    let mut d = Draft::new("Sync local branches with origin", "Fast-forward");
    let text = git([
        "for-each-ref",
        "--format=%(refname)%00%(objectname)%00%(upstream)",
        "refs/heads/",
    ])
    .cwd(repo)
    .text()?;
    let worktrees = checked_out(repo)?;
    let (mut moving, mut skipped) = (Vec::new(), Vec::new());
    let mut refspecs = Vec::new();
    let mut guarded = Vec::new();
    let mut expect = Vec::new();
    let mut current = 0;
    for line in text.lines() {
        let mut parts = line.split('\0');
        let (Some(full), Some(oid), Some(upstream)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let name = full.trim_start_matches("refs/heads/");
        let Some(up) = upstream.strip_prefix("refs/remotes/origin/") else {
            continue;
        };
        let Some(remote) = rev(repo, upstream)? else {
            skipped.push(format!("{name}: origin/{up} is gone"));
            continue;
        };
        if remote == oid {
            current += 1;
            continue;
        }
        let ahead = count(repo, &remote, oid)?;
        let behind = count(repo, oid, &remote)?;
        if behind == 0 {
            skipped.push(format!("{name}: ahead by {ahead}, nothing to bring in"));
        } else if ahead > 0 {
            skipped.push(format!(
                "{name}: ahead by {ahead} and behind by {behind}; skipped"
            ));
        } else if let Some(path) = worktrees.get(full) {
            skipped.push(format!(
                "{name}: behind by {behind}, but checked out in {path}; skipped"
            ));
        } else {
            moving.push(format!(
                "{name}: fast-forward by {behind} to origin/{up} ({})",
                short(&remote)
            ));
            refspecs.push(format!("refs/heads/{up}:{full}"));
            guarded.push(full.to_string());
            expect.push((full.to_string(), Some(oid.to_string())));
        }
    }
    d.facts.extend(moving);
    d.facts.extend(skipped);
    if current > 0 {
        d.facts.push(format!(
            "{} up to date",
            plural(current, "more branch", "more branches")
        ));
    }
    if refspecs.is_empty() {
        return Ok(
            d.block("No local branch is only behind its origin branch: nothing to fast-forward.")
        );
    }
    let mut fetch = vec!["fetch", "origin"];
    fetch.extend(refspecs.iter().map(String::as_str));
    d.steps = vec![
        Step::check(
            "None of them is checked out in a worktree",
            Check::NotCheckedOut(guarded),
        ),
        Step::check("None of them moved since this plan", Check::RefsAre(expect)),
        Step::git(
            "Fast-forward them from origin; git refuses anything that is not a fast-forward",
            &fetch,
            true,
        ),
    ];
    Ok(d)
}

fn delete(repo: &Path, refs: &[String]) -> Result<Draft, GitError> {
    let mut d = Draft::new("Delete branches", "Delete");
    d.destructive = true;
    let trunk = trunk(repo)?;
    let worktrees = checked_out(repo)?;
    let (mut local, mut tags, mut remote) = (Vec::new(), Vec::new(), Vec::new());
    let mut expect = Vec::new();
    for full in refs {
        if full.starts_with('-') || full.contains(char::is_whitespace) {
            continue;
        }
        if let Some(name) = full.strip_prefix("refs/heads/") {
            if TRUNKS.contains(&name) {
                d.facts
                    .push(format!("{name}: a trunk branch, never deleted here"));
                continue;
            }
            let Some(oid) = rev(repo, full)? else {
                d.facts.push(format!("{name}: already gone"));
                continue;
            };
            if let Some(path) = worktrees.get(full) {
                d.facts
                    .push(format!("{name}: checked out in {path}, so it stays"));
                continue;
            }
            let unique = on_no_origin_branch(repo, &oid)?;
            if unique > 0 {
                d.warnings.push(format!(
                    "{name} has {} on no origin branch; deleting it loses them (git keeps them unreachable until it cleans up).",
                    plural(unique, "commit", "commits")
                ));
            }
            d.facts
                .push(format!("Local branch {name} ({})", short(&oid)));
            local.push(name.to_string());
            expect.push((full.clone(), Some(oid)));
        } else if let Some(name) = full.strip_prefix("refs/remotes/origin/") {
            if TRUNKS.contains(&name) || name == "HEAD" {
                d.facts.push(format!("origin/{name}: never deleted here"));
                continue;
            }
            let Some(oid) = rev(repo, full)? else {
                d.facts.push(format!("origin/{name}: already gone"));
                continue;
            };
            if let Some((t, dev)) = &trunk {
                let unmerged = count(repo, dev, &oid)?;
                if unmerged > 0 {
                    d.warnings.push(format!(
                        "origin/{name} has {} not on origin/{t}.",
                        plural(unmerged, "commit", "commits")
                    ));
                }
            }
            d.facts
                .push(format!("origin/{name} ({}) on origin", short(&oid)));
            remote.push((name.to_string(), oid.clone()));
            expect.push((full.clone(), Some(oid)));
        } else if let Some(name) = full.strip_prefix("refs/tags/") {
            let Some(oid) = rev(repo, full)? else {
                d.facts.push(format!("tag {name}: already gone"));
                continue;
            };
            d.facts.push(format!("Tag {name}, here only"));
            tags.push(name.to_string());
            expect.push((full.clone(), Some(oid)));
        }
    }
    let total = local.len() + remote.len() + tags.len();
    d.title = match total {
        1 if !remote.is_empty() => format!("Delete origin/{}", remote[0].0),
        1 if !local.is_empty() => format!("Delete branch {}", local[0]),
        1 => format!("Delete tag {}", tags[0]),
        n => format!("Delete {n} refs"),
    };
    if total == 0 {
        return Ok(d.block("Nothing here can be deleted."));
    }
    if !local.is_empty() {
        d.steps.push(Step::check(
            "None of the local branches is checked out in a worktree",
            Check::NotCheckedOut(local.iter().map(|b| format!("refs/heads/{b}")).collect()),
        ));
    }
    d.steps.push(Step::check(
        "Nothing moved since this plan",
        Check::RefsAre(expect),
    ));
    if !remote.is_empty() {
        let mut args: Vec<String> = vec!["push".into()];
        args.extend(
            remote
                .iter()
                .map(|(b, oid)| format!("--force-with-lease=refs/heads/{b}:{oid}")),
        );
        args.push("origin".into());
        args.extend(remote.iter().map(|(b, _)| format!(":refs/heads/{b}")));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        d.steps.push(Step::git(
            "Delete them on origin; each lease refuses a branch someone pushed to since",
            &args,
            true,
        ));
    }
    if !local.is_empty() {
        let mut args = vec!["branch", "-D"];
        args.extend(local.iter().map(String::as_str));
        d.steps
            .push(Step::git("Delete the local branches", &args, false));
    }
    if !tags.is_empty() {
        let mut args = vec!["tag", "-d"];
        args.extend(tags.iter().map(String::as_str));
        d.steps.push(Step::git("Delete the tags", &args, false));
    }
    Ok(d)
}

fn cleanup(repo: &Path, selected: Option<&[String]>) -> Result<Draft, GitError> {
    let Some((trunk, dev)) = trunk(repo)? else {
        return Ok(Draft::new("Clean up merged branches", "Delete")
            .block("origin has no dev, main or master to compare with."));
    };
    let text = git([
        "for-each-ref",
        &format!("--merged={dev}"),
        "--format=%(refname)%00%(objectname)%00%(symref)%00%(committerdate:short)%00%(authorname)",
        "refs/heads/",
        "refs/remotes/origin/",
    ])
    .cwd(repo)
    .text()?;
    let worktrees = checked_out(repo)?;
    let mut choices = Vec::new();
    for line in text.lines() {
        let p: Vec<&str> = line.split('\0').collect();
        let [full, oid, symref, date, author] = p[..] else {
            continue;
        };
        if !symref.is_empty() {
            continue;
        }
        let (label, name) = if let Some(n) = full.strip_prefix("refs/heads/") {
            (format!("{n} (local)"), n)
        } else if let Some(n) = full.strip_prefix("refs/remotes/origin/") {
            (format!("origin/{n}"), n)
        } else {
            continue;
        };
        if TRUNKS.contains(&name) || name == "HEAD" {
            continue;
        }
        let disabled = worktrees
            .get(full)
            .map(|path| format!("checked out in {path}"));
        let fresh = oid == dev;
        let detail = if fresh {
            format!("points at origin/{trunk} itself: no commits of its own yet")
        } else {
            format!("merged; last commit {date} by {author}")
        };
        let checked = disabled.is_none()
            && match selected {
                Some(s) => s.iter().any(|x| x == full),
                None => !fresh,
            };
        choices.push(Choice {
            full: full.to_string(),
            label,
            detail,
            checked,
            disabled,
        });
    }
    if choices.is_empty() {
        return Ok(Draft::new(
            format!("Clean up branches merged into origin/{trunk}"),
            "Delete",
        )
        .block(format!("No branch is merged into origin/{trunk}.")));
    }
    let chosen: Vec<String> = choices
        .iter()
        .filter(|c| c.checked)
        .map(|c| c.full.clone())
        .collect();
    let mut d = if chosen.is_empty() {
        Draft::new("", "Delete").block("Choose the branches to delete.")
    } else {
        delete(repo, &chosen)?
    };
    d.title = format!("Clean up branches merged into origin/{trunk}");
    d.choices = choices;
    Ok(d)
}

/// Push a local branch to origin as it is: a new branch there, or a fast-forward of the one
/// there. Never forced; a branch origin has moved past is rebased first.
fn push(repo: &Path, branch: &str) -> Result<Draft, GitError> {
    let mut d = Draft::new(format!("Push {branch}"), "Push to origin");
    if !has_origin(repo)? {
        return Ok(d.block("There is no origin remote to push to."));
    }
    if TRUNKS.contains(&branch) {
        return Ok(d.block(format!(
            "{branch} is a trunk branch: Finalize moves origin's trunk, a branch at a time."
        )));
    }
    let Some(tip) = rev(repo, &format!("refs/heads/{branch}"))? else {
        return Ok(d.block(format!("There is no local branch {branch}.")));
    };
    d.title = format!("Push {branch} to origin");
    let subject = git(["log", "-1", "--format=%s", &tip]).cwd(repo).text()?;
    d.facts
        .push(format!("{branch} is at {} {}", short(&tip), subject.trim()));
    match rev(repo, &format!("refs/remotes/origin/{branch}"))? {
        Some(o) if o == tip => {
            return Ok(d.block(format!(
                "origin/{branch} is already at {}: there is nothing to push.",
                short(&tip)
            )));
        }
        Some(o) if !is_ancestor(repo, &o, &tip)? => {
            return Ok(d.block(format!(
                "origin/{branch} has commits {branch} does not, so a push would have to be forced. Rebase {branch} first, or fetch and look at what changed."
            )));
        }
        Some(o) => d.facts.push(format!(
            "origin/{branch} moves from {} to {}: {}, a fast-forward.",
            short(&o),
            short(&tip),
            plural(count(repo, &o, &tip)?, "commit", "commits")
        )),
        None => d
            .facts
            .push(format!("origin has no {branch} yet; the push creates it.")),
    }
    let new = on_no_origin_branch(repo, &tip)?;
    if new > 0 {
        d.facts.push(format!(
            "{} on no origin branch yet {} there.",
            plural(new, "commit", "commits"),
            if new == 1 { "goes" } else { "go" }
        ));
    }
    if let Some((trunk, _)) = trunk(repo)? {
        d.facts.push(format!(
            "CI runs on the pushed branch; once it passed, Finalize fast-forwards origin/{trunk} to it."
        ));
    }
    let refspec = format!("{tip}:refs/heads/{branch}");
    d.steps.push(Step::git(
        format!("Push {} to origin/{branch}", short(&tip)),
        &["push", "origin", &refspec],
        true,
    ));
    Ok(d)
}

fn create(repo: &Path, tag: bool, name: &str, at: &str, push: bool) -> Result<Draft, GitError> {
    let kind = if tag { "tag" } else { "branch" };
    let mut d = Draft::new(
        format!("Create a {kind}"),
        if push { "Create and push" } else { "Create" },
    );
    let name = name.trim();
    let Some(oid) = rev(repo, &format!("{at}^{{commit}}"))? else {
        return Ok(d.block("That commit is not in this repo."));
    };
    let subject = git(["log", "-1", "--format=%s", &oid]).cwd(repo).text()?;
    d.title = format!("Create {kind} {name} at {}", short(&oid));
    d.facts
        .push(format!("At {} {}", short(&oid), subject.trim()));
    if name.is_empty() {
        return Ok(d.block("Type a name."));
    }
    let full = format!("refs/{}/{name}", if tag { "tags" } else { "heads" });
    let valid = !name.starts_with('-')
        && if tag {
            git(["check-ref-format", &full])
                .cwd(repo)
                .output()?
                .status
                .success()
        } else {
            git(["check-ref-format", "--branch", name])
                .cwd(repo)
                .output()?
                .status
                .success()
        };
    if !valid {
        return Ok(d.block(format!("{name} is not a valid {kind} name.")));
    }
    if rev(repo, &full)?.is_some() {
        return Ok(d.block(format!("A {kind} named {name} already exists.")));
    }
    if push {
        if !has_origin(repo)? {
            return Ok(d.block("There is no origin remote to push to."));
        }
        if !tag && rev(repo, &format!("refs/remotes/origin/{name}"))?.is_some() {
            return Ok(d.block(format!("origin already has a branch named {name}.")));
        }
    }
    d.steps.push(if tag {
        Step::git(
            format!("Create the tag at {}", short(&oid)),
            &["tag", name, &oid],
            false,
        )
    } else {
        Step::git(
            format!("Create the branch at {}", short(&oid)),
            &["branch", "--no-track", name, &oid],
            false,
        )
    });
    if push {
        let refspec = format!("{full}:{full}");
        d.steps.push(if tag {
            Step::git(
                "Push the tag to origin",
                &["push", "origin", &refspec],
                true,
            )
        } else {
            Step::git(
                "Push the branch to origin and track it",
                &["push", "--set-upstream", "origin", &refspec],
                true,
            )
        });
    }
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::console::Console;
    use crate::github::{Check, Ci, NoCi};
    use crate::ops::{Ops, Plan, RunResult};
    use crate::testutil::{Person, Sandbox, git_ok};
    use std::collections::HashMap;
    use std::path::PathBuf;

    const OLGA: Person = ("Olga", "olga@example.com");

    /// A bare origin, "team" (others push from it) and "mine" (the user's clone).
    struct Setup {
        sb: Sandbox,
        origin: PathBuf,
        team: PathBuf,
        mine: PathBuf,
        ops: Ops,
        console: Console,
    }

    impl Setup {
        fn new() -> Setup {
            let sb = Sandbox::new();
            let origin = sb.bare("origin.git");
            let url = origin.to_string_lossy().into_owned();
            let team = sb.repo("team");
            git_ok(&team, &["remote", "add", "origin", &url]);
            git_ok(&team, &["branch", "dev"]);
            git_ok(&team, &["push", "-q", "origin", "main", "dev"]);
            git_ok(sb.path(), &["clone", "-q", &url, "mine"]);
            let mine = sb.path().join("mine");
            // A real checkout has a name and email; git replay needs them to write commits, and
            // a CI runner has none of its own.
            git_ok(&mine, &["config", "user.name", "Test"]);
            git_ok(&mine, &["config", "user.email", "test@example.com"]);
            Setup {
                sb,
                origin,
                team,
                mine,
                ops: Ops::default(),
                console: Console::new(Box::new(|_| {})),
            }
        }

        /// Commits by Olga on `branch` (created from `from` if new) in team, pushed.
        fn team_push(&self, branch: &str, from: &str, files: &[&str]) -> String {
            let exists = git(["rev-parse", "--verify", "--quiet", branch])
                .cwd(&self.team)
                .output()
                .unwrap()
                .status
                .success();
            if exists {
                git_ok(&self.team, &["checkout", "-q", branch]);
            } else {
                git_ok(&self.team, &["checkout", "-q", "-b", branch, from]);
            }
            let mut tip = String::new();
            for f in files {
                tip = self
                    .sb
                    .commit_by(&self.team, f, &format!("feat: {f}"), OLGA);
            }
            git_ok(&self.team, &["push", "-q", "origin", branch]);
            tip
        }

        fn fetch(&self) {
            git_ok(&self.mine, &["fetch", "-q", "--prune", "origin"]);
        }

        fn plan(&self, request: Request) -> Plan {
            self.ops.plan(&self.mine, "mine", &request, &NoCi).unwrap()
        }

        fn plan_with(&self, request: Request, ci: &dyn CiSource) -> Plan {
            self.ops.plan(&self.mine, "mine", &request, ci).unwrap()
        }

        fn run(&self, plan: &Plan) -> RunResult {
            self.ops.run(plan.id, None, &self.console, |_| {}).unwrap()
        }

        fn at(&self, repo: &Path, name: &str) -> Option<String> {
            rev(repo, name).unwrap()
        }
    }

    #[test]
    fn finalize_fast_forwards_the_trunk_and_blocks_a_branch_behind_it() {
        let s = Setup::new();
        let tip = s.team_push("feature", "dev", &["a.txt", "b.txt"]);
        s.team_push("stale", "dev", &["s.txt"]);
        s.team_push("dev", "dev", &["d.txt"]);
        // feature is behind dev now too; bring it up to date the way its author would.
        git_ok(&s.team, &["checkout", "-q", "feature"]);
        git_ok(&s.team, &["rebase", "-q", "dev"]);
        git_ok(&s.team, &["push", "-q", "--force", "origin", "feature"]);
        let tip = s.at(&s.team, "feature").filter(|t| t != &tip).unwrap();
        s.fetch();

        let stale = s.plan(Request::Finalize {
            branch: "stale".into(),
            ignore_ci: false,
        });
        let blocked = stale.blocked.unwrap();
        assert_eq!(blocked.reason, "Behind dev by 1");
        assert!(
            blocked
                .message
                .unwrap()
                .contains("1 commit behind origin/dev")
        );
        // Whether a rebase would be easy is said under the block.
        assert!(
            stale
                .facts
                .iter()
                .any(|f| f == "Merges cleanly with origin/dev."),
            "{:?}",
            stale.facts
        );

        let plan = s.plan(Request::Finalize {
            branch: "feature".into(),
            ignore_ci: false,
        });
        assert!(plan.blocked.is_none(), "{:?}", plan.blocked);
        // Olga's commits were rebased by the fixture's Test: each now has a committer other
        // than its author, which the trunk's rules warn of.
        assert_eq!(plan.warnings.len(), 1, "{:?}", plan.warnings);
        assert!(
            plan.warnings[0].starts_with(
                "2 of 2 commits have a committer other than their author (JetBrains marks them with *): "
            ),
            "{}",
            plan.warnings[0]
        );
        assert_eq!(
            plan.steps.last().unwrap().command,
            format!("git push origin {tip}:refs/heads/dev")
        );
        let result = s.run(&plan);
        assert!(result.ok, "{}", result.message);
        assert_eq!(s.at(&s.origin, "refs/heads/dev"), Some(tip));
        assert!(matches!(
            result.follow_up.unwrap().request,
            Request::Delete { .. }
        ));
    }

    /// Every commit gets the same CI.
    struct FakeCi(Option<Ci>);

    impl CiSource for FakeCi {
        fn ci(
            &self,
            _: &Path,
            oids: &[String],
            _: bool,
        ) -> Option<Result<HashMap<String, Option<Ci>>, String>> {
            Some(Ok(oids
                .iter()
                .map(|o| (o.clone(), self.0.clone()))
                .collect()))
        }

        fn commit_url(&self, _: &Path, oid: &str) -> Option<String> {
            Some(format!("https://github.com/o/r/commit/{oid}"))
        }
    }

    /// A GitHub repo while GitHub cannot be asked.
    struct Offline;

    impl CiSource for Offline {
        fn ci(
            &self,
            _: &Path,
            _: &[String],
            _: bool,
        ) -> Option<Result<HashMap<String, Option<Ci>>, String>> {
            Some(Err("GitHub is not connected".into()))
        }
    }

    fn ci(state: CiState, names: &[&str]) -> Option<Ci> {
        Some(Ci {
            state,
            checks: names
                .iter()
                .map(|n| Check {
                    name: n.to_string(),
                    state,
                    url: None,
                    id: None,
                    since: None,
                })
                .collect(),
            total: names.len() as u32,
        })
    }

    #[test]
    fn reads_the_subject_rule() {
        for good in [
            "feat: a thing",
            "fix(marks): round",
            "refactor(ops/plans)!: move it",
            "feat!: breaking",
            "revert: \"feat: x\"",
        ] {
            assert!(conventional(good), "{good}");
        }
        for bad in [
            "Fixed stuff",
            "wip",
            "feat:no space",
            "feat: ",
            "feature: no such type",
            "Feat: capital",
            "fix(): empty scope",
            "fix(a)(b): two scopes",
            "fix(marks) : space before",
            "fix (marks): space after the type",
        ] {
            assert!(!conventional(bad), "{bad}");
        }
    }

    /// Commits `messages` by Olga on a new `branch` from `from` in team, pushed.
    fn push_messages(s: &Setup, branch: &str, from: &str, messages: &[&str]) {
        git_ok(&s.team, &["checkout", "-q", "-B", branch, from]);
        for (i, m) in messages.iter().enumerate() {
            s.sb.commit_by(&s.team, &format!("{branch}-{i}.txt"), m, OLGA);
        }
        git_ok(&s.team, &["push", "-q", "-f", "origin", branch]);
    }

    #[test]
    fn finalize_warns_of_the_teams_commit_rules_and_still_runs() {
        let branch = [
            "feat(marks): good\n\ntime: 1h",
            "Fixed stuff\n\ntime: 0.5h",
            "fix: no time here",
            "wip",
        ];
        // A trunk that writes time: lines (3 of its 4 commits).
        let s = Setup::new();
        push_messages(
            &s,
            "dev",
            "dev",
            &[
                "feat: a\n\ntime: 1h",
                "fix: b\n\ntime: 2h",
                "docs: c\n\ntime: 0.2h",
            ],
        );
        push_messages(&s, "style", "dev", &branch);
        s.fetch();
        let plan = s.plan(Request::Finalize {
            branch: "style".into(),
            ignore_ci: false,
        });
        assert!(plan.blocked.is_none(), "{:?}", plan.blocked);
        assert_eq!(plan.warnings.len(), 2, "{:?}", plan.warnings);
        assert!(
            plan.warnings[0].starts_with("2 of 4 commits do not start with type(scope): "),
            "{}",
            plan.warnings[0]
        );
        assert!(
            plan.warnings[0].contains("\"wip\"") && plan.warnings[0].contains("\"Fixed stuff\"")
        );
        assert!(
            plan.warnings[1].starts_with(
                "2 of 4 commits have no time: line, which 75% of origin/dev's last 4 commits have: "
            ),
            "{}",
            plan.warnings[1]
        );
        assert!(plan.warnings[1].contains("\"fix: no time here\""));
        let result = s.run(&plan);
        assert!(result.ok, "{}", result.message);

        // A trunk that does not: the subjects only.
        let s = Setup::new();
        push_messages(
            &s,
            "dev",
            "dev",
            &["feat: a", "fix: b", "docs: c\n\ntime: 1h"],
        );
        push_messages(&s, "style", "dev", &branch);
        s.fetch();
        let plan = s.plan(Request::Finalize {
            branch: "style".into(),
            ignore_ci: false,
        });
        assert_eq!(plan.warnings.len(), 1, "{:?}", plan.warnings);
        assert!(plan.warnings[0].starts_with("2 of 4 commits do not start"));
    }

    #[test]
    fn finalize_names_ci_waiting_for_approval() {
        let s = Setup::new();
        s.team_push("feature", "dev", &["a.txt"]);
        s.fetch();
        let request = Request::Finalize {
            branch: "feature".into(),
            ignore_ci: false,
        };
        let waiting = s.plan_with(request, &FakeCi(ci(CiState::Waiting, &["build"])));
        let blocked = waiting.blocked.unwrap();
        assert_eq!(blocked.reason, "CI is waiting for approval: build");
        let message = blocked.message.unwrap();
        assert!(message.contains("Please approve the pipeline"), "{message}");
        assert_eq!(waiting.follow_up.unwrap().label, "Finalize anyway");
    }

    #[test]
    fn push_creates_or_fast_forwards_an_origin_branch_and_never_forces() {
        let s = Setup::new();
        s.fetch();
        // Only here: one commit on top of dev.
        git_ok(&s.mine, &["checkout", "-q", "-b", "mine", "origin/dev"]);
        let tip = s.sb.commit(&s.mine, "m.txt", "feat: m");
        let plan = s.plan(Request::Push {
            branch: "mine".into(),
        });
        assert!(plan.blocked.is_none(), "{:?}", plan.blocked);
        assert_eq!(plan.title, "Push mine to origin");
        assert!(
            plan.facts
                .iter()
                .any(|f| f == "origin has no mine yet; the push creates it.")
        );
        assert!(
            plan.facts
                .iter()
                .any(|f| f == "1 commit on no origin branch yet goes there.")
        );
        assert_eq!(plan.steps.len(), 1);
        assert!(
            !plan.steps[0].command.contains("force"),
            "{}",
            plan.steps[0].command
        );
        assert!(s.run(&plan).ok);
        assert_eq!(s.at(&s.origin, "refs/heads/mine"), Some(tip.clone()));

        // Nothing new: blocked.
        let same = s.plan(Request::Push {
            branch: "mine".into(),
        });
        assert!(same.blocked.unwrap().reason.contains("nothing to push"));

        // One more commit: a fast-forward.
        let next = s.sb.commit(&s.mine, "m2.txt", "feat: m2");
        let plan = s.plan(Request::Push {
            branch: "mine".into(),
        });
        assert!(plan.blocked.is_none(), "{:?}", plan.blocked);
        assert!(
            plan.facts.iter().any(|f| f.contains("a fast-forward")),
            "{:?}",
            plan.facts
        );
        assert!(s.run(&plan).ok);
        assert_eq!(s.at(&s.origin, "refs/heads/mine"), Some(next.clone()));

        // Someone else moved origin's: a push would be forced, so it is blocked.
        git_ok(&s.team, &["fetch", "-q", "origin", "mine:mine"]);
        s.team_push("mine", "mine", &["t.txt"]);
        s.fetch();
        s.sb.commit(&s.mine, "m3.txt", "feat: m3");
        let diverged = s.plan(Request::Push {
            branch: "mine".into(),
        });
        let blocked = diverged.blocked.unwrap();
        assert!(
            blocked.reason.contains("would have to be forced"),
            "{}",
            blocked.reason
        );
        assert!(diverged.steps.is_empty());

        // A trunk, or a branch that is not here.
        assert!(
            s.plan(Request::Push {
                branch: "dev".into()
            })
            .blocked
            .is_some()
        );
        assert!(
            s.plan(Request::Push {
                branch: "nope".into()
            })
            .blocked
            .is_some()
        );
    }

    #[test]
    fn finalize_waits_for_green_ci_unless_told_otherwise() {
        let s = Setup::new();
        s.team_push("feature", "dev", &["a.txt"]);
        s.fetch();
        let request = Request::Finalize {
            branch: "feature".into(),
            ignore_ci: false,
        };

        let red = s.plan_with(request.clone(), &FakeCi(ci(CiState::Failure, &["tests"])));
        let blocked = red.blocked.unwrap();
        assert_eq!(blocked.reason, "CI failed: tests");
        assert!(blocked.message.unwrap().contains("CI failed on"));
        assert!(red.steps.is_empty());
        let anyway = red.follow_up.unwrap();
        assert_eq!(anyway.label, "Finalize anyway");

        let running = s.plan_with(request.clone(), &FakeCi(ci(CiState::Pending, &["lint"])));
        assert_eq!(running.blocked.unwrap().reason, "CI is still running: lint");
        // The running check's own page (a pipeline elsewhere), then the commit's; a check without
        // a page and the passed one are left out.
        let mut mixed = ci(CiState::Pending, &["build", "lint", "tests"]).unwrap();
        mixed.checks[0].url = Some("https://ci.example/pipeline/7".into());
        mixed.checks[2].state = CiState::Success;
        mixed.checks[2].url = Some("https://ci.example/pipeline/6".into());
        let tip = s.at(&s.mine, "refs/remotes/origin/feature").unwrap();
        let links = s.plan_with(request.clone(), &FakeCi(Some(mixed))).links;
        assert_eq!(
            links,
            vec![
                Link {
                    label: "build".into(),
                    url: "https://ci.example/pipeline/7".into(),
                    ci: Some(CiState::Pending),
                    log: Some(LogRef {
                        oid: tip.clone(),
                        check: Check {
                            name: "build".into(),
                            state: CiState::Pending,
                            url: Some("https://ci.example/pipeline/7".into()),
                            id: None,
                            since: None,
                        },
                    }),
                },
                Link {
                    label: format!("{} on GitHub", &tip[..8]),
                    url: format!("https://github.com/o/r/commit/{tip}"),
                    ci: None,
                    log: None,
                },
            ]
        );

        let forced = s.plan_with(anyway.request, &FakeCi(ci(CiState::Failure, &["tests"])));
        assert!(forced.blocked.is_none());
        assert!(
            forced
                .warnings
                .iter()
                .any(|w| w.contains("You chose to finalize anyway"))
        );
        assert!(!forced.steps.is_empty());

        let green = s.plan_with(
            request.clone(),
            &FakeCi(ci(CiState::Success, &["tests", "lint"])),
        );
        assert!(green.blocked.is_none());
        assert_eq!(green.links.len(), 1, "only the commit: {:?}", green.links);
        assert!(
            green
                .facts
                .iter()
                .any(|f| f.starts_with("CI passed on") && f.ends_with("2 checks."))
        );

        let none = s.plan_with(request.clone(), &FakeCi(None));
        assert!(none.facts.iter().any(|f| f.starts_with("No CI checks ran")));

        let offline = s.plan_with(request, &Offline);
        assert!(offline.blocked.is_none());
        assert!(offline.links.is_empty());
        assert!(
            offline
                .warnings
                .contains(&"CI was not checked: GitHub is not connected.".to_string())
        );
    }

    #[test]
    fn finalize_stops_when_the_branch_moved_after_the_plan() {
        let s = Setup::new();
        s.team_push("feature", "dev", &["a.txt"]);
        s.fetch();
        let plan = s.plan(Request::Finalize {
            branch: "feature".into(),
            ignore_ci: false,
        });
        let dev = s.at(&s.origin, "refs/heads/dev");
        // A commit nobody reviewed lands on the branch before the button is pressed.
        s.team_push("feature", "dev", &["late.txt"]);
        let result = s.run(&plan);
        assert!(!result.ok);
        assert!(
            result.message.contains("moved since the plan"),
            "{}",
            result.message
        );
        assert_eq!(s.at(&s.origin, "refs/heads/dev"), dev);
    }

    #[test]
    fn rebase_replays_without_a_checkout_and_pushes_with_a_lease() {
        if replay_support().is_none() {
            eprintln!("git replay is not available; skipping");
            return;
        }
        let s = Setup::new();
        // My branch, pushed; then dev moves on.
        git_ok(&s.mine, &["checkout", "-q", "-b", "topic", "origin/dev"]);
        s.sb.commit(&s.mine, "t1.txt", "feat: t1");
        s.sb.commit(&s.mine, "t2.txt", "feat: t2");
        git_ok(&s.mine, &["push", "-q", "-u", "origin", "topic"]);
        git_ok(&s.mine, &["checkout", "-q", "main"]);
        let dev = s.team_push("dev", "dev", &["d.txt"]);
        s.fetch();
        let head = s.at(&s.mine, "HEAD");

        let plan = s.plan(Request::Rebase {
            branch: "topic".into(),
        });
        assert!(plan.blocked.is_none(), "{:?}", plan.blocked);
        assert!(
            plan.facts
                .iter()
                .any(|f| f.starts_with("Merges cleanly with origin/dev. A replayed commit")),
            "{:?}",
            plan.facts
        );
        let result = s.run(&plan);
        assert!(result.ok, "{}", result.message);
        let topic = s.at(&s.mine, "refs/heads/topic").unwrap();
        assert!(is_ancestor(&s.mine, &dev, &topic).unwrap());
        assert_eq!(count(&s.mine, &dev, &topic).unwrap(), 2);
        assert_eq!(s.at(&s.origin, "refs/heads/topic"), Some(topic));
        // Nothing checked out moved.
        assert_eq!(s.at(&s.mine, "HEAD"), head);
    }

    #[test]
    fn rebase_is_blocked_for_a_checked_out_branch_and_offers_a_handoff() {
        if replay_support().is_none() {
            return;
        }
        let s = Setup::new();
        git_ok(&s.mine, &["checkout", "-q", "-b", "topic", "origin/dev"]);
        s.sb.commit(&s.mine, "t1.txt", "feat: t1");
        s.team_push("dev", "dev", &["d.txt"]);
        s.fetch();
        let plan = s.plan(Request::Rebase {
            branch: "topic".into(),
        });
        let blocked = plan.blocked.unwrap();
        assert!(blocked.reason.contains("checked out"), "{}", blocked.reason);
        assert!(blocked.handoff);
        assert!(blocked.message.unwrap().contains("git rebase origin/dev"));
        assert!(plan.steps.is_empty());
    }

    /// The patch id of a commit's change, to tell a copy of it.
    fn patch_id(repo: &Path, oid: &str) -> String {
        let shown = git_ok(repo, &["show", oid]);
        let out = git(["patch-id", "--stable"])
            .cwd(repo)
            .input(shown)
            .text()
            .unwrap();
        out.split_whitespace()
            .next()
            .unwrap_or_default()
            .to_string()
    }

    fn pick(s: &Setup, commits: &[&String], onto: &str, push: bool) -> Plan {
        s.plan(Request::CherryPick {
            commits: commits.iter().map(|c| c.to_string()).collect(),
            onto: onto.into(),
            push,
        })
    }

    /// Four fixes on dev, pushed by the team after mine branched off.
    fn four_fixes(s: &Setup) -> Vec<String> {
        let fixes = ["f1.txt", "f2.txt", "f3.txt", "f4.txt"]
            .into_iter()
            .map(|f| s.team_push("dev", "dev", &[f]))
            .collect();
        s.fetch();
        fixes
    }

    #[test]
    fn cherry_pick_copies_a_commit_or_a_run_onto_a_branch_without_a_checkout() {
        if replay_support().is_none() {
            eprintln!("git replay is not available; skipping");
            return;
        }
        let s = Setup::new();
        git_ok(&s.mine, &["checkout", "-q", "-b", "feature", "origin/dev"]);
        s.sb.commit(&s.mine, "mine.txt", "feat: mine");
        git_ok(&s.mine, &["push", "-q", "-u", "origin", "feature"]);
        git_ok(&s.mine, &["checkout", "-q", "main"]);
        let fixes = four_fixes(&s);
        let others = || {
            git_ok(
                &s.mine,
                &["for-each-ref", "--format=%(refname) %(objectname)"],
            )
            .lines()
            .filter(|l| !l.contains("/feature "))
            .collect::<Vec<_>>()
            .join("\n")
        };
        let index = || std::fs::read(s.mine.join(".git").join("index")).unwrap();
        let (refs, head, staged) = (others(), s.at(&s.mine, "HEAD"), index());
        let old = s.at(&s.mine, "refs/heads/feature").unwrap();

        // One commit.
        let plan = pick(&s, &[&fixes[0]], "feature", false);
        assert!(plan.blocked.is_none(), "{:?}", plan.blocked);
        assert_eq!(
            plan.title,
            format!(
                "Cherry-pick {} \"feat: f1.txt\" onto feature",
                &fixes[0][..8]
            )
        );
        assert_eq!(plan.verb, "Cherry-pick");
        assert!(
            plan.facts
                .iter()
                .any(|f| f == "It applies cleanly to feature."),
            "{:?}",
            plan.facts
        );
        assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
        let parent = s.at(&s.mine, &format!("{}^", fixes[0])).unwrap();
        assert!(
            plan.steps.iter().any(|st| st.command.contains(&format!(
                "--advance refs/heads/feature {parent}..{}",
                fixes[0]
            ))),
            "{:?}",
            plan.steps.iter().map(|st| &st.command).collect::<Vec<_>>()
        );
        let result = s.run(&plan);
        assert!(result.ok, "{}", result.message);
        let one = s.at(&s.mine, "refs/heads/feature").unwrap();
        assert_eq!(count(&s.mine, &old, &one).unwrap(), 1);
        assert!(is_ancestor(&s.mine, &old, &one).unwrap());
        assert_ne!(one, fixes[0]);
        assert_eq!(patch_id(&s.mine, &one), patch_id(&s.mine, &fixes[0]));
        assert_eq!(s.at(&s.origin, "refs/heads/feature"), Some(old.clone()));

        // A run of three, picked newest first as the log lists them, and pushed.
        let plan = pick(&s, &[&fixes[3], &fixes[1], &fixes[2]], "feature", true);
        assert!(plan.blocked.is_none(), "{:?}", plan.blocked);
        assert_eq!(plan.title, "Cherry-pick 3 commits onto feature");
        assert_eq!(plan.verb, "Cherry-pick and push");
        let facts = plan.facts.join("\n");
        let (f2, f4) = (
            facts.find("\"feat: f2.txt\"").unwrap(),
            facts.find("\"feat: f4.txt\"").unwrap(),
        );
        assert!(f2 < f4, "oldest first: {facts}");
        assert!(
            facts.contains("Together they apply cleanly to feature"),
            "{facts}"
        );
        assert!(
            facts.contains("Local feature has 1 commit not on origin yet"),
            "{facts}"
        );
        let result = s.run(&plan);
        assert!(result.ok, "{}", result.message);
        let three = s.at(&s.mine, "refs/heads/feature").unwrap();
        assert_eq!(
            git_ok(&s.mine, &["log", "--format=%s", "-5", "feature"]),
            "feat: f4.txt\nfeat: f3.txt\nfeat: f2.txt\nfeat: f1.txt\nfeat: mine\n"
        );
        for (copy, fix) in [("feature", 3), ("feature~1", 2), ("feature~2", 1)] {
            assert_eq!(patch_id(&s.mine, copy), patch_id(&s.mine, &fixes[fix]));
        }
        assert_eq!(s.at(&s.origin, "refs/heads/feature"), Some(three));
        // Nothing else moved, and the checkout is untouched.
        assert_eq!(others(), refs);
        assert_eq!(s.at(&s.mine, "HEAD"), head);
        assert!(index() == staged, "the index is the same file");
    }

    #[test]
    fn cherry_pick_refuses_what_it_cannot_copy_and_a_conflict_moves_nothing() {
        if replay_support().is_none() {
            return;
        }
        let s = Setup::new();
        // twin already has f3's change; clash adds its own f2.txt; topic is checked out.
        for (branch, file, message) in [
            ("twin", "f3.txt", "feat: f3.txt"),
            ("clash", "f2.txt", "feat: another f2"),
            ("topic", "t.txt", "feat: topic"),
        ] {
            git_ok(&s.mine, &["checkout", "-q", "-b", branch, "origin/dev"]);
            s.sb.commit(&s.mine, file, message);
        }
        let fixes = four_fixes(&s);
        git_ok(&s.mine, &["branch", "-q", "later", "origin/dev"]);
        let reason = |plan: Plan| plan.blocked.map(|b| b.reason).unwrap_or_default();

        assert!(
            reason(pick(&s, &[&fixes[0], &fixes[2]], "twin", false))
                .contains("pick one run at a time")
        );
        assert!(reason(pick(&s, &[&fixes[0]], "dev", false)).contains("is a trunk branch"));
        assert!(reason(pick(&s, &[&fixes[0]], "", false)).contains("Choose a local branch"));
        assert!(reason(pick(&s, &[&fixes[0]], "nope", false)).contains("no local branch nope"));
        assert!(
            reason(pick(&s, &[&fixes[0], &fixes[1]], "later", false))
                .contains("already has these commits")
        );
        let unknown = "0".repeat(40);
        assert!(reason(pick(&s, &[&unknown], "twin", false)).contains("cannot be read"));
        let tree = format!("{}^{{tree}}", fixes[3]);
        let merge = git_ok(
            &s.mine,
            &[
                "commit-tree",
                &tree,
                "-p",
                &fixes[2],
                "-p",
                &fixes[3],
                "-m",
                "merge",
            ],
        );
        let merge = merge.trim().to_string();
        assert!(reason(pick(&s, &[&merge], "twin", false)).contains("is a merge commit"));
        assert!(reason(pick(&s, &[&fixes[2]], "twin", false)).contains("nothing to copy"));

        // Checked out: blocked, with a hand-off.
        let plan = pick(&s, &[&fixes[0]], "topic", false);
        let blocked = plan.blocked.unwrap();
        assert!(blocked.reason.contains("checked out"), "{}", blocked.reason);
        assert!(blocked.handoff);
        assert!(
            blocked
                .message
                .unwrap()
                .contains(&format!("git cherry-pick {}", fixes[0]))
        );
        assert!(plan.steps.is_empty());

        // The same change already there: warned, left out, the rest copied.
        let twin = s.at(&s.mine, "refs/heads/twin").unwrap();
        let plan = pick(&s, &[&fixes[2], &fixes[3]], "twin", false);
        assert!(plan.blocked.is_none(), "{:?}", plan.blocked);
        assert_eq!(plan.warnings.len(), 1, "{:?}", plan.warnings);
        assert!(plan.warnings[0].starts_with("1 of 2 commits is already on twin"));
        let result = s.run(&plan);
        assert!(result.ok, "{}", result.message);
        let after = s.at(&s.mine, "refs/heads/twin").unwrap();
        assert_eq!(count(&s.mine, &twin, &after).unwrap(), 1);
        assert_eq!(patch_id(&s.mine, &after), patch_id(&s.mine, &fixes[3]));

        // A conflict: warned, and the run stops with no ref moved.
        let clash = s.at(&s.mine, "refs/heads/clash");
        let plan = pick(&s, &[&fixes[1]], "clash", false);
        assert!(plan.blocked.is_none(), "{:?}", plan.blocked);
        assert_eq!(
            plan.warnings,
            [
                "It conflicts with clash in 1 file: f2.txt. The replay stops at the conflict, and no ref moves."
            ]
        );
        let result = s.run(&plan);
        assert!(!result.ok);
        assert!(
            result.message.contains("no ref was changed"),
            "{}",
            result.message
        );
        assert_eq!(s.at(&s.mine, "refs/heads/clash"), clash);
    }

    #[test]
    fn sync_fast_forwards_only_branches_that_are_just_behind() {
        let s = Setup::new();
        s.team_push("behind", "dev", &["b1.txt"]);
        s.team_push("diverged", "dev", &["v1.txt"]);
        s.fetch();
        for b in ["behind", "diverged"] {
            git_ok(
                &s.mine,
                &["branch", "-q", "--track", b, &format!("origin/{b}")],
            );
        }
        // main is checked out and falls behind; diverged gets a commit of mine.
        s.team_push("main", "main", &["m.txt"]);
        let new_behind = s.team_push("behind", "dev", &["b2.txt"]);
        s.team_push("diverged", "dev", &["v2.txt"]);
        git_ok(&s.mine, &["checkout", "-q", "diverged"]);
        s.sb.commit(&s.mine, "mine.txt", "feat: mine");
        git_ok(&s.mine, &["checkout", "-q", "main"]);
        s.fetch();
        let diverged = s.at(&s.mine, "refs/heads/diverged");
        let main = s.at(&s.mine, "refs/heads/main");

        let plan = s.plan(Request::Sync);
        assert!(plan.blocked.is_none(), "{:?}", plan.blocked);
        let facts = plan.facts.join("\n");
        assert!(facts.contains("behind: fast-forward by 1"), "{facts}");
        assert!(
            facts.contains("diverged: ahead by 1 and behind by 1"),
            "{facts}"
        );
        assert!(
            facts.contains("main: behind by 1, but checked out"),
            "{facts}"
        );
        let result = s.run(&plan);
        assert!(result.ok, "{}", result.message);
        assert_eq!(s.at(&s.mine, "refs/heads/behind"), Some(new_behind));
        assert_eq!(s.at(&s.mine, "refs/heads/diverged"), diverged);
        assert_eq!(s.at(&s.mine, "refs/heads/main"), main);
    }

    #[test]
    fn cleanup_deletes_merged_branches_here_and_on_origin() {
        let s = Setup::new();
        s.team_push("merged", "dev", &["m.txt"]);
        s.team_push("open", "dev", &["o.txt"]);
        git_ok(&s.team, &["checkout", "-q", "dev"]);
        git_ok(&s.team, &["merge", "-q", "--ff-only", "merged"]);
        git_ok(&s.team, &["push", "-q", "origin", "dev"]);
        s.team_push("dev", "dev", &["after.txt"]);
        s.fetch();
        git_ok(
            &s.mine,
            &["branch", "-q", "--track", "merged", "origin/merged"],
        );

        let plan = s.plan(Request::Cleanup { selected: None });
        let chosen: Vec<&str> = plan
            .choices
            .iter()
            .filter(|c| c.checked)
            .map(|c| c.full.as_str())
            .collect();
        assert_eq!(chosen, ["refs/heads/merged", "refs/remotes/origin/merged"]);
        assert!(!plan.choices.iter().any(|c| c.full.ends_with("/open")));
        let result = s.run(&plan);
        assert!(result.ok, "{}", result.message);
        assert_eq!(s.at(&s.origin, "refs/heads/merged"), None);
        assert_eq!(s.at(&s.mine, "refs/heads/merged"), None);
        assert!(s.at(&s.origin, "refs/heads/open").is_some());
    }

    #[test]
    fn a_remote_delete_is_refused_when_someone_pushed_since() {
        let s = Setup::new();
        s.team_push("feature", "dev", &["a.txt"]);
        s.fetch();
        let plan = s.plan(Request::Delete {
            refs: vec!["refs/remotes/origin/feature".into()],
        });
        let pushed = s.team_push("feature", "dev", &["b.txt"]);
        let result = s.run(&plan);
        assert!(!result.ok);
        assert_eq!(s.at(&s.origin, "refs/heads/feature"), Some(pushed));
    }

    #[test]
    fn creates_a_branch_and_a_tag_and_pushes_them() {
        let s = Setup::new();
        let first = s.at(&s.mine, "HEAD").unwrap();
        let plan = s.plan(Request::Create {
            tag: false,
            name: "spike".into(),
            at: first.clone(),
            push: true,
        });
        assert!(s.run(&plan).ok);
        assert_eq!(s.at(&s.origin, "refs/heads/spike"), Some(first.clone()));
        assert_eq!(
            git_ok(&s.mine, &["rev-parse", "--abbrev-ref", "spike@{upstream}"]).trim(),
            "origin/spike"
        );

        let plan = s.plan(Request::Create {
            tag: true,
            name: "v1.0".into(),
            at: first[..10].to_string(),
            push: true,
        });
        assert!(s.run(&plan).ok);
        assert_eq!(s.at(&s.origin, "refs/tags/v1.0"), Some(first.clone()));

        for (name, why) in [("spike", "already exists"), ("bad..name", "not a valid")] {
            let plan = s.plan(Request::Create {
                tag: false,
                name: name.into(),
                at: first.clone(),
                push: false,
            });
            assert!(plan.blocked.unwrap().reason.contains(why), "{name}");
        }
    }

    #[test]
    fn a_plan_runs_once() {
        let s = Setup::new();
        let first = s.at(&s.mine, "HEAD").unwrap();
        let plan = s.plan(Request::Create {
            tag: true,
            name: "once".into(),
            at: first,
            push: false,
        });
        assert!(s.run(&plan).ok);
        assert!(s.ops.run(plan.id, None, &s.console, |_| {}).is_err());
    }
}
