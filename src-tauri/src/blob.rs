//! A file's bytes for the Files viewers that are not text: a PDF given to WebView2's own viewer.
//! Read only: the blob at a commit (`git cat-file`), or a file git ignores from the checkout's
//! disk, after the checks `ignored` makes.

use std::fs;
use std::path::Path;

use crate::git::{GitError, git};
use crate::ignored;
use crate::refs::check_oid;

/// The kinds of file read as bytes, each with its extensions and its cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pdf,
}

impl Kind {
    pub fn named(name: &str) -> Option<Kind> {
        match name {
            "pdf" => Some(Kind::Pdf),
            _ => None,
        }
    }

    fn fits(self, path: &str) -> bool {
        match self {
            Kind::Pdf => extension(path) == "pdf",
        }
    }

    pub fn max(self) -> u64 {
        match self {
            Kind::Pdf => 64 * 1024 * 1024,
        }
    }
}

pub(crate) fn extension(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

/// What the viewer says instead of a file over the cap.
pub fn too_big(size: u64, max: u64) -> String {
    format!(
        "Too big to show here ({:.1} MB; the viewer shows up to {} MB)",
        size as f64 / 1024.0 / 1024.0,
        max / 1024 / 1024
    )
}

/// `path` at `commit` (a commit id), or from disk when `commit` is None and git ignores it.
pub fn read(
    repo: &Path,
    commit: Option<&str>,
    path: &str,
    kind: Kind,
) -> Result<Vec<u8>, GitError> {
    if !kind.fits(path) {
        return Err(ignored::refused(format!("not a {kind:?} file: {path}")));
    }
    let Some(commit) = commit else {
        let top = ignored::top(repo)?;
        let file = ignored::inside(&top, path)?;
        ignored::ignored_by_git(&top, path)?;
        let size = ignored::file_size(&file, path)?;
        if size > kind.max() {
            return Err(ignored::refused(too_big(size, kind.max())));
        }
        return fs::read(&file).map_err(|e| ignored::refused(format!("cannot read {path}: {e}")));
    };
    check_oid(commit)?;
    if path.is_empty() || path.contains(['\0', '\n']) {
        return Err(ignored::refused(format!("not a path: {path:?}")));
    }
    let object = format!("{commit}:{path}");
    let size = blob_size(repo, &object)?;
    if size > kind.max() {
        return Err(ignored::refused(too_big(size, kind.max())));
    }
    git(["cat-file", "blob", &object]).cwd(repo).run()
}

/// A blob's size from its header (`git cat-file -s`).
pub(crate) fn blob_size(repo: &Path, object: &str) -> Result<u64, GitError> {
    git(["cat-file", "-s", object])
        .cwd(repo)
        .text()?
        .trim()
        .parse()
        .map_err(|_| ignored::refused(format!("no size for {object}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    #[test]
    fn reads_a_pdf_at_a_commit_and_an_ignored_one_from_disk() {
        let sb = Sandbox::new();
        let repo = sb.dir("repo");
        git_ok(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join(".gitignore"), "out/\n").unwrap();
        fs::write(repo.join("spec.pdf"), "%PDF-1.4 spec").unwrap();
        fs::write(repo.join("notes.txt"), "text").unwrap();
        git_ok(&repo, &["add", "."]);
        git_ok(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@e",
                "commit",
                "-q",
                "-m",
                "c",
            ],
        );
        let head = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        fs::create_dir(repo.join("out")).unwrap();
        fs::write(repo.join("out/report.pdf"), "%PDF-1.7 report").unwrap();

        assert_eq!(
            read(&repo, Some(&head), "spec.pdf", Kind::Pdf).unwrap(),
            b"%PDF-1.4 spec"
        );
        assert_eq!(
            read(&repo, None, "out/report.pdf", Kind::Pdf).unwrap(),
            b"%PDF-1.7 report"
        );
        // Only PDFs; a tracked file is not read from disk; no option-like revision.
        assert!(read(&repo, Some(&head), "notes.txt", Kind::Pdf).is_err());
        assert!(read(&repo, None, "spec.pdf", Kind::Pdf).is_err());
        assert!(read(&repo, Some("--output=x"), "spec.pdf", Kind::Pdf).is_err());
        assert!(read(&repo, None, "../repo/out/report.pdf", Kind::Pdf).is_err());
    }
}
