//! Throwaway repositories for tests, in a temp dir that is deleted afterwards.
//! Never point a test at a real repository.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use crate::git::git;

/// Pins everything in the user's config that could change what a fixture commit does:
/// identity, signing, hooks, templates, line endings, the default branch name.
#[rustfmt::skip]
const FIXTURE_CONFIG: [&str; 18] = [
    "-c", "user.name=Test",
    "-c", "user.email=test@example.com",
    "-c", "commit.gpgsign=false",
    "-c", "tag.gpgsign=false",
    "-c", "core.autocrlf=false",
    "-c", "core.hooksPath=.no-hooks",
    "-c", "init.defaultBranch=main",
    "-c", "init.templateDir=",
    "-c", "protocol.file.allow=always",
];

/// Runs git in `dir` with the fixture config and panics with git's stderr if it fails.
pub fn git_ok(dir: &Path, args: &[&str]) -> String {
    git_at(dir, args, None, None)
}

/// Someone other than the fixture identity, for tests about who pushed what.
pub type Person<'a> = (&'a str, &'a str);

fn git_at(dir: &Path, args: &[&str], time: Option<i64>, who: Option<Person>) -> String {
    git_dated(dir, args, time.map(|t| format!("{t} +0000")), who)
}

/// Like [`git_at`], with the author and committer date as git reads it (`<seconds> <+hhmm>`).
fn git_dated(dir: &Path, args: &[&str], date: Option<String>, who: Option<Person>) -> String {
    let mut all: Vec<&str> = FIXTURE_CONFIG.to_vec();
    all.extend_from_slice(args);
    let mut cmd = git(all).cwd(dir);
    if let Some((name, email)) = who {
        cmd = cmd
            .env("GIT_AUTHOR_NAME", name)
            .env("GIT_AUTHOR_EMAIL", email)
            .env("GIT_COMMITTER_NAME", name)
            .env("GIT_COMMITTER_EMAIL", email);
    }
    if let Some(date) = date {
        cmd = cmd
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date);
    }
    match cmd.text() {
        Ok(out) => out,
        Err(e) => panic!("in {}: {e}", dir.display()),
    }
}

pub struct Sandbox {
    dir: TempDir,
    clock: Cell<i64>,
}

impl Sandbox {
    pub fn new() -> Self {
        Sandbox {
            dir: tempfile::tempdir().expect("temp dir"),
            clock: Cell::new(1_700_000_000),
        }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Creates `rel` (and its parents) inside the sandbox.
    pub fn dir(&self, rel: &str) -> PathBuf {
        let path = self.path().join(rel);
        fs::create_dir_all(&path).unwrap();
        path
    }

    /// `git init` at `rel` with one commit on `main`.
    pub fn repo(&self, rel: &str) -> PathBuf {
        let path = self.dir(rel);
        git_ok(&path, &["init", "-q", "-b", "main"]);
        self.commit(&path, "README.md", "initial");
        path
    }

    /// A bare repo at `rel`, for use as a local "origin".
    pub fn bare(&self, rel: &str) -> PathBuf {
        let path = self.dir(rel);
        git_ok(&path, &["init", "-q", "--bare", "-b", "main"]);
        path
    }

    /// Writes `file` and commits it with `message`, one second after the previous commit.
    pub fn commit(&self, repo: &Path, file: &str, message: &str) -> String {
        self.commit_inner(repo, file, message, None)
    }

    /// Like [`Sandbox::commit`], authored and committed by `who` (name, email).
    pub fn commit_by(&self, repo: &Path, file: &str, message: &str, who: Person) -> String {
        self.commit_inner(repo, file, message, Some(who))
    }

    fn commit_inner(&self, repo: &Path, file: &str, message: &str, who: Option<Person>) -> String {
        fs::write(repo.join(file), format!("{message}\n")).unwrap();
        git_ok(repo, &["add", file]);
        let t = self.clock.get() + 1;
        self.clock.set(t);
        git_at(repo, &["commit", "-q", "-m", message], Some(t), who);
        git_ok(repo, &["rev-parse", "HEAD"]).trim().to_string()
    }

    /// Writes `files` (path and content; an empty content deletes the file) and commits them
    /// with `message` at `time` in the time zone `tz` (`+0200`), by `who` or the fixture
    /// identity. Returns the commit's id.
    pub fn commit_at(
        &self,
        repo: &Path,
        files: &[(&str, &str)],
        message: &str,
        (time, tz): (i64, &str),
        who: Option<Person>,
    ) -> String {
        for (path, content) in files {
            if content.is_empty() {
                git_ok(repo, &["rm", "-q", path]);
                continue;
            }
            let full = repo.join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(&full, content).unwrap();
            git_ok(repo, &["add", path]);
        }
        git_dated(
            repo,
            &["commit", "-q", "-m", message],
            Some(format!("{time} {tz}")),
            who,
        );
        git_ok(repo, &["rev-parse", "HEAD"]).trim().to_string()
    }

    /// Runs git with author and committer dates one second after the previous timed call.
    pub fn git_timed(&self, repo: &Path, args: &[&str]) -> String {
        let t = self.clock.get() + 1;
        self.clock.set(t);
        git_at(repo, args, Some(t), None)
    }
}
