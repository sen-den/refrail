//! The files of a checkout's HEAD, which "Go to anything" (Ctrl+K) finds by name. Read only:
//! `git rev-parse` and `git ls-tree`.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::git::{self, GitError, git};
use crate::ops::plans::rev;

/// Most paths listed; a bigger tree is cut there and says so.
pub const MAX_FILES: usize = 200_000;
/// Trees whose paths are kept, the newest first.
const KEPT: usize = 8;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RepoFiles {
    /// HEAD's commit, which a file's History starts from; None before the first commit.
    pub head: Option<String>,
    /// Every file of HEAD's tree (symlinks too), in git's order. Submodules are left out: they
    /// are another repo's history.
    pub files: Vec<String>,
    /// The tree had more than [`MAX_FILES`].
    pub cut: bool,
}

type Listing = (Arc<Vec<String>>, bool);

/// The paths of the trees read lately, keyed by repo and tree id, so opening the box again on
/// the same HEAD costs one `rev-parse`.
static KEPT_TREES: Mutex<VecDeque<(PathBuf, String, Listing)>> = Mutex::new(VecDeque::new());

/// The files of `repo`'s HEAD.
pub fn repo_files(repo: &Path) -> Result<RepoFiles, GitError> {
    let Some(head) = rev(repo, "HEAD^{commit}")? else {
        return Ok(RepoFiles {
            head: None,
            files: Vec::new(),
            cut: false,
        });
    };
    let tree = rev(repo, &format!("{head}^{{tree}}"))?.unwrap_or_default();
    let (files, cut) = listing(repo, &tree)?;
    Ok(RepoFiles {
        head: Some(head),
        files: files.as_ref().clone(),
        cut,
    })
}

fn listing(repo: &Path, tree: &str) -> Result<Listing, GitError> {
    {
        let mut kept = KEPT_TREES.lock().unwrap();
        if let Some(at) = kept.iter().position(|(r, t, _)| r == repo && t == tree) {
            let found = kept.remove(at).expect("the position is in range");
            let listing = found.2.clone();
            kept.push_front(found);
            return Ok(listing);
        }
    }
    let out = git([
        "ls-tree",
        "-r",
        "-z",
        "--full-tree",
        "--end-of-options",
        tree,
    ])
    .cwd(repo)
    .timeout(git::SLOW)
    .run()?;
    let (files, cut) = parse_ls_tree(&String::from_utf8_lossy(&out));
    let listing: Listing = (Arc::new(files), cut);
    let mut kept = KEPT_TREES.lock().unwrap();
    kept.push_front((repo.to_path_buf(), tree.to_string(), listing.clone()));
    kept.truncate(KEPT);
    Ok(listing)
}

/// `ls-tree -r -z` entries (`<mode> <type> <oid>\t<path>`) to paths, submodules left out.
fn parse_ls_tree(text: &str) -> (Vec<String>, bool) {
    let mut files = Vec::new();
    for entry in text.split('\0') {
        let Some((meta, path)) = entry.split_once('\t') else {
            continue;
        };
        if meta.split(' ').nth(1) != Some("blob") {
            continue;
        }
        if files.len() == MAX_FILES {
            return (files, true);
        }
        files.push(path.to_string());
    }
    (files, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    #[test]
    fn lists_heads_files_with_spaces_and_cyrillic_but_no_submodule() {
        let sb = Sandbox::new();
        let empty = sb.dir("empty");
        git_ok(&empty, &["init", "-q", "-b", "main"]);
        assert_eq!(
            repo_files(&empty).unwrap(),
            RepoFiles {
                head: None,
                files: Vec::new(),
                cut: false
            }
        );

        let repo = sb.repo("theta");
        let first = sb.commit_at(
            &repo,
            &[
                ("app/marks.py", "PASS = 50\n"),
                ("docs/the retake rules.md", "three tries\n"),
                ("docs/оцінки.md", "оцінки\n"),
            ],
            "feat: files",
            (1_700_000_100, "+0000"),
            None,
        );
        // A submodule's entry: a gitlink, as `git submodule add` leaves it in the tree.
        git_ok(
            &repo,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{first},vendor/lib"),
            ],
        );
        sb.git_timed(&repo, &["commit", "-q", "-m", "chore: vendor/lib"]);
        let head = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        // The working tree's own paths do not count: only HEAD's tree.
        std::fs::write(repo.join("untracked.txt"), "x").unwrap();

        let found = repo_files(&repo).unwrap();
        assert_eq!(found.head.as_deref(), Some(head.as_str()));
        assert!(!found.cut);
        assert_eq!(
            found.files,
            [
                "README.md",
                "app/marks.py",
                "docs/the retake rules.md",
                "docs/оцінки.md"
            ]
        );
        // Asked again on the same tree: the kept list, the same answer.
        assert_eq!(repo_files(&repo).unwrap(), found);
        // From a subfolder too, the whole tree.
        assert_eq!(repo_files(&repo.join("docs")).unwrap().files, found.files);
    }

    #[test]
    fn cuts_a_huge_tree() {
        let text: String = (0..MAX_FILES + 2)
            .map(|i| format!("100644 blob {i:040x}\tf{i}\0"))
            .collect();
        let (files, cut) = parse_ls_tree(&text);
        assert!(cut);
        assert_eq!(files.len(), MAX_FILES);
        assert_eq!(files[0], "f0");
        let (files, cut) = parse_ls_tree(concat!(
            "160000 commit abc\tvendor/lib\0",
            "120000 blob def\tlink\0"
        ));
        assert_eq!((files, cut), (vec!["link".to_string()], false));
    }
}
