//! Which moves on origin are worth an OS notification:
//! - the trunk (`origin/dev`, else `main` or `master`) moved by someone else's commits;
//! - someone else pushed to a branch you authored or have locally;
//! - someone else force-pushed such a branch.
//!
//! "Someone else" goes by the commits' authors and, for a force-push, by the new tip's
//! committer, `.mailmap` applied, against [`Identity`]. CI failing on your branch is watched
//! by the schedule itself (`Shared::watch_ci`), with the same notion of "your branch".

use std::collections::HashSet;
use std::path::Path;

use crate::git::{GitError, git};
use crate::refs::Identity;
use crate::store::Tips;
use crate::unread::{Ancestry, moves};

/// Branches that count as the trunk, the first one origin has.
pub const TRUNKS: [&str; 3] = ["dev", "main", "master"];

/// Commits read at most per question ("who pushed these?").
const READ_AT_MOST: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Commit {
    author: String,
    author_email: String,
    committer: String,
    committer_email: String,
}

pub(crate) fn is_me(me: &Identity, name: &str, email: &str) -> bool {
    me.names.iter().any(|n| n == name) || me.emails.iter().any(|e| e.eq_ignore_ascii_case(email))
}

/// The commits `tip` reaches and none of `not` do, newest first.
fn commits(repo: &Path, tip: &str, not: &[&str]) -> Result<Vec<Commit>, GitError> {
    let mut args = vec![
        "log".to_string(),
        "--format=%aN%x00%aE%x00%cN%x00%cE".to_string(),
        format!("--max-count={READ_AT_MOST}"),
        "--end-of-options".to_string(),
        tip.to_string(),
    ];
    // After --end-of-options "--not" would be read as a revision; "^rev" excludes just as well.
    args.extend(not.iter().map(|n| format!("^{n}")));
    let text = git(args).cwd(repo).text()?;
    Ok(text
        .lines()
        .filter_map(|line| {
            let mut p = line.split('\0');
            Some(Commit {
                author: p.next()?.to_string(),
                author_email: p.next()?.to_string(),
                committer: p.next()?.to_string(),
                committer_email: p.next()?.to_string(),
            })
        })
        .collect())
}

/// Local branches by name, and the origin branches local ones track.
pub(crate) fn local_branches(repo: &Path) -> Result<HashSet<String>, GitError> {
    let text = git([
        "for-each-ref",
        "--format=%(refname:short)%00%(upstream)",
        "refs/heads/",
    ])
    .cwd(repo)
    .text()?;
    let mut names = HashSet::new();
    for line in text.lines() {
        let mut parts = line.split('\0');
        if let Some(name) = parts.next().filter(|n| !n.is_empty()) {
            names.insert(name.to_string());
        }
        if let Some(tracked) = parts
            .next()
            .and_then(|u| u.strip_prefix("refs/remotes/origin/"))
        {
            names.insert(tracked.to_string());
        }
    }
    Ok(names)
}

/// "Alice", "Alice and Bob", "Alice, Bob and 2 others".
fn names(commits: &[&Commit]) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for c in commits {
        if !seen.contains(&c.author.as_str()) {
            seen.push(&c.author);
        }
    }
    match seen.len() {
        0 => String::new(),
        1 => seen[0].to_string(),
        2 => format!("{} and {}", seen[0], seen[1]),
        3 => format!("{}, {} and {}", seen[0], seen[1], seen[2]),
        n => format!("{}, {} and {} others", seen[0], seen[1], n - 2),
    }
}

fn count(n: usize) -> String {
    match n {
        1 => "1 commit".to_string(),
        n if n >= READ_AT_MOST => format!("{n}+ commits"),
        n => format!("{n} commits"),
    }
}

/// One line per move worth telling, between two reads of the origin tips.
pub fn evaluate(
    repo: &Path,
    before: &Tips,
    after: &Tips,
    me: &Identity,
    ancestry: &Ancestry,
) -> Result<Vec<String>, GitError> {
    let m = moves(before, after);
    if m.created.is_empty() && m.moved.is_empty() {
        return Ok(Vec::new());
    }
    let trunk = TRUNKS
        .iter()
        .find(|t| after.contains_key(**t))
        .map(|t| t.to_string());
    let trunk_tip = trunk.as_ref().and_then(|t| after.get(t)).cloned();
    let local = local_branches(repo)?;
    let mut lines = Vec::new();

    let changed = m
        .moved
        .iter()
        .map(|(b, old, new)| (b, Some(old), new))
        .chain(m.created.iter().map(|(b, new)| (b, None, new)));
    for (branch, old, new) in changed {
        let forced = match old {
            Some(old) => !ancestry.is_ancestor(repo, old, new)?,
            None => false,
        };
        if Some(branch) == trunk.as_ref() {
            let Some(old) = old else { continue };
            if forced {
                lines.push(format!("origin/{branch} was force-pushed"));
                continue;
            }
            let pushed = commits(repo, new, &[old])?;
            let others: Vec<&Commit> = pushed
                .iter()
                .filter(|c| !is_me(me, &c.author, &c.author_email))
                .collect();
            if !others.is_empty() {
                lines.push(format!(
                    "origin/{branch} moved: {} by {}",
                    count(pushed.len()),
                    names(&pushed.iter().collect::<Vec<_>>())
                ));
            }
            continue;
        }

        // Yours: you have it locally, or you authored some of what it held before.
        let have_local = local.contains(branch);
        let authored = match (old, &trunk_tip) {
            (Some(old), Some(trunk_tip)) if !have_local => commits(repo, old, &[trunk_tip])?
                .iter()
                .any(|c| is_me(me, &c.author, &c.author_email)),
            _ => false,
        };
        if !have_local && !authored {
            continue;
        }
        if forced {
            if let Some(tip) = commits(repo, new, &[])?.first()
                && !is_me(me, &tip.committer, &tip.committer_email)
            {
                lines.push(format!("{} force-pushed {branch}", tip.committer));
            }
            continue;
        }
        let local_ref = format!("refs/heads/{branch}");
        let mut not: Vec<&str> = Vec::new();
        if let Some(old) = old {
            not.push(old);
        } else {
            if have_local {
                not.push(&local_ref);
            }
            if let Some(t) = &trunk_tip {
                not.push(t);
            }
        }
        // A created branch "you have locally" may be tracked under another name; asking for a
        // local ref that does not exist would fail, so only ask for one that does.
        if old.is_none() && have_local && !ref_exists(repo, &local_ref)? {
            not.retain(|r| *r != local_ref.as_str());
        }
        let pushed = commits(repo, new, &not)?;
        let others: Vec<&Commit> = pushed
            .iter()
            .filter(|c| !is_me(me, &c.author, &c.author_email))
            .collect();
        if !others.is_empty() {
            lines.push(format!(
                "{} pushed {} to {branch}",
                names(&others),
                count(others.len())
            ));
        }
    }
    Ok(lines)
}

fn ref_exists(repo: &Path, full: &str) -> Result<bool, GitError> {
    Ok(git(["show-ref", "--verify", "--quiet", full])
        .cwd(repo)
        .output()?
        .status
        .success())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Person, Sandbox, git_ok};
    use crate::unread::origin_tips;
    use std::path::PathBuf;

    const OLGA: Person = ("Olga", "olga@example.com");

    fn me() -> Identity {
        Identity {
            names: vec!["Test".into()],
            emails: vec!["test@example.com".into()],
        }
    }

    /// A bare origin, "team" (where others commit and push) and "mine" (the user's clone).
    struct Setup {
        sb: Sandbox,
        team: PathBuf,
        mine: PathBuf,
    }

    impl Setup {
        fn new(branches: &[&str]) -> Setup {
            let sb = Sandbox::new();
            let origin = sb.bare("origin.git");
            let url = origin.to_string_lossy().into_owned();
            let team = sb.repo("team");
            git_ok(&team, &["remote", "add", "origin", &url]);
            git_ok(&team, &["branch", "dev"]);
            let mut push = vec!["push", "-q", "origin", "main", "dev"];
            push.extend_from_slice(branches);
            for b in branches {
                git_ok(&team, &["branch", b, "dev"]);
            }
            git_ok(&team, &push);
            git_ok(sb.path(), &["clone", "-q", &url, "mine"]);
            let mine = sb.path().join("mine");
            Setup { sb, team, mine }
        }

        fn on(&self, branch: &str) {
            git_ok(&self.team, &["checkout", "-q", branch]);
        }

        fn push(&self, args: &[&str]) {
            let mut all = vec!["push", "-q", "origin"];
            all.extend_from_slice(args);
            git_ok(&self.team, &all);
        }

        /// Fetches into "mine" and evaluates the rules over what moved.
        fn fetch_and_evaluate(&self, before: &Tips) -> Vec<String> {
            git_ok(&self.mine, &["fetch", "-q", "--prune"]);
            let after = origin_tips(&self.mine).unwrap();
            evaluate(&self.mine, before, &after, &me(), &Ancestry::default()).unwrap()
        }
    }

    #[test]
    fn trunk_moved_by_someone_else_but_not_by_me() {
        let s = Setup::new(&[]);
        let before = origin_tips(&s.mine).unwrap();
        s.on("dev");
        s.sb.commit_by(&s.team, "a.txt", "feat: a", OLGA);
        s.sb.commit(&s.team, "b.txt", "feat: b");
        s.push(&["dev"]);
        assert_eq!(
            s.fetch_and_evaluate(&before),
            vec!["origin/dev moved: 2 commits by Test and Olga"]
        );

        let before = origin_tips(&s.mine).unwrap();
        s.sb.commit(&s.team, "c.txt", "feat: c");
        s.push(&["dev"]);
        assert!(s.fetch_and_evaluate(&before).is_empty());
    }

    #[test]
    fn someone_else_pushed_to_a_branch_i_authored_or_have_locally() {
        let s = Setup::new(&["mine-feature", "theirs", "watched"]);
        // I authored mine-feature; Olga authored theirs; I have watched checked out locally.
        s.on("mine-feature");
        s.sb.commit(&s.team, "m.txt", "feat: mine");
        s.on("theirs");
        s.sb.commit_by(&s.team, "t.txt", "feat: theirs", OLGA);
        s.push(&["mine-feature", "theirs"]);
        git_ok(&s.mine, &["fetch", "-q"]);
        git_ok(
            &s.mine,
            &["branch", "-q", "--track", "watched", "origin/watched"],
        );
        let before = origin_tips(&s.mine).unwrap();

        for branch in ["mine-feature", "theirs", "watched"] {
            s.on(branch);
            s.sb.commit_by(&s.team, &format!("{branch}-2.txt"), "fix: more", OLGA);
        }
        s.push(&["mine-feature", "theirs", "watched"]);
        assert_eq!(
            s.fetch_and_evaluate(&before),
            vec![
                "Olga pushed 1 commit to mine-feature",
                "Olga pushed 1 commit to watched"
            ]
        );
    }

    #[test]
    fn someone_else_force_pushed_my_branch() {
        let s = Setup::new(&["mine-a", "mine-b"]);
        for branch in ["mine-a", "mine-b"] {
            s.on(branch);
            s.sb.commit(&s.team, &format!("{branch}.txt"), "feat: mine");
        }
        s.push(&["mine-a", "mine-b"]);
        git_ok(&s.mine, &["fetch", "-q"]);
        let before = origin_tips(&s.mine).unwrap();

        // Olga rewrites mine-a; I rewrite mine-b myself.
        git_ok(&s.team, &["checkout", "-q", "-B", "mine-a", "dev"]);
        s.sb.commit_by(&s.team, "a2.txt", "feat: rewritten", OLGA);
        git_ok(&s.team, &["checkout", "-q", "-B", "mine-b", "dev"]);
        s.sb.commit(&s.team, "b2.txt", "feat: rewritten");
        s.push(&["--force", "mine-a", "mine-b"]);
        assert_eq!(
            s.fetch_and_evaluate(&before),
            vec!["Olga force-pushed mine-a"]
        );
    }
}
