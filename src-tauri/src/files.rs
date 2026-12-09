//! The files of a revision: the tree the Files tab shows and "Go to anything" (Ctrl+K) finds by
//! name, and a file's text as a revision has it. Read only: `git rev-parse`, `git ls-tree` and
//! `git cat-file`.

use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::encoding::{self, Encoding};
use crate::git::{self, GitError, git};
use crate::ops::plans::rev;
use crate::refs::check_oid;

/// Most paths listed; a bigger tree is cut there and says so.
pub const MAX_FILES: usize = 200_000;
/// Trees whose entries are kept, the newest first.
const KEPT: usize = 8;
/// Bytes of a file shown at first; "Show all" reads the rest.
pub const SHOWN: usize = 2 * 1024 * 1024;
/// Characters of a line shown at first: a minified file's lines run to hundreds of thousands.
pub const LONG_LINE: usize = 10_000;
/// Most bytes read even when the whole file is asked for.
pub const MAX_WHOLE: usize = 64 * 1024 * 1024;
/// git's own test for a binary file: a NUL among the first 8,000 bytes.
const PROBE: usize = 8000;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum EntryKind {
    File,
    /// An executable file (mode 100755).
    Exec,
    /// A symbolic link: its blob is the path it points to.
    Link,
    /// A submodule: a commit of another repo, with nothing to read here.
    Module,
    /// A folder git ignores whole, read from disk when it is opened (never in a revision).
    Dir,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TreeEntry {
    pub path: String,
    pub kind: EntryKind,
    /// Bytes; None for a submodule.
    pub size: Option<u64>,
}

/// A revision's files, for the Files tab.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RepoTree {
    /// The commit the revision names, which every file and blame is read at.
    pub commit: String,
    pub tree: String,
    /// Every entry of the tree, recursively, in git's order (folders are their paths' parts).
    pub entries: Vec<TreeEntry>,
    /// The tree had more than [`MAX_FILES`].
    pub cut: bool,
}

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

type Listing = Arc<(Vec<TreeEntry>, bool)>;

/// The entries of the trees read lately, keyed by repo and tree id, so opening a revision or the
/// box again on the same tree costs a `rev-parse`.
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
    let listing = listing(repo, &tree)?;
    Ok(RepoFiles {
        head: Some(head),
        files: listing
            .0
            .iter()
            .filter(|e| e.kind != EntryKind::Module)
            .map(|e| e.path.clone())
            .collect(),
        cut: listing.1,
    })
}

/// The files of the commit `name` names: a branch, a tag, a commit id, `HEAD`.
pub fn repo_tree(repo: &Path, name: &str) -> Result<RepoTree, GitError> {
    let Some(commit) = rev(repo, &format!("{name}^{{commit}}"))? else {
        return Err(GitError::Output {
            command: format!("git rev-parse {name}"),
            message: format!("no commit is named {name}"),
        });
    };
    let tree = rev(repo, &format!("{commit}^{{tree}}"))?.unwrap_or_default();
    let listing = listing(repo, &tree)?;
    Ok(RepoTree {
        commit,
        tree,
        entries: listing.0.clone(),
        cut: listing.1,
    })
}

fn listing(repo: &Path, tree: &str) -> Result<Listing, GitError> {
    {
        let mut kept = KEPT_TREES.lock().unwrap();
        if let Some(at) = kept.iter().position(|(r, t, _)| r == repo && t == tree) {
            let found = kept.remove(at).expect("the position is in range");
            let listing = Arc::clone(&found.2);
            kept.push_front(found);
            return Ok(listing);
        }
    }
    let out = git([
        "ls-tree",
        "-r",
        "-z",
        "--long",
        "--full-tree",
        "--end-of-options",
        tree,
    ])
    .cwd(repo)
    .timeout(git::SLOW)
    .run()?;
    let listing: Listing = Arc::new(parse_ls_tree(&String::from_utf8_lossy(&out)));
    let mut kept = KEPT_TREES.lock().unwrap();
    kept.push_front((repo.to_path_buf(), tree.to_string(), Arc::clone(&listing)));
    kept.truncate(KEPT);
    Ok(listing)
}

/// `ls-tree -r -z --long` entries (`<mode> <type> <oid> <size>\t<path>`, the size padded, `-`
/// for a submodule).
fn parse_ls_tree(text: &str) -> (Vec<TreeEntry>, bool) {
    let mut entries = Vec::new();
    for entry in text.split('\0') {
        let Some((meta, path)) = entry.split_once('\t') else {
            continue;
        };
        let mut meta = meta.split_whitespace();
        let (mode, kind, _oid, size) = (meta.next(), meta.next(), meta.next(), meta.next());
        let kind = match (mode, kind) {
            (_, Some("commit")) => EntryKind::Module,
            (Some("120000"), _) => EntryKind::Link,
            (Some("100755"), _) => EntryKind::Exec,
            (_, Some("blob")) => EntryKind::File,
            _ => continue,
        };
        if entries.len() == MAX_FILES {
            return (entries, true);
        }
        entries.push(TreeEntry {
            path: path.to_string(),
            kind,
            size: size.and_then(|s| s.parse().ok()),
        });
    }
    (entries, false)
}

/// A file's text as a commit has it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FileText {
    /// The blob's bytes.
    pub size: u64,
    /// A NUL among its first 8,000 bytes, as git decides: no lines then. UTF-16 is not binary.
    pub binary: bool,
    /// What the bytes were read as (`encoding::Encoding::name`): guessed, or asked for.
    pub encoding: &'static str,
    /// Decoded, bad bytes replaced, a CR before LF dropped; no empty line after a final newline.
    pub lines: Vec<String>,
    /// Bytes past the part shown (the last part line cut there too); 0 when all of it is.
    pub left_out: u64,
    /// Lines cut to their first [`LONG_LINE`] characters.
    pub long_lines: usize,
    /// It starts with SQLite's header: the viewer opens it as a database, whatever its name.
    pub database: bool,
}

/// `path` at `commit`: its first [`SHOWN`] bytes with each line cut to [`LONG_LINE`]
/// characters, or with `whole` all of it up to [`MAX_WHOLE`]; read in `encoding`, or in the one
/// its bytes suggest.
pub fn file_text(
    repo: &Path,
    commit: &str,
    path: &str,
    whole: bool,
    encoding: Option<Encoding>,
) -> Result<FileText, GitError> {
    check_oid(commit)?;
    let limit = if whole { MAX_WHOLE } else { SHOWN };
    let object = format!("{commit}:{path}");
    let mut stream = git(["cat-file", "blob", &object])
        .cwd(repo)
        .timeout(git::SLOW)
        .stream()?;
    let mut bytes = Vec::new();
    (&mut stream)
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| stream.output_error(e.to_string()))?;
    let size = if bytes.len() > limit {
        // Dropping the stream stops git; the size comes from the object's header.
        drop(stream);
        git(["cat-file", "-s", &object])
            .cwd(repo)
            .text()?
            .trim()
            .parse()
            .unwrap_or(bytes.len() as u64)
    } else {
        stream.finish()?;
        bytes.len() as u64
    };
    Ok(text_of(bytes, size, limit, !whole, encoding))
}

/// The lines of a blob's first `limit` bytes, out of `size`, read in `asked` or as they suggest.
pub(crate) fn text_of(
    mut bytes: Vec<u8>,
    size: u64,
    limit: usize,
    cut_lines: bool,
    asked: Option<Encoding>,
) -> FileText {
    let encoding = asked.unwrap_or_else(|| encoding::guess(&bytes[..bytes.len().min(limit)]));
    let binary = !encoding.wide() && bytes[..bytes.len().min(PROBE)].contains(&0);
    let database = bytes.starts_with(crate::dbview::HEADER);
    let cut = bytes.len() > limit;
    if cut {
        bytes.truncate(limit);
        // The part ends at its last whole line, so no character is split in two (a part with no
        // newline at all is shown as it is). UTF-16 ends at a newline's two bytes.
        let end = if encoding.wide() {
            let newline: [u8; 2] = if encoding == Encoding::Utf16Le {
                [b'\n', 0]
            } else {
                [0, b'\n']
            };
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .rposition(|p| *p == newline)
                .map(|at| 2 * at + 2)
        } else {
            bytes.iter().rposition(|&b| b == b'\n').map(|at| at + 1)
        };
        if let Some(end) = end {
            bytes.truncate(end);
        }
    }
    let left_out = size.saturating_sub(bytes.len() as u64);
    if binary {
        return FileText {
            size,
            binary,
            encoding: encoding.name(),
            lines: Vec::new(),
            left_out: 0,
            long_lines: 0,
            database,
        };
    }
    let text = encoding::decode(&bytes, encoding);
    let body = text.strip_suffix('\n').unwrap_or(&text);
    let mut long_lines = 0;
    let lines = if text.is_empty() {
        Vec::new()
    } else {
        body.split('\n')
            .map(|l| {
                let l = l.strip_suffix('\r').unwrap_or(l);
                match l.char_indices().nth(LONG_LINE) {
                    Some((at, _)) if cut_lines => {
                        long_lines += 1;
                        l[..at].to_string()
                    }
                    _ => l.to_string(),
                }
            })
            .collect()
    };
    FileText {
        size,
        binary,
        encoding: encoding.name(),
        lines,
        left_out: if cut { left_out } else { 0 },
        long_lines,
        database,
    }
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
    fn lists_a_revisions_tree_with_kinds_and_sizes() {
        let sb = Sandbox::new();
        let repo = sb.repo("theta");
        let first = sb.commit_at(
            &repo,
            &[
                ("app/marks.py", "PASS = 50\n"),
                ("docs/оцінки.md", "оцінки\n"),
            ],
            "feat: files",
            (1_700_000_100, "+0000"),
            None,
        );
        // A symlink, an executable and a submodule, written to the index as git stores them.
        std::fs::write(repo.join("target.tmp"), "app/marks.py").unwrap();
        let link = git_ok(&repo, &["hash-object", "-w", "target.tmp"])
            .trim()
            .to_string();
        std::fs::remove_file(repo.join("target.tmp")).unwrap();
        git_ok(
            &repo,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("120000,{link},marks-link"),
            ],
        );
        std::fs::write(repo.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
        git_ok(&repo, &["add", "run.sh"]);
        git_ok(&repo, &["update-index", "--chmod=+x", "run.sh"]);
        git_ok(
            &repo,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{first},vendor/lib"),
            ],
        );
        sb.git_timed(&repo, &["commit", "-q", "-m", "chore: kinds"]);
        git_ok(&repo, &["tag", "v1"]);
        sb.commit(&repo, "later.txt", "feat: later");

        let at_tag = repo_tree(&repo, "v1").unwrap();
        let tagged = git_ok(&repo, &["rev-parse", "v1^{commit}"])
            .trim()
            .to_string();
        assert_eq!(at_tag.commit, tagged);
        let kinds: Vec<(&str, EntryKind, Option<u64>)> = at_tag
            .entries
            .iter()
            .map(|e| (e.path.as_str(), e.kind, e.size))
            .collect();
        assert_eq!(
            kinds,
            [
                ("README.md", EntryKind::File, Some(8)),
                ("app/marks.py", EntryKind::File, Some(10)),
                ("docs/оцінки.md", EntryKind::File, Some(13)),
                ("marks-link", EntryKind::Link, Some(12)),
                ("run.sh", EntryKind::Exec, Some(18)),
                ("vendor/lib", EntryKind::Module, None),
            ]
        );
        // A branch's name reads its tip; the tag stays where it was.
        let main = repo_tree(&repo, "main").unwrap();
        assert!(main.entries.iter().any(|e| e.path == "later.txt"));
        assert_ne!(main.commit, at_tag.commit);
        // A name that is not a revision, and one that looks like an option.
        assert!(repo_tree(&repo, "no-such-branch").is_err());
        assert!(repo_tree(&repo, "--all").is_err());
    }

    #[test]
    fn reads_a_files_text_as_a_commit_has_it() {
        let sb = Sandbox::new();
        let repo = sb.repo("theta");
        // commit_at deletes a file given no content, so the empty one is added here.
        std::fs::write(repo.join("empty.txt"), "").unwrap();
        git_ok(&repo, &["add", "empty.txt"]);
        let first = sb.commit_at(
            &repo,
            &[
                ("crlf.txt", "one\r\ntwo\r\n"),
                ("no end.txt", "last line"),
                ("оцінки.md", "оцінки\n"),
            ],
            "feat: texts",
            (1_700_000_100, "+0000"),
            None,
        );
        let read = |path: &str| file_text(&repo, &first, path, false, None).unwrap();
        assert_eq!(read("crlf.txt").lines, ["one", "two"]);
        assert_eq!(read("crlf.txt").size, 10);
        assert_eq!(read("no end.txt").lines, ["last line"]);
        assert!(read("empty.txt").lines.is_empty());
        assert_eq!(read("оцінки.md").lines, ["оцінки"]);
        assert_eq!(read("оцінки.md").left_out, 0);
        // Not at that commit, and not a commit id.
        assert!(file_text(&repo, &first, "missing.txt", false, None).is_err());
        assert!(file_text(&repo, "main", "crlf.txt", false, None).is_err());

        // A big file: the first part, cut at a whole line, then all of it on request.
        let line = "x".repeat(99);
        let big: String = (0..SHOWN / 100 + 50).map(|_| format!("{line}\n")).collect();
        let bytes = big.len() as u64;
        let second = sb.commit_at(
            &repo,
            &[("big.txt", big.as_str()), ("bin.dat", "PNG\0\u{1}rest")],
            "feat: big",
            (1_700_000_200, "+0000"),
            None,
        );
        let part = file_text(&repo, &second, "big.txt", false, None).unwrap();
        assert_eq!(part.size, bytes);
        assert_eq!(part.lines.len(), SHOWN / 100);
        assert_eq!(part.left_out, bytes - (SHOWN / 100 * 100) as u64);
        let all = file_text(&repo, &second, "big.txt", true, None).unwrap();
        assert_eq!((all.lines.len(), all.left_out), (SHOWN / 100 + 50, 0));
        let bin = file_text(&repo, &second, "bin.dat", false, None).unwrap();
        assert!(bin.binary);
        assert!(bin.lines.is_empty());
    }

    #[test]
    fn reads_windows_1251_and_utf_16_and_what_is_asked() {
        // An EDBO export: Windows-1251, semicolons, CRLF.
        let csv =
            b"\xcf\xb2\xc1;\xc1\xe0\xeb\r\n\xb2\xe2\xe0\xed\xe5\xed\xea\xee;180,5\r\n".to_vec();
        let text = text_of(csv.clone(), 25, SHOWN, true, None);
        assert_eq!((text.encoding, text.binary), ("windows-1251", false));
        assert_eq!(text.lines, ["ПІБ;Бал", "Іваненко;180,5"]);
        let asked = text_of(csv, 25, SHOWN, true, Some(Encoding::Windows1252));
        assert_eq!(asked.lines[0], "Ï²Á;Áàë");
        // UTF-16 has NULs but is text; its byte-order mark is left out.
        let wide: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain("a,b\nв,г\n".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        let text = text_of(wide.clone(), wide.len() as u64, SHOWN, true, None);
        assert_eq!((text.encoding, text.binary), ("utf-16le", false));
        assert_eq!(text.lines, ["a,b", "в,г"]);
        // Cut after a newline's two bytes, never between a character's.
        let part = text_of(wide.clone(), wide.len() as u64, 11, true, None);
        assert_eq!(
            (part.lines.as_slice(), part.left_out),
            (&["a,b".to_string()][..], 8)
        );
        // A UTF-8 byte-order mark is named and left out.
        let bom = text_of(b"\xEF\xBB\xBFid\n".to_vec(), 6, SHOWN, true, None);
        assert_eq!(
            (bom.encoding, bom.lines.as_slice()),
            ("utf-8-bom", &["id".to_string()][..])
        );
    }

    #[test]
    fn cuts_long_lines_and_mends_bad_bytes() {
        let long = format!("{}\nshort\n", "é".repeat(LONG_LINE + 5));
        let text = text_of(long.into_bytes(), 0, SHOWN, true, None);
        assert_eq!(text.long_lines, 1);
        assert_eq!(text.lines[0].chars().count(), LONG_LINE);
        assert_eq!(text.lines[1], "short");
        let whole = text_of(
            format!("{}\n", "a".repeat(LONG_LINE + 1)).into_bytes(),
            0,
            SHOWN,
            false,
            None,
        );
        assert_eq!((whole.long_lines, whole.lines[0].len()), (0, LONG_LINE + 1));
        let bad = text_of(
            b"ok\n\xff\xfe end\n".to_vec(),
            9,
            SHOWN,
            true,
            Some(Encoding::Utf8),
        );
        assert_eq!(bad.lines, ["ok", "\u{fffd}\u{fffd} end"]);
        assert_eq!(bad.encoding, "utf-8");
        // Cut in the middle of a line with no newline before the limit: that part is shown.
        let one = text_of(b"abcdef".to_vec(), 6, 4, true, None);
        assert_eq!(
            (one.lines.as_slice(), one.left_out),
            (&["abcd".to_string()][..], 2)
        );
    }

    #[test]
    fn cuts_a_huge_tree() {
        let text: String = (0..MAX_FILES + 2)
            .map(|i| format!("100644 blob {i:040x}      12\tf{i}\0"))
            .collect();
        let (entries, cut) = parse_ls_tree(&text);
        assert!(cut);
        assert_eq!(entries.len(), MAX_FILES);
        assert_eq!(entries[0].path, "f0");
        assert_eq!(entries[0].size, Some(12));
        let (entries, cut) = parse_ls_tree(concat!(
            "160000 commit abc       -\tvendor/lib\0",
            "120000 blob def      3\tlink\0"
        ));
        assert!(!cut);
        assert_eq!(
            entries,
            [
                TreeEntry {
                    path: "vendor/lib".into(),
                    kind: EntryKind::Module,
                    size: None
                },
                TreeEntry {
                    path: "link".into(),
                    kind: EntryKind::Link,
                    size: Some(3)
                }
            ]
        );
    }
}
