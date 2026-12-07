//! The five operations' preflights: what each reads, when it is blocked, and the exact steps
//! it runs. Only read-only git runs here; the writes are the steps.

use std::path::Path;
use std::sync::OnceLock;

use super::{Check, Choice, Draft, FollowUp, Link, Request, Step, checked_out};
use crate::git::{self, GitError, git};
use crate::github::{Ci, CiSource, CiState};
use crate::merge;
use crate::schedule::rules::TRUNKS;
use crate::stats::spent;

pub(super) fn draft(repo: &Path, request: &Request, ci: &dyn CiSource) -> Result<Draft, GitError> {
    match request {
        Request::Finalize { branch, ignore_ci } => finalize(repo, branch, *ignore_ci, ci),
        Request::Rebase { branch } => rebase(repo, branch),
        Request::Sync => sync(repo),
        Request::Delete { refs } => delete(repo, refs),
        Request::Cleanup { selected } => cleanup(repo, selected.as_deref()),
        Request::Create {
            tag,
            name,
            at,
            push,
        } => create(repo, *tag, name, at, *push),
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
fn count(repo: &Path, from: &str, to: &str) -> Result<u32, GitError> {
    count_with(repo, &[to, &format!("^{from}")], false)
}

fn count_with(repo: &Path, revs: &[&str], merges: bool) -> Result<u32, GitError> {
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
fn on_no_origin_branch(repo: &Path, oid: &str) -> Result<u32, GitError> {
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

fn short(oid: &str) -> &str {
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
            })
        })
        .collect();
    if let Some(url) = commit {
        links.push(Link {
            label: format!("{} on GitHub", short(tip)),
            url,
            ci: None,
        });
    }
    links
}

fn plural(n: u32, one: &str, many: &str) -> String {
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
}

/// The first few as a1b2c3d4 "wip", then "and 3 more".
fn named(commits: &[&Own]) -> String {
    let shown: Vec<String> = commits
        .iter()
        .take(NAMED)
        .map(|c| format!("{} \"{}\"", short(&c.oid), c.subject))
        .collect();
    let more = commits.len().saturating_sub(NAMED);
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
        "--format=%H%x00%s%x00%B%x01",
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
            let mut fields = record.trim_start_matches('\n').splitn(3, '\0');
            let oid = fields.next()?.trim();
            if oid.is_empty() {
                return None;
            }
            let subject = fields.next().unwrap_or_default().to_string();
            let timed = !spent::values(fields.next().unwrap_or_default()).is_empty();
            Some(Own {
                oid: oid.to_string(),
                subject,
                timed,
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
    if !untyped.is_empty() {
        d.warnings.push(format!(
            "{} {} not start with type(scope): {}.",
            of(untyped.len()),
            if untyped.len() == 1 { "does" } else { "do" },
            named(&untyped)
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
                named(&untimed)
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
fn handoff(place: &str, branch: &str, trunk: &str, why: &str) -> String {
    format!(
        "In {place}, rebase the branch {branch} onto origin/{trunk}. refrail could not do it: {why}. \
         Run `git fetch origin` and `git rebase origin/{trunk}`, resolve any conflicts keeping each commit's intent, \
         run the tests, then push with `git push --force-with-lease`. Leave other branches alone."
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
                let failed = c.state == CiState::Failure;
                d.links = ci_links(&c, ci.commit_url(repo, &tip), &tip);
                let names = c.named(if failed {
                    CiState::Failure
                } else {
                    CiState::Pending
                });
                let names = if names.is_empty() {
                    String::new()
                } else {
                    format!(": {}", names.join(", "))
                };
                let what = if failed { "failed" } else { "is still running" };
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
                        "{branch} cannot be finalized yet: CI {what} on {}{names}. Please look at the checks, push a fix if they failed, and ask again.",
                        short(&tip)
                    );
                    let reason = if failed {
                        format!("CI failed{names}")
                    } else {
                        format!("CI is still running{names}")
                    };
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
            self.ops.run(plan.id, &self.console, |_| {}).unwrap()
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
        assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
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
                },
                Link {
                    label: format!("{} on GitHub", &tip[..8]),
                    url: format!("https://github.com/o/r/commit/{tip}"),
                    ci: None,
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
        assert!(s.ops.run(plan.id, &s.console, |_| {}).is_err());
    }
}
