//! The files git ignores in a checkout, which the Files tab shows beside the checked-out
//! revision's tree. Read only: git lists them (`git ls-files --others --ignored
//! --exclude-standard --directory`, so a folder ignored whole is one entry), a folder is read
//! from disk when it is opened, and a file is read from disk once `git check-ignore` says git
//! ignores it. Nothing is read outside the checkout or inside `.git`.

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::encoding::Encoding;
use crate::files::{self, EntryKind, FileText, TreeEntry};
use crate::git::{self, GitError, git};
use crate::picture::{self, Picture};

/// Most entries listed, at the top or in one folder.
pub const MAX_IGNORED: usize = 20_000;

/// Ignored files and folders, their paths from the checkout's top folder.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Ignored {
    /// Files, and folders ignored whole (`EntryKind::Dir`, read when opened).
    pub entries: Vec<TreeEntry>,
    /// There were more than [`MAX_IGNORED`].
    pub cut: bool,
}

const NONE: Ignored = Ignored {
    entries: Vec::new(),
    cut: false,
};

pub(crate) fn refused(message: String) -> GitError {
    GitError::Output {
        command: "refrail".into(),
        message,
    }
}

/// The checkout's top folder.
pub(crate) fn top(repo: &Path) -> Result<PathBuf, GitError> {
    let out = git(["rev-parse", "--show-toplevel"]).cwd(repo).text()?;
    Ok(PathBuf::from(out.trim_end_matches(['\r', '\n'])))
}

/// What git ignores in `repo`'s checkout; nothing for a bare repo.
pub fn listing(repo: &Path) -> Result<Ignored, GitError> {
    let top = match top(repo) {
        Ok(top) => top,
        // A bare repo has no working tree to ignore files in.
        Err(GitError::Failed { .. }) => return Ok(NONE),
        Err(e) => return Err(e),
    };
    let out = git([
        "ls-files",
        "-z",
        "--others",
        "--ignored",
        "--exclude-standard",
        "--directory",
    ])
    .cwd(&top)
    .timeout(git::SLOW)
    .run()?;
    let text = String::from_utf8_lossy(&out);
    let mut entries = Vec::new();
    for path in text.split('\0').filter(|p| !p.is_empty()) {
        if entries.len() == MAX_IGNORED {
            return Ok(Ignored { entries, cut: true });
        }
        entries.push(match path.strip_suffix('/') {
            Some(dir) => TreeEntry {
                path: dir.to_string(),
                kind: EntryKind::Dir,
                size: None,
            },
            None => entry_of(&top, path),
        });
    }
    // A folder that holds only ignored files comes as `logs/` and as each of its files too: its
    // files are listed already, so it is no folder to read.
    let listed: HashSet<String> = entries
        .iter()
        .filter(|e| e.kind != EntryKind::Dir)
        .flat_map(|e| {
            e.path
                .match_indices('/')
                .map(|(at, _)| e.path[..at].to_string())
        })
        .collect();
    entries.retain(|e| e.kind != EntryKind::Dir || !listed.contains(&e.path));
    Ok(Ignored {
        entries,
        cut: false,
    })
}

/// What an ignored folder holds, read from disk: everything in it is ignored too.
pub fn folder(repo: &Path, dir: &str) -> Result<Ignored, GitError> {
    let top = top(repo)?;
    let path = inside(&top, dir)?;
    ignored_by_git(&top, dir)?;
    let items = fs::read_dir(&path).map_err(|e| refused(format!("cannot read {dir}: {e}")))?;
    let mut entries = Vec::new();
    for item in items.flatten() {
        if entries.len() == MAX_IGNORED {
            return Ok(Ignored { entries, cut: true });
        }
        let name = item.file_name().to_string_lossy().to_string();
        entries.push(entry_of(&top, &format!("{dir}/{name}")));
    }
    Ok(Ignored {
        entries,
        cut: false,
    })
}

/// An ignored file's text as it is on disk, cut as [`files::file_text`] cuts a revision's.
pub fn text(
    repo: &Path,
    file: &str,
    whole: bool,
    encoding: Option<Encoding>,
) -> Result<FileText, GitError> {
    let top = top(repo)?;
    let path = inside(&top, file)?;
    ignored_by_git(&top, file)?;
    let size = file_size(&path, file)?;
    let limit = if whole {
        files::MAX_WHOLE
    } else {
        files::SHOWN
    };
    let mut bytes = Vec::new();
    fs::File::open(&path)
        .and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| refused(format!("cannot read {file}: {e}")))?;
    Ok(files::text_of(bytes, size, limit, !whole, encoding))
}

/// An ignored picture's bytes as they are on disk, unless they are over the cap.
pub fn picture(repo: &Path, file: &str) -> Result<Picture, GitError> {
    if !picture::is_picture(file) {
        return Err(refused(format!("not a picture: {file}")));
    }
    let top = top(repo)?;
    let path = inside(&top, file)?;
    ignored_by_git(&top, file)?;
    let size = file_size(&path, file)?;
    if size > picture::MAX_BYTES {
        return Ok(Picture::TooBig(size));
    }
    fs::read(&path)
        .map(Picture::Bytes)
        .map_err(|e| refused(format!("cannot read {file}: {e}")))
}

pub(crate) fn file_size(path: &Path, file: &str) -> Result<u64, GitError> {
    let meta = fs::metadata(path).map_err(|e| refused(format!("cannot read {file}: {e}")))?;
    if !meta.is_file() {
        return Err(refused(format!("not a file: {file}")));
    }
    Ok(meta.len())
}

/// An entry for `rel` as the disk has it: a folder, a symbolic link, or a file with its size.
fn entry_of(top: &Path, rel: &str) -> TreeEntry {
    let (kind, size) = match fs::symlink_metadata(top.join(rel)) {
        Ok(m) if m.file_type().is_symlink() => (EntryKind::Link, Some(m.len())),
        Ok(m) if m.is_dir() => (EntryKind::Dir, None),
        Ok(m) => (EntryKind::File, Some(m.len())),
        Err(_) => (EntryKind::File, None),
    };
    TreeEntry {
        path: rel.to_string(),
        kind,
        size,
    }
}

/// `rel` (a path from the top, with `/`) on disk, once it is plainly inside the checkout: no
/// `..`, no `.git`, no drive or stream, and where links lead still inside.
pub(crate) fn inside(top: &Path, rel: &str) -> Result<PathBuf, GitError> {
    let plain = !rel.is_empty()
        && !rel.contains(['\0', '\n', '\\', ':'])
        && rel
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.eq_ignore_ascii_case(".git"));
    if !plain {
        return Err(refused(format!("not a path in the checkout: {rel:?}")));
    }
    let real = fs::canonicalize(top.join(rel)).map_err(|e| refused(format!("{rel}: {e}")))?;
    let real_top = fs::canonicalize(top).map_err(|e| refused(format!("the checkout: {e}")))?;
    if !real.starts_with(&real_top) {
        return Err(refused(format!("{rel} leads out of the checkout")));
    }
    Ok(real)
}

/// git ignores `rel` (a tracked file never is): `git check-ignore`, which also says so for a
/// path inside an ignored folder.
pub(crate) fn ignored_by_git(top: &Path, rel: &str) -> Result<(), GitError> {
    match git(["check-ignore", "-q", "--", rel]).cwd(top).run() {
        Ok(_) => Ok(()),
        Err(GitError::Failed { code: Some(1), .. }) => {
            Err(refused(format!("git does not ignore {rel}")))
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Sandbox;

    fn kinds(found: &Ignored) -> Vec<(String, EntryKind, Option<u64>)> {
        let mut out: Vec<_> = found
            .entries
            .iter()
            .map(|e| (e.path.clone(), e.kind, e.size))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    #[test]
    fn lists_reads_and_refuses_ignored_files() {
        let sb = Sandbox::new();
        let repo = sb.repo("theta");
        // A tracked file that a pattern matches stays tracked: it is not ignored.
        sb.commit_at(
            &repo,
            &[("kept.log", "kept\n"), ("app/main.py", "print(1)\n")],
            "feat: files",
            (1_700_000_100, "+0000"),
            None,
        );
        sb.commit_at(
            &repo,
            &[(".gitignore", "node_modules/\n*.log\n.env\n")],
            "chore: ignore",
            (1_700_000_200, "+0000"),
            None,
        );
        let write = |rel: &str, body: &[u8]| {
            let path = repo.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };
        write(".env", b"SECRET=1\n");
        write("app/debug.log", b"one\ntwo\n");
        write("node_modules/pkg/index.js", b"export {};\n");
        write("node_modules/pkg/logo.png", b"\x89PNG\r\n\x1a\n\0");
        write("notes.txt", b"untracked, not ignored\n");
        // A folder holding only ignored files: git lists it and its files; the files are kept.
        write("logs/a.log", b"a\n");
        write("logs/b.log", b"bb\n");

        let found = listing(&repo).unwrap();
        assert!(!found.cut);
        assert_eq!(
            kinds(&found),
            [
                (".env".to_string(), EntryKind::File, Some(9)),
                ("app/debug.log".to_string(), EntryKind::File, Some(8)),
                ("logs/a.log".to_string(), EntryKind::File, Some(2)),
                ("logs/b.log".to_string(), EntryKind::File, Some(3)),
                ("node_modules".to_string(), EntryKind::Dir, None),
            ]
        );
        // From a subfolder too, paths from the top.
        assert_eq!(kinds(&listing(&repo.join("app")).unwrap()), kinds(&found));

        assert_eq!(
            kinds(&folder(&repo, "node_modules").unwrap()),
            [("node_modules/pkg".to_string(), EntryKind::Dir, None)]
        );
        assert_eq!(
            kinds(&folder(&repo, "node_modules/pkg").unwrap()),
            [
                (
                    "node_modules/pkg/index.js".to_string(),
                    EntryKind::File,
                    Some(11)
                ),
                (
                    "node_modules/pkg/logo.png".to_string(),
                    EntryKind::File,
                    Some(9)
                ),
            ]
        );

        assert_eq!(
            text(&repo, ".env", false, None).unwrap().lines,
            ["SECRET=1"]
        );
        assert_eq!(
            text(&repo, "node_modules/pkg/index.js", false, None)
                .unwrap()
                .lines,
            ["export {};"]
        );
        assert!(
            text(&repo, "node_modules/pkg/logo.png", false, None)
                .unwrap()
                .binary
        );
        assert_eq!(
            picture(&repo, "node_modules/pkg/logo.png").unwrap(),
            Picture::Bytes(b"\x89PNG\r\n\x1a\n\0".to_vec())
        );

        // Not ignored: untracked, tracked though a pattern matches, a folder that is not.
        for rel in ["notes.txt", "kept.log", "app/main.py", "README.md"] {
            let e = text(&repo, rel, false, None).unwrap_err().to_string();
            assert!(e.contains("does not ignore"), "{rel}: {e}");
        }
        assert!(folder(&repo, "app").is_err());
        // Never outside the checkout, inside .git, or by a way round.
        write("../outside.log", b"no\n");
        for rel in [
            "../outside.log",
            "app/../.env",
            "./.env",
            ".git/config",
            ".GIT/config",
            "",
            "/etc/passwd",
            "C:/Windows/win.ini",
            "app\\debug.log",
        ] {
            assert!(text(&repo, rel, false, None).is_err(), "{rel}");
        }
        assert!(folder(&repo, ".git").is_err());
        assert!(picture(&repo, ".env").is_err());
        assert!(text(&repo, "missing.log", false, None).is_err());
    }

    #[test]
    fn a_bare_repo_ignores_nothing() {
        let sb = Sandbox::new();
        let bare = sb.bare("origin.git");
        assert_eq!(listing(&bare).unwrap(), NONE);
    }
}
