//! Rebasing a branch on origin without a checkout, each copy committed by its own author: the
//! engine behind Finalize's "Rebase onto dev and push" (a branch of the user's own) and its
//! danger zone's "Rebase as its authors" (anyone's, once they agreed).
//!
//! The branch's commits since it left the trunk are copied oldest first, each onto the previous
//! copy. `git merge-tree --write-tree --merge-base=<its parent> <new parent> <commit>` gives its
//! tree, or its conflicts; `git commit-tree` writes the copy with its message, author and author
//! date unchanged and its author as the committer too. The committer comes from
//! `GIT_COMMITTER_NAME` and `GIT_COMMITTER_EMAIL` for that one git run, so no git config is
//! changed (every worktree of a repo shares it, and an agent committing in one meanwhile would
//! commit as someone else), and no copy shows a committer other than its author: the trunk takes
//! only fast-forwards and no starred commits.
//!
//! The plan does all of it first in a throwaway object folder with a fixed committer date, so it
//! knows whether the branch replays cleanly and every copy's id before anyone is asked to
//! confirm; the run writes the same copies into the repo, checks each id, and pushes with a lease
//! on the old tip. No ref moves before that push, and no working tree or index is touched.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::plans::{count, count_with, handoff, is_ancestor, named, plural, rev, short, trunk};
use super::{Action, Check, Draft, FollowUp, Request, Step, checked_out};
use crate::git::{self, GitError, git};
use crate::merge::{self, Scratch, is_oid};
use crate::refs::{Identity, identity};
use crate::schedule::rules::{TRUNKS, is_me};

/// Commits rebased at once, at most.
const MAX: usize = 300;

/// One commit copied onto a new parent, as the plan worked it out.
#[derive(Debug, Clone)]
pub struct Copy {
    /// The original, its first parent (the merge base) and the copy's parent.
    commit: String,
    base: String,
    onto: String,
    /// The copy's tree and id, from the dry run.
    tree: String,
    oid: String,
    subject: String,
    author: Person,
    /// The copy's committer date, `<seconds> <zone>`: the plan's time in the author's zone.
    committed: String,
    encoding: Option<String>,
    message: Vec<u8>,
}

/// A name, an email and a date (`<seconds> <zone>`) as a commit stores them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Person {
    name: String,
    email: String,
    date: String,
}

impl Person {
    /// `Name <email> 1733838000 +0200`, the part of an author or committer line after its key.
    fn parse(line: &[u8]) -> Option<Person> {
        let line = std::str::from_utf8(line).ok()?;
        let gt = line.rfind('>')?;
        let lt = line[..gt].rfind('<')?;
        Some(Person {
            name: line[..lt].trim_end().to_string(),
            email: line[lt + 1..gt].to_string(),
            date: line[gt + 1..].trim().to_string(),
        })
    }

    fn zone(&self) -> &str {
        self.date.split_whitespace().nth(1).unwrap_or("+0000")
    }

    fn line(&self) -> String {
        format!("{} <{}> {}", self.name, self.email, self.date)
    }
}

/// A commit object as git stores it.
struct Raw {
    tree: String,
    parents: Vec<String>,
    author: Vec<u8>,
    committer: Vec<u8>,
    encoding: Option<String>,
    signed: bool,
    /// Everything after the blank line that ends the headers, byte for byte.
    message: Vec<u8>,
}

impl Raw {
    fn parse(bytes: &[u8]) -> Option<Raw> {
        let (head, message) = match bytes.windows(2).position(|w| w == b"\n\n") {
            Some(i) => (&bytes[..i], bytes[i + 2..].to_vec()),
            None => (bytes, Vec::new()),
        };
        let mut raw = Raw {
            tree: String::new(),
            parents: Vec::new(),
            author: Vec::new(),
            committer: Vec::new(),
            encoding: None,
            signed: false,
            message,
        };
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        for line in head.split(|b| *b == b'\n') {
            // A multi-line header (a signature) goes on in lines that start with a space.
            if line.starts_with(b" ") {
                continue;
            }
            if let Some(v) = line.strip_prefix(b"tree ") {
                raw.tree = text(v);
            } else if let Some(v) = line.strip_prefix(b"parent ") {
                raw.parents.push(text(v));
            } else if let Some(v) = line.strip_prefix(b"author ") {
                raw.author = v.to_vec();
            } else if let Some(v) = line.strip_prefix(b"committer ") {
                raw.committer = v.to_vec();
            } else if let Some(v) = line.strip_prefix(b"encoding ") {
                raw.encoding = Some(text(v));
            } else if line.starts_with(b"gpgsig") {
                raw.signed = true;
            }
        }
        (!raw.tree.is_empty()).then_some(raw)
    }

    fn subject(&self) -> String {
        let text = String::from_utf8_lossy(&self.message);
        text.lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .to_string()
    }
}

/// A throwaway object folder over the repo's own objects: what git writes there is gone when
/// it is dropped, and the repo is only read.
struct Dry {
    scratch: Scratch,
    objects: PathBuf,
}

impl Dry {
    fn new(repo: &Path) -> Result<Dry, GitError> {
        Ok(Dry {
            scratch: Scratch::new()?,
            objects: merge::objects(repo)?,
        })
    }
}

fn into(command: git::Git, dry: Option<&Dry>) -> git::Git {
    match dry {
        Some(d) => command
            .env("GIT_OBJECT_DIRECTORY", &d.scratch.0)
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &d.objects),
        None => command,
    }
}

/// The commits these ids name, read in one `git cat-file --batch`.
fn read_raw(
    repo: &Path,
    oids: &[&str],
    dry: Option<&Dry>,
) -> Result<HashMap<String, Raw>, GitError> {
    let mut input = oids.join("\n");
    input.push('\n');
    let command = into(
        git(["cat-file", "--batch"])
            .cwd(repo)
            .input(input)
            .timeout(git::SLOW),
        dry,
    );
    let describe = command.describe();
    let out = command.run()?;
    let bad = |message: String| GitError::Output {
        command: describe.clone(),
        message,
    };
    let mut found = HashMap::new();
    let mut at = 0;
    while at < out.len() {
        let end = out[at..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|i| at + i)
            .ok_or_else(|| bad("a header without its line end".into()))?;
        let header = String::from_utf8_lossy(&out[at..end]).into_owned();
        let fields: Vec<&str> = header.split(' ').collect();
        let [oid, kind, size] = fields[..] else {
            return Err(bad(format!("cannot read {header:?}")));
        };
        if kind != "commit" {
            return Err(bad(format!("{oid} is not a commit: {kind}")));
        }
        let size: usize = size
            .parse()
            .map_err(|_| bad(format!("bad size in {header:?}")))?;
        let body = out
            .get(end + 1..end + 1 + size)
            .ok_or_else(|| bad(format!("{oid} is cut short")))?;
        let raw = Raw::parse(body).ok_or_else(|| bad(format!("cannot read commit {oid}")))?;
        found.insert(oid.to_string(), raw);
        at = end + 1 + size + 1;
    }
    Ok(found)
}

fn merge_args(c: &Copy) -> Vec<String> {
    vec![
        "merge-tree".into(),
        "--write-tree".into(),
        "--name-only".into(),
        "--no-messages".into(),
        "-z".into(),
        format!("--merge-base={}", c.base),
        c.onto.clone(),
        c.commit.clone(),
    ]
}

/// The copy's tree, or the files that conflict.
fn merge_tree(
    repo: &Path,
    c: &Copy,
    dry: Option<&Dry>,
) -> Result<Result<String, Vec<String>>, GitError> {
    let command = into(git(merge_args(c)).cwd(repo).timeout(git::SLOW), dry);
    let describe = command.describe();
    let out = command.output()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut tokens = stdout.split('\0');
    let tree = tokens.next().filter(|t| is_oid(t)).map(String::from);
    match (out.status.code(), tree) {
        (Some(0), Some(tree)) => Ok(Ok(tree)),
        (Some(1), Some(_)) => Ok(Err(tokens
            .filter(|p| !p.is_empty())
            .map(String::from)
            .collect())),
        (code, _) => Err(GitError::Failed {
            command: describe,
            code,
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }),
    }
}

/// The author, author date, committer and committer date of the copy, for commit-tree.
fn idents(c: &Copy) -> [(&'static str, String); 6] {
    [
        ("GIT_AUTHOR_NAME", c.author.name.clone()),
        ("GIT_AUTHOR_EMAIL", c.author.email.clone()),
        ("GIT_AUTHOR_DATE", c.author.date.clone()),
        ("GIT_COMMITTER_NAME", c.author.name.clone()),
        ("GIT_COMMITTER_EMAIL", c.author.email.clone()),
        ("GIT_COMMITTER_DATE", c.committed.clone()),
    ]
}

fn commit_args(c: &Copy) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(e) = &c.encoding {
        // A message stored in another encoding keeps its header.
        args.extend(["-c".to_string(), format!("i18n.commitEncoding={e}")]);
    }
    // Not signed by whoever runs refrail: the copy is its author's, and signing could prompt.
    args.extend([
        "commit-tree".to_string(),
        "--no-gpg-sign".into(),
        c.tree.clone(),
        "-p".into(),
        c.onto.clone(),
    ]);
    args
}

/// Writes the copy; its id.
fn commit_tree(repo: &Path, c: &Copy, dry: Option<&Dry>) -> Result<String, GitError> {
    let mut command = git(commit_args(c)).cwd(repo).input(c.message.clone());
    for (key, value) in idents(c) {
        command = command.env(key, value);
    }
    let command = into(command, dry);
    let describe = command.describe();
    let text = command.text()?;
    let oid = text.trim();
    if !is_oid(oid) {
        return Err(GitError::Output {
            command: describe,
            message: format!("expected a commit id, got {text:?}"),
        });
    }
    Ok(oid.to_string())
}

/// The two commands of a copy as they run, environment and all.
fn describe(c: &Copy) -> String {
    let quote = |v: &str| {
        if v.is_empty() || v.contains([' ', '"', '\'']) {
            format!("\"{}\"", v.replace('"', "\\\""))
        } else {
            v.to_string()
        }
    };
    let env: Vec<String> = idents(c)
        .iter()
        .map(|(k, v)| format!("{k}={}", quote(v)))
        .collect();
    format!(
        "{}\n{} {} < its message ({} bytes, as {} has it)",
        git(merge_args(c)).describe(),
        env.join(" "),
        git(commit_args(c)).describe(),
        c.message.len(),
        short(&c.commit)
    )
}

/// The run's step: the same merge and commit as the plan's dry run, now in the repo; the
/// copy must come out with the id the plan showed.
pub(super) fn write(repo: &Path, c: &Copy) -> Result<String, String> {
    match merge_tree(repo, c, None) {
        Ok(Ok(tree)) if tree == c.tree => {}
        Ok(Ok(tree)) => {
            return Err(format!(
                "merge-tree gave the tree {tree}, not {} as planned; nothing was pushed.",
                c.tree
            ));
        }
        Ok(Err(files)) => {
            return Err(format!(
                "It conflicts in {}, which the plan did not; nothing was pushed.",
                merge::listed(&files)
            ));
        }
        Err(e) => return Err(e.to_string()),
    }
    match commit_tree(repo, c, None) {
        Ok(oid) if oid == c.oid => Ok(oid),
        Ok(oid) => Err(format!(
            "The copy came out as {oid}, not {} as planned; nothing was pushed.",
            c.oid
        )),
        Err(e) => Err(e.to_string()),
    }
}

/// The commits on `tip` and not on `dev` written by anyone but the user, as Finalize says it:
/// "3 commits by Volodimir Kutishchev". None when every one is the user's (by name or email,
/// as stored or through `.mailmap`).
pub(super) fn others(repo: &Path, dev: &str, tip: &str) -> Result<Option<String>, GitError> {
    let me = identity(repo)?;
    let text = git([
        "log",
        "--no-merges",
        "--max-count=2000",
        "--format=%aN%x00%aE%x00%an%x00%ae",
        "--end-of-options",
        tip,
        &format!("^{dev}"),
    ])
    .cwd(repo)
    .text()?;
    let mut names: Vec<(String, u32)> = Vec::new();
    let mut total = 0;
    for line in text.lines() {
        let f: Vec<&str> = line.split('\0').collect();
        let [name, email, raw_name, raw_email] = f[..] else {
            continue;
        };
        if mine(&me, name, email) || mine(&me, raw_name, raw_email) {
            continue;
        }
        total += 1;
        match names.iter_mut().find(|(n, _)| n == name) {
            Some((_, n)) => *n += 1,
            None => names.push((name.to_string(), 1)),
        }
    }
    if total == 0 {
        return Ok(None);
    }
    Ok(Some(format!(
        "{} by {}",
        plural(total, "commit", "commits"),
        who(&names.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>())
    )))
}

fn mine(me: &Identity, name: &str, email: &str) -> bool {
    !email.is_empty() && is_me(me, name, email)
}

/// "Alice", "Alice and Bob", "Alice, Bob and 3 others".
fn who(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => one.to_string(),
        [a, b] => format!("{a} and {b}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} others", rest.len()),
    }
}

/// `20261210T143000Z`: ISO 8601's basic form in UTC, which git takes in a branch name (the
/// extended form has colons, which it does not).
fn stamp(seconds: i64) -> String {
    let (y, m, d) = crate::stats::civil(seconds.div_euclid(86_400));
    let s = seconds.rem_euclid(86_400);
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// What the dry run found.
enum Outcome {
    Clean(Rewritten),
    /// The `index`-th of `of` commits conflicts in these files.
    Conflict {
        index: usize,
        of: usize,
        commit: String,
        subject: String,
        files: Vec<String>,
    },
    /// It cannot be done here, and why.
    Refused(String),
}

struct Rewritten {
    copies: Vec<Copy>,
    /// Left out: their change is on the trunk already (by patch id), or they change nothing
    /// on top of it.
    same: Vec<(String, String)>,
    emptied: Vec<(String, String)>,
    signed: u32,
    /// Each author with how many copies are theirs, in order of first appearance.
    authors: Vec<(String, u32)>,
}

/// Copies `dev..tip` onto `dev` in a throwaway object folder, committer date `when`.
fn dry_run(repo: &Path, dev: &str, tip: &str, when: i64) -> Result<Outcome, GitError> {
    let text = git([
        "rev-list",
        "--reverse",
        "--topo-order",
        "--parents",
        "--end-of-options",
        tip,
        &format!("^{dev}"),
    ])
    .cwd(repo)
    .timeout(git::SLOW)
    .text()?;
    let order: Vec<Vec<&str>> = text
        .lines()
        .map(|l| l.split_whitespace().collect())
        .filter(|f: &Vec<&str>| !f.is_empty())
        .collect();
    if order.is_empty() {
        return Ok(Outcome::Refused(
            "The branch has no commits of its own to rebase.".into(),
        ));
    }
    if order.len() > MAX {
        return Ok(Outcome::Refused(format!(
            "It has {} commits; refrail rebases at most {MAX} at once.",
            order.len()
        )));
    }
    if order.iter().any(|f| f.len() != 2) {
        return Ok(Outcome::Refused(
            "It has merge commits (or a commit with no parent), which refrail does not copy."
                .into(),
        ));
    }
    let commits: Vec<&str> = order.iter().map(|f| f[0]).collect();
    let first_parent = order[0][1];
    let same: Vec<String> = git(["cherry", dev, tip])
        .cwd(repo)
        .timeout(git::SLOW)
        .text()?
        .lines()
        .filter_map(|l| l.strip_prefix("- "))
        .map(|o| o.trim().to_string())
        .collect();
    let mut wanted = vec![dev, first_parent];
    wanted.extend(&commits);
    let raw = read_raw(repo, &wanted, None)?;
    let get = |oid: &str| {
        raw.get(oid).ok_or_else(|| GitError::Output {
            command: "git cat-file --batch".into(),
            message: format!("{oid} was not read"),
        })
    };

    let dry = Dry::new(repo)?;
    let mut onto = dev.to_string();
    let mut onto_tree = get(dev)?.tree.clone();
    let mut done = Rewritten {
        copies: Vec::new(),
        same: Vec::new(),
        emptied: Vec::new(),
        signed: 0,
        authors: Vec::new(),
    };
    for (i, (&oid, f)) in commits.iter().zip(&order).enumerate() {
        let c = get(oid)?;
        let subject = c.subject();
        if same.iter().any(|s| s == oid) {
            done.same.push((oid.to_string(), subject));
            continue;
        }
        let Some(author) = Person::parse(&c.author) else {
            return Ok(Outcome::Refused(format!(
                "{} \"{subject}\" has an author refrail cannot read, so it cannot be copied as it is.",
                short(oid)
            )));
        };
        let base = f[1].to_string();
        let mut copy = Copy {
            commit: oid.to_string(),
            base: base.clone(),
            onto: onto.clone(),
            tree: String::new(),
            oid: String::new(),
            subject: subject.clone(),
            committed: format!("{when} {}", author.zone()),
            author,
            encoding: c.encoding.clone(),
            message: c.message.clone(),
        };
        match merge_tree(repo, &copy, Some(&dry))? {
            Err(files) => {
                return Ok(Outcome::Conflict {
                    index: i + 1,
                    of: commits.len(),
                    commit: oid.to_string(),
                    subject,
                    files,
                });
            }
            Ok(tree) => copy.tree = tree,
        }
        // As git rebase does: a commit that changes nothing on top of the trunk is left out,
        // one that changed nothing to begin with is kept.
        let was_empty = get(&base)?.tree == c.tree;
        if copy.tree == onto_tree && !was_empty {
            done.emptied.push((oid.to_string(), subject));
            continue;
        }
        copy.oid = commit_tree(repo, &copy, Some(&dry))?;
        if c.signed {
            done.signed += 1;
        }
        match done
            .authors
            .iter_mut()
            .find(|(n, _)| *n == copy.author.name)
        {
            Some((_, n)) => *n += 1,
            None => done.authors.push((copy.author.name.clone(), 1)),
        }
        onto = copy.oid.clone();
        onto_tree = copy.tree.clone();
        done.copies.push(copy);
    }
    if done.copies.is_empty() {
        return Ok(Outcome::Refused(
            "origin's trunk already has the change of every commit on it: there is nothing to rebase."
                .into(),
        ));
    }
    // Each copy as git wrote it: the author line and message byte for byte, the encoding
    // header kept, and the author as committer. git trims some characters off the ends of a
    // name it is given, so a name with them would not come out the same.
    let oids: Vec<&str> = done.copies.iter().map(|c| c.oid.as_str()).collect();
    let written = read_raw(repo, &oids, Some(&dry))?;
    for copy in &done.copies {
        let (Some(w), Some(original)) = (written.get(&copy.oid), raw.get(&copy.commit)) else {
            return Err(GitError::Output {
                command: "git cat-file --batch".into(),
                message: format!("the copy of {} was not read back", copy.commit),
            });
        };
        let committer = Person {
            name: copy.author.name.clone(),
            email: copy.author.email.clone(),
            date: copy.committed.clone(),
        };
        let exact = w.author == original.author
            && w.message == original.message
            && w.encoding == original.encoding
            && w.committer == committer.line().into_bytes();
        if !exact {
            return Ok(Outcome::Refused(format!(
                "{} \"{}\" cannot be copied exactly: git writes its author or message differently \
                 ({:?}), so refrail leaves the branch to a rebase by hand.",
                short(&copy.commit),
                copy.subject,
                String::from_utf8_lossy(&w.author)
            )));
        }
    }
    Ok(Outcome::Clean(done))
}

/// The plan of [`Request::RebaseOrigin`].
pub(super) fn rebase_origin(
    repo: &Path,
    branch: &str,
    as_authors: bool,
) -> Result<Draft, GitError> {
    let mut d = Draft::new(format!("Rebase {branch}"), "Rebase and push");
    d.destructive = true;
    let Some((trunk, dev)) = trunk(repo)? else {
        return Ok(d.block("origin has no dev, main or master to rebase onto."));
    };
    d.title = if as_authors {
        format!("Rebase {branch} onto origin/{trunk} as its authors")
    } else {
        format!("Rebase {branch} onto origin/{trunk}")
    };
    d.verb = if as_authors {
        "Rebase as its authors".into()
    } else {
        format!("Rebase onto {trunk} and push")
    };
    if TRUNKS.contains(&branch) {
        return Ok(d.block(format!("{branch} is a trunk branch.")));
    }
    let remote_ref = format!("refs/remotes/origin/{branch}");
    let Some(old) = rev(repo, &remote_ref)? else {
        return Ok(d.block(format!(
            "origin/{branch} does not exist: fetch, or push the branch first."
        )));
    };
    let ahead = count(repo, &dev, &old)?;
    let behind = count(repo, &old, &dev)?;
    if ahead == 0 {
        return Ok(d.block(format!(
            "origin/{trunk} already contains origin/{branch}: there is nothing to rebase."
        )));
    }
    if behind == 0 {
        d.follow_up = Some(finalize(branch));
        return Ok(d.block(format!(
            "origin/{branch} is already on top of origin/{trunk}: finalize it."
        )));
    }
    let others = others(repo, &dev, &old)?;
    if !as_authors && let Some(others) = &others {
        return Ok(d.block(format!(
            "origin/{branch} has {others}. Only they can rebase their commits as their own; \
             Finalize's danger zone can rebase it as its authors."
        )));
    }
    let merges = count_with(repo, &[&old, &format!("^{dev}")], true)?;
    if merges > 0 {
        let why = format!(
            "it has {}, which refrail does not copy",
            plural(merges, "merge commit", "merge commits")
        );
        let reason = format!(
            "{branch} has {}",
            plural(merges, "merge commit", "merge commits")
        );
        return Ok(if as_authors {
            d.block_with(reason, author_message(branch, &trunk, behind))
        } else {
            d.block_handoff(
                reason,
                handoff(&repo.display().to_string(), branch, &trunk, &why),
                repo.display().to_string(),
            )
        });
    }

    // The user's own branch of that name, if any.
    let local_ref = format!("refs/heads/{branch}");
    let mut move_local = None;
    if let Some(local) = rev(repo, &local_ref)? {
        match checked_out(repo)?.get(&local_ref) {
            Some(path) if !as_authors => {
                let why = "the branch is checked out there, and rebasing origin's under it would leave that checkout behind";
                return Ok(d.block_handoff(
                    format!("{branch} is checked out in {path}"),
                    handoff(path, branch, &trunk, why),
                    path.clone(),
                ));
            }
            Some(path) => d.warnings.push(format!(
                "Your local {branch} is checked out in {path}: it stays where it is, and differs from origin/{branch} afterwards."
            )),
            None if is_ancestor(repo, &local, &old)? => move_local = Some(local),
            None => {
                let n = plural(count(repo, &old, &local)?, "commit", "commits");
                if !as_authors {
                    return Ok(d.block(format!(
                        "Your local {branch} has {n} origin/{branch} does not: push them first, or rebase the local branch from the branch tree."
                    )));
                }
                d.warnings.push(format!(
                    "Your local {branch} has {n} origin/{branch} does not; it stays where it is."
                ));
            }
        }
    }

    let when = now();
    let done = match dry_run(repo, &dev, &old, when)? {
        Outcome::Clean(done) => done,
        Outcome::Refused(why) => return Ok(d.block(why)),
        Outcome::Conflict {
            index,
            of,
            commit,
            subject,
            files,
        } => {
            let reason = format!(
                "Commit {index} of {of}, {} \"{subject}\", conflicts with origin/{trunk} in {}: {}. Only a rebase by hand can resolve it, so refrail writes nothing.",
                short(&commit),
                plural(files.len() as u32, "file", "files"),
                merge::listed(&files)
            );
            return Ok(if as_authors {
                d.block_with(reason, author_message(branch, &trunk, behind))
            } else {
                d.block_handoff(
                    reason,
                    handoff(
                        &repo.display().to_string(),
                        branch,
                        &trunk,
                        "a commit conflicts with the trunk",
                    ),
                    repo.display().to_string(),
                )
            });
        }
    };
    let new = done
        .copies
        .last()
        .map(|c| c.oid.clone())
        .unwrap_or_default();
    let backup = format!("{branch}_backup_{}", stamp(when));

    let by = who(&done
        .authors
        .iter()
        .map(|(n, _)| n.as_str())
        .collect::<Vec<_>>());
    d.facts.push(format!(
        "origin/{branch} has {} by {by} that origin/{trunk} does not, and is {} behind it.",
        plural(ahead, "commit", "commits"),
        plural(behind, "commit", "commits")
    ));
    let counts: Vec<String> = done
        .authors
        .iter()
        .map(|(n, k)| format!("{n} {k}"))
        .collect();
    d.facts.push(format!(
        "Each is copied onto origin/{trunk} ({}) with its message, author and author date unchanged, and its author as its committer too ({}). The copies' commit date is now, in each author's time zone.",
        short(&dev),
        counts.join(", ")
    ));
    d.facts.push(format!(
        "It replays cleanly: origin/{branch} goes from {} to {}, on top of origin/{trunk}.",
        short(&old),
        short(&new)
    ));
    if as_authors {
        d.facts.push(format!(
            "The same atomic push keeps the old tip {} on origin as {backup}: the branch never moves without it.",
            short(&old)
        ));
    } else {
        d.facts.push(format!(
            "The push has a lease: origin refuses it if origin/{branch} is no longer {}.",
            short(&old)
        ));
    }
    if move_local.is_some() {
        d.facts
            .push(format!("Your local {branch} moves to the new tip too."));
    }
    d.facts.push(
        "No git config is changed: each copy gets its author as committer through GIT_COMMITTER_NAME and GIT_COMMITTER_EMAIL for that one git run. No working tree is touched."
            .into(),
    );
    let pairs =
        |list: &[(String, String)]| named(list.iter().map(|(o, s)| (o.as_str(), s.as_str())));
    if !done.same.is_empty() {
        let k = done.same.len();
        d.warnings.push(format!(
            "{} already on origin/{trunk} with the same change and left out: {}.",
            if k == 1 {
                "1 commit is".to_string()
            } else {
                format!("{k} commits are")
            },
            pairs(&done.same)
        ));
    }
    if !done.emptied.is_empty() {
        let k = done.emptied.len();
        d.warnings.push(format!(
            "{} nothing on top of origin/{trunk} and {} left out: {}.",
            if k == 1 {
                "1 commit changes".to_string()
            } else {
                format!("{k} commits change")
            },
            if k == 1 { "is" } else { "are" },
            pairs(&done.emptied)
        ));
    }
    if done.signed > 0 {
        d.warnings.push(format!(
            "{} signed; the {} not.",
            if done.signed == 1 {
                "1 commit is".to_string()
            } else {
                format!("{} commits are", done.signed)
            },
            if done.signed == 1 {
                "copy is"
            } else {
                "copies are"
            }
        ));
    }
    if as_authors {
        d.warnings.push(format!(
            "This rewrites {by}'s branch: their own copies of {branch} differ from origin's afterwards. Once it ran, this dialog gives a note to send them."
        ));
        d.confirm = Some(format!("rebase {branch} as its authors"));
        d.note = Some(note(branch, &trunk, behind, &backup, &old));
    }

    let trunk_ref = format!("refs/remotes/origin/{trunk}");
    let mut steps = vec![
        Step::git(
            "Fetch, so the checks below see origin as it is now",
            &["fetch", "--prune", "origin"],
            true,
        ),
        Step::check(
            format!(
                "Nobody pushed to origin/{branch} or origin/{trunk} since this plan (still {} and {})",
                short(&old),
                short(&dev)
            ),
            Check::RefsAre(vec![
                (remote_ref.clone(), Some(old.clone())),
                (trunk_ref, Some(dev.clone())),
            ]),
        ),
    ];
    if let Some(local) = &move_local {
        steps.push(Step::check(
            format!("Your local {branch} is not checked out in any worktree"),
            Check::NotCheckedOut(vec![local_ref.clone()]),
        ));
        steps.push(Step::check(
            format!("Your local {branch} is still {}", short(local)),
            Check::RefsAre(vec![(local_ref.clone(), Some(local.clone()))]),
        ));
    }
    for copy in done.copies {
        steps.push(Step {
            label: format!(
                "Copy {} \"{}\" as {}",
                short(&copy.commit),
                copy.subject,
                copy.author.name
            ),
            command: describe(&copy),
            check: false,
            action: Action::Copy(Box::new(copy)),
        });
    }
    let lease = format!("--force-with-lease=refs/heads/{branch}:{old}");
    let target = format!("{new}:refs/heads/{branch}");
    if as_authors {
        let keep = format!("{old}:refs/heads/{backup}");
        steps.push(Step::git(
            format!(
                "Push the backup and the rebased branch at once; the lease refuses both if origin/{branch} is no longer {}",
                short(&old)
            ),
            &["push", "--atomic", &lease, "origin", &keep, &target],
            true,
        ));
    } else {
        steps.push(Step::git(
            format!(
                "Push the rebased branch; the lease refuses it if origin/{branch} is no longer {}",
                short(&old)
            ),
            &["push", &lease, "origin", &target],
            true,
        ));
    }
    if let Some(local) = &move_local {
        steps.push(Step::git(
            format!(
                "Move your local {branch} to the new tip, only if it is still {}",
                short(local)
            ),
            &["update-ref", &local_ref, &new, local],
            false,
        ));
    }
    d.steps = steps;
    d.follow_up = Some(finalize(branch));
    Ok(d)
}

fn finalize(branch: &str) -> FollowUp {
    FollowUp {
        label: format!("Finalize {branch}"),
        request: Request::Finalize {
            branch: branch.to_string(),
            ignore_ci: false,
        },
    }
}

/// For a branch refrail cannot rebase as its authors: what Finalize asks of them.
fn author_message(branch: &str, trunk: &str, behind: u32) -> String {
    format!(
        "{branch} cannot be finalized yet: it is {} behind origin/{trunk}, and refrail cannot rebase it for you. Please rebase it onto origin/{trunk} \
         (git fetch origin && git rebase origin/{trunk}), push it with --force-with-lease, and ask again.",
        plural(behind, "commit", "commits")
    )
}

/// What the authors of a branch rebased as them need to know and run.
fn note(branch: &str, trunk: &str, behind: u32, backup: &str, old: &str) -> String {
    format!(
        "{branch} was {} behind origin/{trunk}, so I rebased it onto origin/{trunk} for you with refrail. \
         Each commit keeps its message, author and author date, and has its author as committer too, \
         so it can be finalized as a fast-forward. Your previous {branch} is kept on origin as {backup}.\n\n\
         If you have nothing new on {branch}, bring your copy up to date with:\n\
         \x20 git fetch origin && git switch {branch} && git reset --hard origin/{branch}\n\n\
         If you have new commits on it, move them onto the rebased branch instead:\n\
         \x20 git fetch origin && git rebase --onto origin/{branch} {old} {branch}",
        plural(behind, "commit", "commits")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::console::Console;
    use crate::github::NoCi;
    use crate::ops::{Ops, Plan, RunResult};
    use crate::testutil::{Sandbox, git_ok};

    const OLGA: (&str, &str) = ("Olga", "olga@example.com");
    const IVAN: (&str, &str) = ("Іван Петренко", "ivan@example.com");

    /// A bare origin, "team" (where others commit and push) and "mine" (the user's clone, as
    /// Test <test@example.com>).
    struct World {
        sb: Sandbox,
        origin: PathBuf,
        team: PathBuf,
        mine: PathBuf,
        ops: Ops,
        console: Console,
        clock: std::cell::Cell<i64>,
    }

    impl World {
        fn new() -> World {
            let sb = Sandbox::new();
            let origin = sb.bare("origin.git");
            let url = origin.to_string_lossy().into_owned();
            let team = sb.repo("team");
            git_ok(&team, &["remote", "add", "origin", &url]);
            sb.commit(&team, "shared.txt", "one\ntwo\nthree");
            git_ok(&team, &["branch", "dev"]);
            git_ok(&team, &["push", "-q", "origin", "main", "dev"]);
            git_ok(sb.path(), &["clone", "-q", &url, "mine"]);
            let mine = sb.path().join("mine");
            git_ok(&mine, &["config", "user.name", "Test"]);
            git_ok(&mine, &["config", "user.email", "test@example.com"]);
            World {
                sb,
                origin,
                team,
                mine,
                ops: Ops::default(),
                console: Console::new(Box::new(|_| {})),
                clock: std::cell::Cell::new(1_750_000_000),
            }
        }

        /// Commits on `branch` in team (created from `from` if new), each a file by a person
        /// in the zone `+0200`, pushed. The tip.
        fn push(&self, branch: &str, from: &str, commits: &[(&str, &str, (&str, &str))]) -> String {
            let exists = rev(&self.team, &format!("refs/heads/{branch}"))
                .unwrap()
                .is_some();
            if exists {
                git_ok(&self.team, &["checkout", "-q", branch]);
            } else {
                git_ok(&self.team, &["checkout", "-q", "-b", branch, from]);
            }
            let mut tip = String::new();
            for (file, content, who) in commits {
                let t = self.clock.get() + 60;
                self.clock.set(t);
                tip = self.sb.commit_at(
                    &self.team,
                    &[(file, content)],
                    &format!("feat: {file}"),
                    (t, "+0200"),
                    Some(*who),
                );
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

        fn rebase(&self, branch: &str, as_authors: bool) -> Plan {
            self.plan(Request::RebaseOrigin {
                branch: branch.into(),
                as_authors,
            })
        }

        fn run(&self, plan: &Plan, typed: Option<&str>) -> Result<RunResult, String> {
            self.ops.run(plan.id, typed, &self.console, |_| {})
        }

        fn at(&self, repo: &Path, name: &str) -> Option<String> {
            rev(repo, name).unwrap()
        }

        /// What the repo's objects and refs are, to compare before and after.
        fn snapshot(&self, repo: &Path) -> (String, String) {
            (
                git_ok(repo, &["count-objects", "-v"]),
                git_ok(repo, &["for-each-ref"]),
            )
        }
    }

    /// Each commit of `range`, oldest first: author name, email and date, committer name and
    /// email, message.
    fn commits(repo: &Path, range: &str) -> Vec<[String; 6]> {
        git_ok(
            repo,
            &[
                "log",
                "--reverse",
                "--date=raw",
                "--format=%an%x00%ae%x00%ad%x00%cn%x00%ce%x00%B%x01",
                range,
            ],
        )
        .split('\x01')
        .filter(|r| !r.trim().is_empty())
        .map(|r| {
            let f: Vec<String> = r
                .trim_start_matches('\n')
                .split('\0')
                .map(String::from)
                .collect();
            [0, 1, 2, 3, 4, 5].map(|i| f[i].clone())
        })
        .collect()
    }

    fn backups(repo: &Path, branch: &str) -> Vec<(String, String)> {
        git_ok(
            repo,
            &[
                "for-each-ref",
                "--format=%(refname:lstrip=2) %(objectname)",
                &format!("refs/heads/{branch}_backup_*"),
            ],
        )
        .lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(n, o)| (n.to_string(), o.to_string()))
        .collect()
    }

    #[test]
    fn rebases_someone_elses_branch_as_its_authors_after_the_phrase() {
        let w = World::new();
        let base = w.at(&w.team, "dev").unwrap();
        let old = w.push(
            "adm3",
            "dev",
            &[
                ("a.txt", "a\n", OLGA),
                ("b.txt", "b\n", IVAN),
                ("c.txt", "c\n", OLGA),
            ],
        );
        w.push("dev", "dev", &[("d.txt", "d\n", OLGA)]);
        w.fetch();

        // Finalize stops behind dev and offers the danger zone, saying whose commits they are.
        let finalize = w.plan(Request::Finalize {
            branch: "adm3".into(),
            ignore_ci: false,
        });
        assert_eq!(finalize.blocked.unwrap().reason, "Behind dev by 1");
        let offer = finalize.rebase.unwrap();
        assert_eq!(
            offer.others.as_deref(),
            Some("3 commits by Olga and Іван Петренко")
        );
        assert!(
            w.rebase("adm3", false)
                .blocked
                .unwrap()
                .reason
                .contains("has 3 commits by Olga and Іван Петренко"),
            "not offered as the user's own"
        );

        let before = w.snapshot(&w.mine);
        let plan = w.rebase("adm3", true);
        assert!(plan.blocked.is_none(), "{:?}", plan.blocked);
        assert_eq!(
            w.snapshot(&w.mine),
            before,
            "the plan wrote no object and no ref"
        );
        assert_eq!(plan.confirm.as_deref(), Some("rebase adm3 as its authors"));
        assert!(plan.destructive);
        assert!(
            plan.facts
                .iter()
                .any(|f| f.starts_with("It replays cleanly")),
            "{:?}",
            plan.facts
        );
        let copy = plan
            .steps
            .iter()
            .find(|s| s.label.starts_with("Copy"))
            .unwrap();
        assert!(
            copy.command
                .contains("GIT_COMMITTER_NAME=Olga GIT_COMMITTER_EMAIL=olga@example.com"),
            "{}",
            copy.command
        );

        // Nothing runs without the phrase typed exactly, and the plan stays to be confirmed.
        assert!(w.run(&plan, None).is_err());
        assert!(w.run(&plan, Some("rebase adm3")).is_err());
        let result = w.run(&plan, Some("rebase adm3 as its authors")).unwrap();
        assert!(result.ok, "{}", result.message);
        assert!(matches!(
            result.follow_up.unwrap().request,
            Request::Finalize { .. }
        ));

        let dev = w.at(&w.origin, "refs/heads/dev").unwrap();
        let new = w.at(&w.origin, "refs/heads/adm3").unwrap();
        assert_ne!(new, old);
        assert!(is_ancestor(&w.origin, &dev, &new).unwrap(), "on top of dev");
        assert!(
            plan.steps
                .last()
                .unwrap()
                .command
                .contains(&format!("{new}:refs/heads/adm3")),
            "the tip the plan showed"
        );
        let originals = commits(&w.origin, &format!("{base}..{old}"));
        let copies = commits(&w.origin, &format!("{dev}..{new}"));
        assert_eq!(copies.len(), 3);
        for (o, c) in originals.iter().zip(&copies) {
            assert_eq!(c[..3], o[..3], "author and author date unchanged");
            assert_eq!(c[5], o[5], "message unchanged");
            assert_eq!(
                (&c[3], &c[4]),
                (&c[0], &c[1]),
                "the author is the committer"
            );
        }
        assert_eq!(copies[1][3], "Іван Петренко");

        // The old tip is kept on origin, under a name git takes.
        let kept = backups(&w.origin, "adm3");
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0].1, old);
        let stamp = kept[0].0.strip_prefix("adm3_backup_").unwrap();
        assert!(
            stamp.len() == 16 && stamp.ends_with('Z') && stamp.as_bytes()[8] == b'T',
            "{stamp}"
        );
        let note = plan.note.unwrap();
        assert!(note.contains(&kept[0].0) && note.contains(&old), "{note}");

        // No config was touched, and no local branch was made.
        assert_eq!(git_ok(&w.mine, &["config", "user.name"]).trim(), "Test");
        assert_eq!(
            git_ok(&w.mine, &["config", "user.email"]).trim(),
            "test@example.com"
        );
        assert_eq!(w.at(&w.mine, "refs/heads/adm3"), None);

        // Finalize now goes through, with no starred commit to warn of.
        let finalize = w.plan(Request::Finalize {
            branch: "adm3".into(),
            ignore_ci: false,
        });
        assert!(finalize.blocked.is_none(), "{:?}", finalize.blocked);
        assert!(finalize.warnings.is_empty(), "{:?}", finalize.warnings);
    }

    #[test]
    fn a_conflict_or_a_merge_blocks_and_writes_nothing() {
        let w = World::new();
        w.push(
            "adm3",
            "dev",
            &[
                ("x.txt", "x\n", OLGA),
                ("shared.txt", "one\nTWO on the branch\nthree\n", OLGA),
                ("y.txt", "y\n", OLGA),
            ],
        );
        w.push(
            "dev",
            "dev",
            &[("shared.txt", "one\nTWO on dev\nthree\n", IVAN)],
        );
        w.push("adm4", "dev~1", &[("m.txt", "m\n", OLGA)]);
        git_ok(
            &w.team,
            &["merge", "-q", "--no-ff", "-m", "merge dev", "dev"],
        );
        git_ok(&w.team, &["push", "-q", "origin", "adm4"]);
        w.push("dev", "dev", &[("d.txt", "d\n", IVAN)]);
        w.fetch();

        let before = w.snapshot(&w.mine);
        let plan = w.rebase("adm3", true);
        let blocked = plan.blocked.unwrap();
        assert!(
            blocked.reason.starts_with("Commit 2 of 3, "),
            "{}",
            blocked.reason
        );
        assert!(
            blocked.reason.contains("in 1 file: shared.txt"),
            "{}",
            blocked.reason
        );
        assert!(
            blocked
                .message
                .unwrap()
                .contains("Please rebase it onto origin/dev")
        );
        assert!(plan.steps.is_empty() && plan.confirm.is_none());

        let merged = w.rebase("adm4", true).blocked.unwrap();
        assert_eq!(merged.reason, "adm4 has 1 merge commit");
        assert_eq!(w.snapshot(&w.mine), before, "no object and no ref written");
    }

    #[test]
    fn leaves_out_what_dev_has_and_stops_when_the_branch_moved() {
        let w = World::new();
        // dev gets the same change as the branch's first commit, under another id.
        w.push(
            "adm3",
            "dev",
            &[("d.txt", "d\n", OLGA), ("e.txt", "e\n", OLGA)],
        );
        w.push(
            "dev",
            "dev",
            &[("d.txt", "d\n", IVAN), ("f.txt", "f\n", IVAN)],
        );
        w.fetch();
        let plan = w.rebase("adm3", true);
        assert!(plan.blocked.is_none(), "{:?}", plan.blocked);
        assert!(
            plan.warnings.iter().any(|x| x.starts_with(
                "1 commit is already on origin/dev with the same change and left out"
            )),
            "{:?}",
            plan.warnings
        );
        assert_eq!(
            plan.steps
                .iter()
                .filter(|s| s.label.starts_with("Copy"))
                .count(),
            1
        );

        // Olga pushes after the plan: the run stops before writing anything to origin.
        let moved = w.push("adm3", "dev", &[("g.txt", "g\n", OLGA)]);
        let result = w.run(&plan, Some("rebase adm3 as its authors")).unwrap();
        assert!(!result.ok);
        assert!(
            result.message.contains("moved since the plan"),
            "{}",
            result.message
        );
        assert_eq!(w.at(&w.origin, "refs/heads/adm3"), Some(moved));
        assert!(backups(&w.origin, "adm3").is_empty());
    }

    #[test]
    fn the_users_own_branch_needs_no_phrase_and_its_local_branch_moves_too() {
        let w = World::new();
        git_ok(&w.mine, &["switch", "-q", "-c", "feat", "origin/dev"]);
        w.sb.commit(&w.mine, "f1.txt", "feat: f1");
        w.sb.commit(&w.mine, "f2.txt", "feat: f2");
        git_ok(&w.mine, &["push", "-q", "-u", "origin", "feat"]);
        git_ok(&w.mine, &["switch", "-q", "main"]);
        git_ok(
            &w.mine,
            &["worktree", "add", "-q", "-b", "wip", "../wt", "origin/dev"],
        );
        let wt = w.sb.path().join("wt");
        w.sb.commit(&wt, "w.txt", "feat: w");
        git_ok(&wt, &["push", "-q", "origin", "wip"]);
        w.push("dev", "dev", &[("d.txt", "d\n", OLGA)]);
        w.fetch();

        let finalize = w.plan(Request::Finalize {
            branch: "feat".into(),
            ignore_ci: false,
        });
        assert_eq!(finalize.rebase.unwrap().others, None, "all the user's own");

        let plan = w.rebase("feat", false);
        assert!(plan.blocked.is_none(), "{:?}", plan.blocked);
        assert_eq!(plan.confirm, None);
        assert_eq!(plan.note, None);
        assert!(
            plan.facts
                .iter()
                .any(|f| f == "Your local feat moves to the new tip too.")
        );
        let result = w.run(&plan, None).unwrap();
        assert!(result.ok, "{}", result.message);
        let new = w.at(&w.origin, "refs/heads/feat").unwrap();
        assert_eq!(w.at(&w.mine, "refs/heads/feat"), Some(new.clone()));
        let dev = w.at(&w.origin, "refs/heads/dev").unwrap();
        assert!(is_ancestor(&w.origin, &dev, &new).unwrap());
        for c in commits(&w.origin, &format!("{dev}..{new}")) {
            assert_eq!((&c[3], &c[4]), (&c[0], &c[1]));
        }
        assert!(
            backups(&w.origin, "feat").is_empty(),
            "no backup for one's own"
        );

        // Checked out in a worktree: Claude does it there instead.
        let blocked = w.rebase("wip", false).blocked.unwrap();
        assert!(blocked.handoff, "{}", blocked.reason);
        assert!(
            blocked.reason.contains("is checked out in"),
            "{}",
            blocked.reason
        );
    }

    #[test]
    fn stamps_in_the_basic_iso_form_git_takes() {
        assert_eq!(stamp(0), "19700101T000000Z");
        // 2026-12-10 14:30:05 UTC.
        assert_eq!(stamp(1_796_913_005), "20261210T143005Z");
        let name = format!("refs/heads/adm3_backup_{}", stamp(1_796_913_005));
        let ok = git(["check-ref-format", &name])
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "{name} is a valid ref name");
    }

    #[test]
    fn reads_a_person_and_a_raw_commit() {
        let p = Person::parse(b"Volodimir Kutishchev <vk@example.com> 1733838000 +0200").unwrap();
        assert_eq!(p.name, "Volodimir Kutishchev");
        assert_eq!(p.email, "vk@example.com");
        assert_eq!(p.date, "1733838000 +0200");
        assert_eq!(p.zone(), "+0200");
        assert_eq!(
            p.line(),
            "Volodimir Kutishchev <vk@example.com> 1733838000 +0200"
        );

        let raw = Raw::parse(
            b"tree 1111111111111111111111111111111111111111\n\
              parent 2222222222222222222222222222222222222222\n\
              author A <a@x> 1 +0000\n\
              committer B <b@x> 2 +0100\n\
              gpgsig -----BEGIN PGP SIGNATURE-----\n \n abc\n -----END PGP SIGNATURE-----\n\
              \n\
              feat: x\n\nbody\n",
        )
        .unwrap();
        assert_eq!(raw.tree, "1111111111111111111111111111111111111111");
        assert_eq!(raw.parents, ["2222222222222222222222222222222222222222"]);
        assert_eq!(raw.author, b"A <a@x> 1 +0000");
        assert_eq!(raw.committer, b"B <b@x> 2 +0100");
        assert!(raw.signed);
        assert_eq!(raw.message, b"feat: x\n\nbody\n");
        assert_eq!(raw.subject(), "feat: x");
        assert_eq!(who(&["A", "B", "C", "D"]), "A, B and 2 others");
    }
}
