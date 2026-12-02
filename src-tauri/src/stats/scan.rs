//! Reading commits for the stats: which commits a period covers (cheap, every time) and what
//! each one changed (a diff, so cached in the store and read from git only once).

use std::collections::HashMap;
use std::path::Path;

use super::spent;
use crate::git::{self, GitError, git};
use crate::store::{StatCommit, StatFile, Store};

/// Commits read from git per `git log` call; the batches run in parallel and each is cached
/// as soon as it is read.
const BATCH: usize = 1000;

/// One commit per record: `\x1e` starts it, then NUL-terminated fields, then git's `-z`
/// numstat entries. With `--date=raw` the author date is `<seconds> <+hhmm>`.
const FORMAT: &str = "--format=%x1e%H%x00%an <%ae>%x00%ad%x00%s%x00%B%x00";

/// What a scan found, and how much of it came from the cache.
pub struct Scanned {
    pub commits: Vec<StatCommit>,
    /// Commits read from git now.
    pub scanned: usize,
    /// Why the cache could not be read or written; the stats are complete either way.
    pub cache_error: Option<String>,
}

/// The commits among `oids`: from the cache, and from git for the ones it does not have yet
/// (which are then cached). The order of `oids` is kept.
pub fn commits(
    store: &Store,
    key: &str,
    repo: &Path,
    oids: &[String],
) -> Result<Scanned, GitError> {
    let mut cache_error = None;
    let mut cached = store.stat_commits(key, oids).unwrap_or_else(|e| {
        cache_error = Some(e.to_string());
        HashMap::new()
    });
    let missing: Vec<String> = oids
        .iter()
        .filter(|o| !cached.contains_key(*o))
        .cloned()
        .collect();
    let scanned = missing.len();
    let batches: Vec<Vec<String>> = missing.chunks(BATCH).map(<[String]>::to_vec).collect();
    for batch in git::parallel_map(batches, |batch| read(repo, &batch)) {
        let read = batch?;
        if let Err(e) = store.save_stat_commits(key, &read) {
            cache_error.get_or_insert(e.to_string());
        }
        cached.extend(read.into_iter().map(|c| (c.oid.clone(), c)));
    }
    Ok(Scanned {
        commits: oids.iter().filter_map(|o| cached.remove(o)).collect(),
        scanned,
        cache_error,
    })
}

/// Author, time, subject, `time:` values and changed files of these commits, from git.
fn read(repo: &Path, oids: &[String]) -> Result<Vec<StatCommit>, GitError> {
    let mut input = oids.join("\n");
    input.push('\n');
    let out = git([
        "log",
        "--no-walk=unsorted",
        "--stdin",
        "-z",
        "--numstat",
        "--find-renames",
        // Never start another program (a textconv filter, an external diff, gpg).
        "--no-ext-diff",
        "--no-textconv",
        "--no-show-signature",
        "--no-color",
        "--encoding=UTF-8",
        "--date=raw",
        FORMAT,
    ])
    .cwd(repo)
    .input(input)
    .timeout(git::SLOW)
    .run()?;
    Ok(parse(&String::from_utf8_lossy(&out)))
}

fn parse(text: &str) -> Vec<StatCommit> {
    let mut tokens = text.split('\0').peekable();
    let mut commits = Vec::new();
    while let Some(token) = tokens.next() {
        let Some(oid) = token.trim_start_matches('\n').strip_prefix('\u{1e}') else {
            continue;
        };
        let (Some(author), Some(time), Some(subject), Some(body)) =
            (tokens.next(), tokens.next(), tokens.next(), tokens.next())
        else {
            break;
        };
        let values = spent::values(body);
        let (time, tz) = raw_date(time);
        let mut commit = StatCommit {
            oid: oid.to_string(),
            author: author.to_string(),
            time,
            tz,
            subject: subject.to_string(),
            spent: (!values.is_empty()).then(|| values.join("\n")),
            reverts: reverted(body),
            files: Vec::new(),
        };
        // Numstat entries up to the next record: `added\tremoved\tpath`, or for a rename
        // `added\tremoved\t` followed by the old and the new path as tokens of their own.
        while tokens
            .peek()
            .is_some_and(|t| !t.trim_start_matches('\n').starts_with('\u{1e}'))
        {
            let entry = tokens.next().unwrap_or_default().trim_start_matches('\n');
            let mut parts = entry.splitn(3, '\t');
            let (Some(added), Some(removed), Some(path)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let path = if path.is_empty() {
                tokens.next();
                tokens.next().unwrap_or_default()
            } else {
                path
            };
            if !path.is_empty() {
                commit.files.push(StatFile {
                    path: path.to_string(),
                    added: added.parse().ok(),
                    removed: removed.parse().ok(),
                });
            }
        }
        commit.files.sort_by(|a, b| a.path.cmp(&b.path));
        commits.push(commit);
    }
    commits
}

/// `1700000000 +0200` → seconds since the epoch and minutes east of UTC.
fn raw_date(raw: &str) -> (i64, i32) {
    let mut parts = raw.split_whitespace();
    let time = parts.next().and_then(|t| t.parse().ok()).unwrap_or(0);
    let tz = parts
        .next()
        .filter(|z| z.len() == 5)
        .and_then(|z| {
            let sign = if z.starts_with('-') { -1 } else { 1 };
            let hours: i32 = z[1..3].parse().ok()?;
            let minutes: i32 = z[3..5].parse().ok()?;
            Some(sign * (hours * 60 + minutes))
        })
        .unwrap_or(0);
    (time, tz)
}

/// The commit named by git's "This reverts commit <id>." line, which `git revert` writes.
fn reverted(body: &str) -> Option<String> {
    const MARK: &str = "This reverts commit ";
    let start = body.find(MARK)? + MARK.len();
    let oid: String = body[start..]
        .chars()
        .take_while(char::is_ascii_hexdigit)
        .collect();
    (oid.len() >= 7).then_some(oid)
}

/// Non-merge commits the refs reach whose committer date is `since` or later, newest first.
/// The author date of a commit is never after its committer date, so this covers every commit
/// authored in the period, and a rebased one too.
pub fn since(repo: &Path, refs: &[&str], since: i64) -> Result<Vec<String>, GitError> {
    // git reads `@0` as no date and lists nothing; a period from 1970 needs no limit.
    let since = (since > 0).then(|| format!("--since=@{since}"));
    let mut args = vec!["rev-list", "--no-merges"];
    args.extend(since.as_deref());
    args.extend_from_slice(refs);
    let text = git(args).cwd(repo).timeout(git::SLOW).text()?;
    Ok(text.lines().map(str::to_string).collect())
}

/// `Name <email>` → the name and email `.mailmap` gives it. One without an entry maps to
/// itself; if git cannot read them all, they are kept as committed.
pub fn mailmap(repo: &Path, contacts: &[&str]) -> HashMap<String, (String, String)> {
    let mut mapped = HashMap::new();
    for chunk in contacts.chunks(200) {
        let mut args = vec!["check-mailmap"];
        args.extend_from_slice(chunk);
        let lines = git(args).cwd(repo).text().unwrap_or_default();
        let lines: Vec<&str> = lines.lines().collect();
        for (i, contact) in chunk.iter().enumerate() {
            let line = lines
                .get(i)
                .filter(|_| lines.len() == chunk.len())
                .unwrap_or(contact);
            mapped.insert(contact.to_string(), split(line));
        }
    }
    mapped
}

fn split(contact: &str) -> (String, String) {
    match contact.rsplit_once('<') {
        Some((name, email)) => (
            name.trim().to_string(),
            email.trim_end_matches('>').trim().to_string(),
        ),
        None => (contact.trim().to_string(), String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    #[test]
    fn parses_numstat_records() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let text = format!(
            "\u{1e}{a}\0Olga <o@x>\x001700000000 +0230\0feat: two\0feat: two\n\ntime: 0.5h\n\0\0\n\
             -\t-\tlogo.png\x001\t0\t\0old.txt\0new.txt\0\
             \u{1e}{b}\0Ivan <i@x>\x001700000001 -0700\0Revert \"feat: two\"\0Revert \"feat: two\"\n\n\
             This reverts commit {a}.\n\0\0\
             \u{1e}{a}"
        );
        let commits = parse(&text);
        assert_eq!(commits.len(), 2, "a cut-off last record is dropped");
        assert_eq!(commits[0].author, "Olga <o@x>");
        assert_eq!(commits[0].time, 1_700_000_000);
        assert_eq!(commits[0].tz, 150);
        assert_eq!(commits[1].tz, -420);
        assert_eq!(commits[0].reverts, None);
        assert_eq!(commits[1].reverts.as_deref(), Some(a.as_str()));
        assert_eq!(commits[0].spent.as_deref(), Some("0.5h"));
        assert_eq!(
            commits[0].files,
            vec![
                StatFile {
                    path: "logo.png".into(),
                    added: None,
                    removed: None
                },
                StatFile {
                    path: "new.txt".into(),
                    added: Some(1),
                    removed: Some(0)
                },
            ]
        );
        assert_eq!(commits[1].spent, None);
        assert!(commits[1].files.is_empty());
    }

    #[test]
    fn scans_once_and_then_reads_the_cache() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let one = sb.commit(&repo, "src/a.rs", "feat: a\n\ntime: 1h");
        git_ok(&repo, &["mv", "src/a.rs", "src/b.rs"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "refactor: move"]);
        let two = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        let store = Store::in_memory();
        let oids = vec![two.clone(), one.clone()];

        let first = commits(&store, "r", &repo, &oids).unwrap();
        assert_eq!(first.scanned, 2);
        assert_eq!(first.commits.len(), 2);
        assert_eq!(first.commits[0].oid, two, "the order asked for is kept");
        assert_eq!(
            first.commits[0].files[0].path, "src/b.rs",
            "a rename counts under its new path"
        );
        assert_eq!(first.commits[1].spent.as_deref(), Some("1h"));
        assert_eq!(first.commits[1].author, "Test <test@example.com>");

        let again = commits(&store, "r", &repo, &oids).unwrap();
        assert_eq!(again.scanned, 0);
        assert_eq!(again.commits, first.commits);

        let listed = since(&repo, &["--branches"], 0).unwrap();
        assert_eq!(listed.len(), 3, "both commits and the initial one");
        assert!(
            since(&repo, &["--branches"], 4_000_000_000)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn maps_authors_through_the_mailmap() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        std::fs::write(
            repo.join(".mailmap"),
            "Olga Petrenko <olga@team.ua> <olga@old.example>\n",
        )
        .unwrap();
        let mapped = mailmap(&repo, &["O <olga@old.example>", "Ivan <ivan@x>"]);
        assert_eq!(
            mapped["O <olga@old.example>"],
            ("Olga Petrenko".to_string(), "olga@team.ua".to_string())
        );
        assert_eq!(
            mapped["Ivan <ivan@x>"],
            ("Ivan".to_string(), "ivan@x".to_string())
        );
    }
}
