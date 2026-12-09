//! Open and Show in folder: refrail never edits a file, but it helps reach one. Open hands a
//! document to the app the system opens it with, as a double-click in Explorer would: the
//! checkout's own file at the checked-out revision, or a read-only copy of another revision's,
//! written under refrail's temp folder (never into the checkout, invariant 1). Only documents,
//! pictures, media, notebooks and databases are opened: a double-click on code or a script may
//! run it, and a fetched branch is someone else's work. Show in folder selects any file of the
//! checkout in Explorer.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::blob::{blob_size, extension};
use crate::git::{self, GitError, git};
use crate::ignored;
use crate::refs::check_oid;

/// What Open hands to the system, by extension. Documents without macros (`.docm` and the like
/// can run code), plain text and data, pictures (not svg, which a browser may run), audio, video,
/// notebooks and databases.
pub const OPENABLE: &[&str] = &[
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf", "epub", "txt",
    "md", "markdown", "csv", "tsv", "json", "yaml", "yml", "toml", "xml", "log", "png", "jpg",
    "jpeg", "gif", "webp", "bmp", "ico", "tif", "tiff", "mp3", "wav", "ogg", "flac", "m4a", "mp4",
    "webm", "mkv", "mov", "avi", "ipynb", "sqlite", "sqlite3", "db", "db3",
];

/// A copy bigger than this is not written.
pub const MAX_COPY: u64 = 1024 * 1024 * 1024;

/// `REFRAIL_OPEN_DRY` set: Open and Show in folder do everything but hand the file to the system
/// (a sandbox check, which must not start the user's apps); the Console says so.
pub fn dry() -> bool {
    std::env::var_os("REFRAIL_OPEN_DRY").is_some()
}

/// What the Console says was handed to the system.
pub fn logged(target: &Path) -> String {
    if dry() {
        format!(
            "{} (REFRAIL_OPEN_DRY: not handed to the system)",
            target.display()
        )
    } else {
        target.display().to_string()
    }
}

pub fn openable(path: &str) -> bool {
    OPENABLE.contains(&extension(path).as_str())
}

/// The file Open hands to the system for `file`: with `checkout`, the checkout's own file when it
/// is there; otherwise a read-only copy of `file` at `commit`.
pub fn target(repo: &Path, commit: &str, file: &str, checkout: bool) -> Result<PathBuf, GitError> {
    if !openable(file) {
        return Err(ignored::refused(format!(
            "refrail opens documents, pictures, media and data only, not .{} files: a double-click on code or a script may run it. Show in folder shows it in Explorer.",
            extension(file)
        )));
    }
    if checkout && let Ok(own) = on_disk(repo, file) {
        return Ok(own);
    }
    copy_at(repo, commit, file)
}

/// `file` as it is in the checkout, after `ignored::inside`'s checks.
pub fn on_disk(repo: &Path, file: &str) -> Result<PathBuf, GitError> {
    let top = ignored::top(repo)?;
    let path = ignored::inside(&top, file)?;
    if !path.is_file() {
        return Err(ignored::refused(format!("{file} is not in the checkout")));
    }
    Ok(path)
}

fn copies() -> PathBuf {
    std::env::temp_dir().join("refrail-open")
}

/// A read-only copy Open wrote, not the checkout's own file.
pub fn is_copy(path: &Path) -> bool {
    path.starts_with(copies())
}

/// Where the copies go: `<temp>/refrail-open/<repo>/<commit>/<path>`, so a name stays the file's.
fn copy_path(repo: &Path, commit: &str, file: &str) -> PathBuf {
    let name = repo
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".into());
    let mut path = copies().join(name).join(&commit[..commit.len().min(12)]);
    for part in file.split('/') {
        path.push(part);
    }
    path
}

/// A read-only copy of `file` at `commit`, written once (a commit's file never changes).
pub fn copy_at(repo: &Path, commit: &str, file: &str) -> Result<PathBuf, GitError> {
    check_oid(commit)?;
    // The same checks as a file on disk: no `..`, no `.git`, no drive or stream.
    if file.is_empty()
        || file.contains(['\0', '\n', '\\', ':'])
        || file
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == ".." || p.eq_ignore_ascii_case(".git"))
    {
        return Err(ignored::refused(format!("not a path: {file:?}")));
    }
    let path = copy_path(repo, commit, file);
    if path.is_file() {
        return Ok(path);
    }
    let object = format!("{commit}:{file}");
    let size = blob_size(repo, &object)?;
    if size > MAX_COPY {
        return Err(ignored::refused(format!(
            "{file} is {:.1} GB: too big to copy",
            size as f64 / 1024.0 / 1024.0 / 1024.0
        )));
    }
    let failed = |e: io::Error| ignored::refused(format!("cannot write a copy of {file}: {e}"));
    fs::create_dir_all(path.parent().expect("a copy's path has a folder")).map_err(failed)?;
    // Written beside, then renamed, so a copy cut short is never opened.
    let part = path.with_extension(format!("{}.part", extension(file)));
    let mut out = fs::File::create(&part).map_err(failed)?;
    let mut stream = git(["cat-file", "blob", &object])
        .cwd(repo)
        .timeout(git::SLOW)
        .stream()?;
    io::copy(&mut stream, &mut out).map_err(|e| stream.output_error(e.to_string()))?;
    stream.finish()?;
    drop(out);
    let mut perms = fs::metadata(&part).map_err(failed)?.permissions();
    perms.set_readonly(true);
    fs::set_permissions(&part, perms).map_err(failed)?;
    fs::rename(&part, &path).map_err(failed)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    #[test]
    fn opens_the_checkouts_file_or_a_read_only_copy_and_never_code() {
        let sb = Sandbox::new();
        let repo = sb.dir("repo");
        git_ok(&repo, &["init", "-q", "-b", "main"]);
        fs::create_dir(repo.join("docs")).unwrap();
        fs::write(repo.join("docs/plan.txt"), "first").unwrap();
        fs::write(repo.join("run.py"), "print(1)").unwrap();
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
        let first = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        fs::write(repo.join("docs/plan.txt"), "edited, not committed").unwrap();

        // The checkout's own file at the checked-out revision.
        let own = target(&repo, &first, "docs/plan.txt", true).unwrap();
        assert_eq!(fs::read_to_string(&own).unwrap(), "edited, not committed");
        assert!(own.starts_with(fs::canonicalize(&repo).unwrap()) || own.starts_with(&repo));
        // Another revision: a read-only copy of the commit's, the same file each time.
        let copy = target(&repo, &first, "docs/plan.txt", false).unwrap();
        assert_eq!(fs::read_to_string(&copy).unwrap(), "first");
        assert!(fs::metadata(&copy).unwrap().permissions().readonly());
        assert!(copy.ends_with(Path::new("docs").join("plan.txt")));
        assert!(is_copy(&copy) && !is_copy(&own));
        assert_eq!(target(&repo, &first, "docs/plan.txt", false).unwrap(), copy);
        // The checkout is untouched.
        assert_eq!(
            git_ok(&repo, &["status", "--porcelain"]).trim(),
            "M docs/plan.txt"
        );
        // A file the checkout no longer has opens as the commit's copy.
        fs::remove_file(repo.join("docs/plan.txt")).unwrap();
        assert_eq!(target(&repo, &first, "docs/plan.txt", true).unwrap(), copy);
        // Code is refused, so is a path out of the repo.
        let e = target(&repo, &first, "run.py", true)
            .unwrap_err()
            .to_string();
        assert!(e.contains("not .py files"), "{e}");
        assert!(target(&repo, &first, "../x.txt", false).is_err());
        assert!(on_disk(&repo, "run.py").is_ok());
        assert!(on_disk(&repo, "docs/plan.txt").is_err());
        // Clean the copy up: it is read-only.
        let mut perms = fs::metadata(&copy).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&copy, perms).unwrap();
        fs::remove_dir_all(copy_path(&repo, &first, "x").parent().unwrap()).unwrap();
    }
}
