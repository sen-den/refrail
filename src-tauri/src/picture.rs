//! A picture's bytes at one side of a diff, so a changed png, jpg, gif, webp, bmp, ico or svg
//! shows both versions instead of "Binary file". Read only: `git cat-file` at the commit the side
//! is read at (the same commit blame and line links use).

use std::path::Path;

use crate::blame::{self, SectionFile};
use crate::diff::DiffSpec;
use crate::git::{GitError, git};

/// Bytes shown at most per side.
pub const MAX_BYTES: u64 = 10 * 1024 * 1024;

/// The file types shown as pictures, by extension.
pub const EXTENSIONS: [&str; 8] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "svg"];

pub fn is_picture(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

fn refused(message: String) -> GitError {
    GitError::Output {
        command: "refrail".into(),
        message,
    }
}

/// One side's picture.
#[derive(Debug, PartialEq)]
pub enum Picture {
    /// The side has no commit: a root commit's left side.
    Absent,
    /// Over `MAX_BYTES`, with its size.
    TooBig(u64),
    Bytes(Vec<u8>),
}

/// What the viewer says instead of a picture over the cap.
pub fn too_big(size: u64) -> String {
    format!("Too big to show ({:.1} MB)", size as f64 / 1024.0 / 1024.0)
}

/// The picture at `path` on one side (`left` false: the right side) of a section of `spec`'s
/// diff. A path the side's commit does not have is an error: the viewer asks only for the sides
/// the patch names.
pub fn at_side(
    repo: &Path,
    spec: &DiffSpec,
    sections: &[SectionFile],
    section: usize,
    left: bool,
    path: &str,
) -> Result<Picture, GitError> {
    if !is_picture(path) {
        return Err(refused(format!("not a picture: {path}")));
    }
    if path.is_empty() || path.contains(['\0', '\n']) {
        return Err(refused(format!("not a path: {path:?}")));
    }
    // A worktree's right side is the file on disk.
    if let (DiffSpec::Worktree { path: worktree }, false) = (spec, left) {
        return Ok(
            match crate::worktree::read_on_disk(repo, worktree, path, MAX_BYTES)? {
                Ok(bytes) => Picture::Bytes(bytes),
                Err(size) => Picture::TooBig(size),
            },
        );
    }
    let sides = blame::diff_sides(repo, spec, sections)?;
    let Some((l, r)) = sides.get(section) else {
        return Err(refused(format!("no section {section}")));
    };
    let Some(commit) = (if left { l } else { r }) else {
        return Ok(Picture::Absent);
    };
    read(repo, commit, path)
}

/// The picture at `path` in a commit, for the Files tab.
pub fn at_commit(repo: &Path, commit: &str, path: &str) -> Result<Picture, GitError> {
    if !is_picture(path) {
        return Err(refused(format!("not a picture: {path}")));
    }
    if path.is_empty() || path.contains(['\0', '\n']) {
        return Err(refused(format!("not a path: {path:?}")));
    }
    if commit.is_empty() || commit.starts_with('-') || commit.contains(['\0', '\n', ':']) {
        return Err(refused(format!("not a revision: {commit:?}")));
    }
    read(repo, commit, path)
}

/// The blob at `commit:path`, unless it is over the cap.
fn read(repo: &Path, commit: &str, path: &str) -> Result<Picture, GitError> {
    let object = format!("{commit}:{path}");
    let size: u64 = git(["cat-file", "-s", &object])
        .cwd(repo)
        .text()?
        .trim()
        .parse()
        .map_err(|_| refused(format!("no size for {object}")))?;
    if size > MAX_BYTES {
        return Ok(Picture::TooBig(size));
    }
    git(["cat-file", "blob", &object])
        .cwd(repo)
        .run()
        .map(Picture::Bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    fn file(old: Option<&str>, new: Option<&str>) -> [SectionFile; 1] {
        [SectionFile {
            oid: None,
            old_path: old.map(String::from),
            new_path: new.map(String::from),
        }]
    }

    #[test]
    fn reads_a_picture_at_a_commit_and_refuses_options_and_text() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        let bytes: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
        std::fs::create_dir_all(repo.join("assets")).unwrap();
        std::fs::write(repo.join("assets/logo.png"), &bytes).unwrap();
        git_ok(&repo, &["add", "-A"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "logo"]);
        match at_commit(&repo, "HEAD", "assets/logo.png").unwrap() {
            Picture::Bytes(b) => assert_eq!(b, bytes),
            _ => panic!("expected the bytes"),
        }
        assert!(at_commit(&repo, "HEAD~1", "assets/logo.png").is_err());
        assert!(at_commit(&repo, "--output=x", "assets/logo.png").is_err());
        assert!(at_commit(&repo, "HEAD", "README.md").is_err());
    }

    #[test]
    fn reads_each_sides_picture_and_refuses_the_rest() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        let before: Vec<u8> = (0..=255u8).cycle().take(3000).collect();
        let after: Vec<u8> = before.iter().map(|b| b.wrapping_add(7)).collect();
        std::fs::write(repo.join("logo.png"), &before).unwrap();
        std::fs::write(repo.join("old.gif"), b"GIF89a").unwrap();
        git_ok(&repo, &["add", "-A"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "pictures"]);
        std::fs::write(repo.join("logo.png"), &after).unwrap();
        std::fs::write(repo.join("chart.svg"), "<svg/>").unwrap();
        std::fs::remove_file(repo.join("old.gif")).unwrap();
        git_ok(&repo, &["add", "-A"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "changed"]);
        let head = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        let spec = DiffSpec::Commits { oids: vec![head] };

        let png = file(Some("logo.png"), Some("logo.png"));
        assert_eq!(
            at_side(&repo, &spec, &png, 0, true, "logo.png").unwrap(),
            Picture::Bytes(before)
        );
        assert_eq!(
            at_side(&repo, &spec, &png, 0, false, "logo.png").unwrap(),
            Picture::Bytes(after)
        );
        let svg = file(None, Some("chart.svg"));
        assert_eq!(
            at_side(&repo, &spec, &svg, 0, false, "chart.svg").unwrap(),
            Picture::Bytes(b"<svg/>".to_vec())
        );
        // An added picture has no left side in git; a deleted one no right side.
        assert!(at_side(&repo, &spec, &svg, 0, true, "chart.svg").is_err());
        let gif = file(Some("old.gif"), None);
        assert_eq!(
            at_side(&repo, &spec, &gif, 0, true, "old.gif").unwrap(),
            Picture::Bytes(b"GIF89a".to_vec())
        );
        assert!(at_side(&repo, &spec, &gif, 0, false, "old.gif").is_err());
        // Only pictures, only real sections.
        assert!(at_side(&repo, &spec, &png, 0, false, "README.md").is_err());
        assert!(at_side(&repo, &spec, &png, 1, false, "logo.png").is_err());

        // A root commit's left side has no commit at all.
        let root = git_ok(&repo, &["rev-list", "--max-parents=0", "HEAD"])
            .trim()
            .to_string();
        let first = DiffSpec::Commits { oids: vec![root] };
        assert_eq!(
            at_side(&repo, &first, &png, 0, true, "logo.png").unwrap(),
            Picture::Absent
        );
    }

    #[test]
    fn refuses_a_picture_over_the_cap() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        let big = vec![0u8; (MAX_BYTES + 1) as usize];
        std::fs::write(repo.join("big.png"), &big).unwrap();
        git_ok(&repo, &["add", "-A"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "big"]);
        let head = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        let spec = DiffSpec::Commits { oids: vec![head] };
        let side = at_side(
            &repo,
            &spec,
            &file(None, Some("big.png")),
            0,
            false,
            "big.png",
        )
        .unwrap();
        assert_eq!(side, Picture::TooBig(MAX_BYTES + 1));
        assert_eq!(too_big(MAX_BYTES + 1), "Too big to show (10.0 MB)");
    }

    #[test]
    fn knows_pictures_by_extension() {
        assert!(is_picture("img/Logo.PNG"));
        assert!(is_picture("a.b/c.svg"));
        assert!(!is_picture("png"));
        assert!(!is_picture("img.png/readme"));
        assert!(!is_picture("notes.txt"));
    }
}
