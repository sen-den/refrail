//! Refs for the branch tree, the branches that contain a commit, and who "me" is.
//! Read only: `for-each-ref`, `rev-parse`, `symbolic-ref`, `merge-base --is-ancestor`,
//! `config --get` and `check-mailmap`.

use std::path::Path;

use serde::Serialize;

use crate::git::{GitError, git};
use crate::graph::RefKind;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BranchRef {
    /// Full name: `refs/heads/dev`.
    pub full: String,
    /// Short name: `dev`, `origin/dev`, `v1.0`.
    pub name: String,
    pub kind: RefKind,
    /// The commit it points at (a tag is peeled).
    pub oid: String,
    /// Checked out in the worktree the tree was read from.
    pub current: bool,
    /// Upstream of a local branch, short: `origin/dev`.
    pub upstream: Option<String>,
    /// Folder of the worktree that has this branch checked out, if any.
    pub worktree: Option<String>,
    /// When its commit (or tag) was made, seconds since the epoch: the branch order.
    pub date: i64,
    /// Who wrote its commit (lower case), to put your own branches first.
    pub author_email: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Refs {
    /// The commit HEAD points at; None in a repo without commits.
    pub head: Option<String>,
    /// The branch HEAD is on; None when detached.
    pub head_branch: Option<String>,
    pub refs: Vec<BranchRef>,
}

const REF_FORMAT: &str = "--format=%(refname)%00%(objectname)%00%(*objectname)%00%(HEAD)%00%(upstream:short)%00%(worktreepath)%00%(creatordate:unix)%00%(authoremail:trim)";

/// Local and remote branches and tags, as the branch tree shows them.
pub fn list(repo: &Path) -> Result<Refs, GitError> {
    let text = git([
        "for-each-ref",
        REF_FORMAT,
        "refs/heads",
        "refs/remotes",
        "refs/tags",
    ])
    .cwd(repo)
    .text()?;
    let refs = parse_refs(&text);
    let head = optional(git(["rev-parse", "-q", "--verify", "HEAD^{commit}"]).cwd(repo))?;
    let head_branch = optional(git(["symbolic-ref", "-q", "--short", "HEAD"]).cwd(repo))?;
    Ok(Refs {
        head,
        head_branch,
        refs,
    })
}

/// Runs a query whose "no answer" is exit code 1 with nothing on stdout.
fn optional(command: crate::git::Git) -> Result<Option<String>, GitError> {
    let describe = command.describe();
    let out = command.output()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    match out.status.code() {
        Some(0) if !text.is_empty() => Ok(Some(text)),
        Some(0 | 1) => Ok(None),
        code => Err(GitError::Failed {
            command: describe,
            code,
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }),
    }
}

fn parse_refs(text: &str) -> Vec<BranchRef> {
    let mut refs = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\0').collect();
        let [full, oid, peeled, head, upstream, worktree, date, email] = fields[..] else {
            continue;
        };
        let (name, kind) = if let Some(name) = full.strip_prefix("refs/heads/") {
            (name, RefKind::Local)
        } else if let Some(name) = full.strip_prefix("refs/remotes/") {
            if name.ends_with("/HEAD") {
                continue;
            }
            (name, RefKind::Remote)
        } else if let Some(name) = full.strip_prefix("refs/tags/") {
            (name, RefKind::Tag)
        } else {
            continue;
        };
        let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
        refs.push(BranchRef {
            full: full.to_string(),
            name: name.to_string(),
            kind,
            oid: if peeled.is_empty() { oid } else { peeled }.to_string(),
            current: head == "*",
            upstream: some(upstream),
            worktree: some(worktree),
            date: date.parse().unwrap_or(0),
            author_email: email.to_lowercase(),
        });
    }
    refs
}

/// Branches (local, then remote) that contain the commit, with `HEAD` first when HEAD does,
/// as the JetBrains details pane lists them.
pub fn containing(repo: &Path, oid: &str) -> Result<Vec<String>, GitError> {
    check_oid(oid)?;
    let text = git([
        "for-each-ref",
        &format!("--contains={oid}"),
        "--format=%(refname)",
        "refs/heads",
        "refs/remotes",
    ])
    .cwd(repo)
    .text()?;
    let mut local = Vec::new();
    let mut remote = Vec::new();
    for full in text.lines() {
        if let Some(name) = full.strip_prefix("refs/heads/") {
            local.push(name.to_string());
        } else if let Some(name) = full.strip_prefix("refs/remotes/")
            && !name.ends_with("/HEAD")
        {
            remote.push(name.to_string());
        }
    }
    let out = git(["merge-base", "--is-ancestor", oid, "HEAD"])
        .cwd(repo)
        .output()?;
    let mut names = Vec::with_capacity(local.len() + remote.len() + 1);
    if out.status.success() {
        names.push("HEAD".to_string());
    }
    names.extend(local);
    names.extend(remote);
    Ok(names)
}

/// Rejects anything but a hex object id (or a prefix of one), so it can never be an option.
pub fn check_oid(oid: &str) -> Result<(), GitError> {
    if (4..=64).contains(&oid.len()) && oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(GitError::Output {
            command: "refrail".into(),
            message: format!("not a commit id: {oid:?}"),
        })
    }
}

/// The user as this repo sees them: `user.name` and `user.email`, and what `.mailmap` maps
/// them to, so commits made under an older identity count as their own too.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub names: Vec<String>,
    /// Lower-cased.
    pub emails: Vec<String>,
}

pub fn identity(repo: &Path) -> Result<Identity, GitError> {
    let name = optional(git(["config", "--get", "user.name"]).cwd(repo))?;
    let email = optional(git(["config", "--get", "user.email"]).cwd(repo))?;
    let mut me = Identity::default();
    let mut add = |name: Option<&str>, email: Option<&str>| {
        if let Some(n) = name.map(str::trim).filter(|n| !n.is_empty())
            && !me.names.iter().any(|x| x == n)
        {
            me.names.push(n.to_string());
        }
        if let Some(e) = email
            .map(|e| e.trim().to_lowercase())
            .filter(|e| !e.is_empty())
            && !me.emails.contains(&e)
        {
            me.emails.push(e);
        }
    };
    add(name.as_deref(), email.as_deref());
    if let Some(email) = &email {
        let contact = match &name {
            Some(name) => format!("{name} <{email}>"),
            None => format!("<{email}>"),
        };
        let mapped = git(["check-mailmap", &contact]).cwd(repo).text()?;
        let (mapped_name, mapped_email) = split_contact(mapped.trim());
        add(mapped_name, mapped_email);
    }
    Ok(me)
}

/// `Name <email>` into its parts.
fn split_contact(text: &str) -> (Option<&str>, Option<&str>) {
    match text.rsplit_once('<') {
        Some((name, rest)) => (
            Some(name.trim()).filter(|n| !n.is_empty()),
            rest.strip_suffix('>'),
        ),
        None => (Some(text), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    #[test]
    fn parses_for_each_ref_lines() {
        let a = "a".repeat(40);
        let t = "c".repeat(40);
        let text = format!(
            "refs/heads/main\0{a}\0\0*\0origin/main\0C:/dev/x\x001700000000\0Me@X\n\
             refs/remotes/origin/HEAD\0{a}\0\0 \0\0\x000\0\n\
             refs/remotes/origin/main\0{a}\0\0 \0\0\x001700000000\0me@x\n\
             refs/tags/v1\0{}\0{t}\0 \0\0\x001600000000\0\n",
            "b".repeat(40)
        );
        let refs = parse_refs(&text);
        assert_eq!(refs.len(), 3, "the remote HEAD is left out");
        assert_eq!(refs[0].name, "main");
        assert!(refs[0].current);
        assert_eq!(refs[0].upstream.as_deref(), Some("origin/main"));
        assert_eq!(refs[0].worktree.as_deref(), Some("C:/dev/x"));
        assert_eq!(refs[0].date, 1_700_000_000);
        assert_eq!(refs[0].author_email, "me@x");
        assert_eq!(refs[1].kind, RefKind::Remote);
        assert!(!refs[1].current);
        assert_eq!(refs[2].oid, t, "an annotated tag is peeled to its commit");
    }

    #[test]
    fn lists_refs_and_the_branches_containing_a_commit() {
        let sb = Sandbox::new();
        let origin = sb.bare("origin.git");
        let repo = sb.repo("repo");
        let base = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        git_ok(&repo, &["branch", "feature"]);
        let tip = sb.commit(&repo, "b.txt", "B");
        git_ok(&repo, &["tag", "-a", "v1", "-m", "release"]);
        git_ok(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git_ok(&repo, &["push", "-q", "-u", "origin", "main", "feature"]);

        let refs = list(&repo).unwrap();
        assert_eq!(refs.head.as_deref(), Some(tip.as_str()));
        assert_eq!(refs.head_branch.as_deref(), Some("main"));
        let names: Vec<(&str, RefKind, bool)> = refs
            .refs
            .iter()
            .map(|r| (r.name.as_str(), r.kind, r.current))
            .collect();
        assert_eq!(
            names,
            [
                ("feature", RefKind::Local, false),
                ("main", RefKind::Local, true),
                ("origin/feature", RefKind::Remote, false),
                ("origin/main", RefKind::Remote, false),
                ("v1", RefKind::Tag, false),
            ]
        );
        let main = refs.refs.iter().find(|r| r.name == "main").unwrap();
        assert_eq!(main.upstream.as_deref(), Some("origin/main"));
        assert!(main.worktree.is_some());
        let tag = refs.refs.iter().find(|r| r.name == "v1").unwrap();
        assert_eq!(tag.oid, tip);

        assert_eq!(
            containing(&repo, &base).unwrap(),
            ["HEAD", "feature", "main", "origin/feature", "origin/main"]
        );
        assert_eq!(
            containing(&repo, &tip).unwrap(),
            ["HEAD", "main", "origin/main"]
        );
        assert!(containing(&repo, "--all").is_err());
    }

    #[test]
    fn detached_head_has_no_branch() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        git_ok(&repo, &["switch", "-q", "--detach"]);
        let refs = list(&repo).unwrap();
        assert!(refs.head.is_some());
        assert_eq!(refs.head_branch, None);
    }

    #[test]
    fn identity_follows_the_mailmap() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        git_ok(&repo, &["config", "user.name", "Old Name"]);
        git_ok(&repo, &["config", "user.email", "Old@Example.com"]);
        std::fs::write(
            repo.join(".mailmap"),
            "New Name <new@example.com> Old Name <old@example.com>\n",
        )
        .unwrap();
        let me = identity(&repo).unwrap();
        assert_eq!(me.names, ["Old Name", "New Name"]);
        assert_eq!(me.emails, ["old@example.com", "new@example.com"]);
    }

    #[test]
    fn splits_contacts() {
        assert_eq!(split_contact("A B <a@b>"), (Some("A B"), Some("a@b")));
        assert_eq!(split_contact("<a@b>"), (None, Some("a@b")));
    }
}
