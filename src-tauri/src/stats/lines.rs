//! Each commit's changed lines, for churn: per file, a hash of every line added and removed.
//!
//! Read by `git log -p --unified=0 -w` (a whitespace-only change is no change), once per commit,
//! and cached in the store. A line's hash ignores all its whitespace; lines with no letter or
//! digit (`}`, `);`, blank) are left out, as they match anything. A line a commit removes in
//! one place and adds in another, in the same file or another, moved: both are dropped.

use std::collections::HashMap;
use std::path::Path;

use crate::code::blame::skipped;
use crate::git::{self, GitError, git};
use crate::store::Store;

/// Commits per `git log -p` call: patches are bigger than line counts.
const BATCH: usize = 200;

/// The lines one commit changed in one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLines {
    pub path: String,
    /// The path it had before, when the commit renamed it.
    pub from: Option<String>,
    pub added: Vec<u32>,
    pub removed: Vec<u32>,
}

pub struct Read {
    /// Per commit asked, by id.
    pub commits: HashMap<String, Vec<FileLines>>,
    /// Commits read from git now.
    pub scanned: usize,
    pub cache_error: Option<String>,
}

/// The changed lines of `oids`: from the cache, and from git for the ones it lacks (which are
/// then cached).
pub fn lines(store: &Store, key: &str, repo: &Path, oids: &[String]) -> Result<Read, GitError> {
    let mut cache_error = None;
    let cached = store.stat_lines(key, oids).unwrap_or_else(|e| {
        cache_error = Some(e.to_string());
        HashMap::new()
    });
    let mut commits: HashMap<String, Vec<FileLines>> = cached
        .into_iter()
        .filter_map(|(oid, blob)| decode(&blob).map(|f| (oid, f)))
        .collect();
    let missing: Vec<String> = oids
        .iter()
        .filter(|o| !commits.contains_key(*o))
        .cloned()
        .collect();
    let scanned = missing.len();
    let batches: Vec<Vec<String>> = missing.chunks(BATCH).map(<[String]>::to_vec).collect();
    for batch in git::parallel_map(batches, |batch| read(repo, &batch)) {
        let read = batch?;
        let blobs: Vec<(String, Vec<u8>)> = read
            .iter()
            .map(|(oid, files)| (oid.clone(), encode(files)))
            .collect();
        if let Err(e) = store.save_stat_lines(key, &blobs) {
            cache_error.get_or_insert(e.to_string());
        }
        commits.extend(read);
    }
    Ok(Read {
        commits,
        scanned,
        cache_error,
    })
}

/// Files no one writes by hand, kept out of git's diff so it does not spend time on them;
/// [`skipped`] has the last word.
const EXCLUDE: [&str; 12] = [
    ":(exclude,glob,icase)**/package-lock.json",
    ":(exclude,glob,icase)**/yarn.lock",
    ":(exclude,glob,icase)**/pnpm-lock.yaml",
    ":(exclude,glob,icase)**/*.lock",
    ":(exclude,glob,icase)**/go.sum",
    ":(exclude,glob,icase)**/*.min.js",
    ":(exclude,glob,icase)**/*.min.css",
    ":(exclude,glob,icase)**/*.map",
    ":(exclude,glob,icase)**/node_modules/**",
    ":(exclude,glob,icase)**/vendor/**",
    ":(exclude,glob,icase)**/vendored/**",
    ":(exclude,glob,icase)**/third_party/**",
];

fn read(repo: &Path, oids: &[String]) -> Result<Vec<(String, Vec<FileLines>)>, GitError> {
    let mut input = oids.join("\n");
    input.push('\n');
    let mut args = vec![
        // Paths as they are, not octal-quoted, and a/ b/ whatever the user's diff config says.
        "-c",
        "core.quotePath=false",
        "log",
        "--no-walk=unsorted",
        "--stdin",
        "-p",
        "--unified=0",
        "--ignore-all-space",
        "--root",
        "--find-renames",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        // Never start another program (a textconv filter, an external diff, gpg).
        "--no-ext-diff",
        "--no-textconv",
        "--no-show-signature",
        "--no-color",
        "--format=%x1e%H",
        "--",
        ".",
    ];
    args.extend(EXCLUDE);
    let out = git(args).cwd(repo).input(input).timeout(git::SLOW).run()?;
    let mut parsed: HashMap<String, Vec<FileLines>> =
        parse(&String::from_utf8_lossy(&out)).into_iter().collect();
    // A commit that changed only left-out files is not printed at all: it changed no lines.
    Ok(oids
        .iter()
        .map(|o| (o.clone(), parsed.remove(o).unwrap_or_default()))
        .collect())
}

/// FNV-1a of the line without its whitespace; None for a line with no letter or digit.
pub fn hash(line: &str) -> Option<u32> {
    if !line.chars().any(char::is_alphanumeric) {
        return None;
    }
    let mut h: u32 = 0x811c_9dc5;
    for b in line.bytes().filter(|b| !b.is_ascii_whitespace()) {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    Some(h)
}

/// A path as a patch header writes it: `"a/x\ty"` quoted C-style when it must be, and a tab
/// after a path with a space.
fn header_path(raw: &str, prefix: &str) -> Option<String> {
    let raw = raw.trim_end_matches('\t');
    let path = if let Some(quoted) = raw.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        unquote(quoted)
    } else {
        raw.to_string()
    };
    path.strip_prefix(prefix).map(str::to_string)
}

/// Undoes git's C-style quoting: `\"`, `\\`, `\t`, `\n` and octal bytes.
fn unquote(s: &str) -> String {
    let mut bytes = Vec::new();
    let mut it = s.bytes().peekable();
    while let Some(b) = it.next() {
        if b != b'\\' {
            bytes.push(b);
            continue;
        }
        match it.next() {
            Some(b'n') => bytes.push(b'\n'),
            Some(b't') => bytes.push(b'\t'),
            Some(d @ b'0'..=b'7') => {
                let mut v = u32::from(d - b'0');
                for _ in 0..2 {
                    if let Some(&n @ b'0'..=b'7') = it.peek() {
                        v = v * 8 + u32::from(n - b'0');
                        it.next();
                    }
                }
                bytes.push(v as u8);
            }
            Some(other) => bytes.push(other),
            None => {}
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `@@ -a[,b] +c[,d] @@` → lines removed (b) and added (d).
fn hunk_counts(line: &str) -> Option<(u32, u32)> {
    let body = line.strip_prefix("@@ -")?;
    let (old, rest) = body.split_once(" +")?;
    let new = rest.split(' ').next()?;
    let count = |range: &str| -> Option<u32> {
        match range.split_once(',') {
            Some((_, n)) => n.parse().ok(),
            None => range.parse::<u64>().ok().map(|_| 1),
        }
    };
    Some((count(old)?, count(new)?))
}

/// Records of `\x1e<id>` followed by the commit's patch.
fn parse(text: &str) -> Vec<(String, Vec<FileLines>)> {
    let mut commits: Vec<(String, Vec<FileLines>)> = Vec::new();
    let mut file: Option<FileLines> = None;
    let mut old_path: Option<String> = None;
    let (mut old_left, mut new_left) = (0u32, 0u32);
    let finish = |file: &mut Option<FileLines>, commits: &mut Vec<(String, Vec<FileLines>)>| {
        if let Some(f) = file.take()
            && !f.path.is_empty()
            && !skipped(&f.path)
            && let Some((_, files)) = commits.last_mut()
        {
            files.push(f);
        }
    };
    for line in text.split('\n') {
        if old_left > 0 || new_left > 0 {
            match line.as_bytes().first() {
                Some(b'-') if old_left > 0 => {
                    old_left -= 1;
                    if let (Some(f), Some(h)) = (file.as_mut(), hash(&line[1..])) {
                        f.removed.push(h);
                    }
                    continue;
                }
                Some(b'+') if new_left > 0 => {
                    new_left -= 1;
                    if let (Some(f), Some(h)) = (file.as_mut(), hash(&line[1..])) {
                        f.added.push(h);
                    }
                    continue;
                }
                // "\ No newline at end of file" belongs to the line before it.
                Some(b'\\') => continue,
                _ => (old_left, new_left) = (0, 0),
            }
        }
        if let Some(oid) = line.strip_prefix('\u{1e}') {
            finish(&mut file, &mut commits);
            commits.push((oid.trim().to_string(), Vec::new()));
        } else if line.starts_with("diff --git ") {
            finish(&mut file, &mut commits);
            old_path = None;
            file = Some(FileLines {
                path: String::new(),
                from: None,
                added: Vec::new(),
                removed: Vec::new(),
            });
        } else if let Some(f) = file.as_mut() {
            if let Some(from) = line.strip_prefix("rename from ") {
                f.from = Some(header_path(from, "").unwrap_or_default());
            } else if let Some(to) = line.strip_prefix("rename to ") {
                f.path = header_path(to, "").unwrap_or_default();
            } else if let Some(old) = line.strip_prefix("--- ") {
                old_path = header_path(old, "a/");
            } else if let Some(new) = line.strip_prefix("+++ ") {
                // A deleted file's lines count under the path it had.
                f.path = header_path(new, "b/")
                    .or_else(|| old_path.clone())
                    .unwrap_or_default();
            } else if line.starts_with("@@ ")
                && let Some((old, new)) = hunk_counts(line)
            {
                (old_left, new_left) = (old, new);
            }
        }
    }
    finish(&mut file, &mut commits);
    for (_, files) in &mut commits {
        cancel_moves(files);
    }
    commits
}

/// Drops the lines a commit moved: as many of a line's removals and additions as it has both,
/// across all its files.
fn cancel_moves(files: &mut [FileLines]) {
    let mut added: HashMap<u32, u32> = HashMap::new();
    let mut removed: HashMap<u32, u32> = HashMap::new();
    for f in files.iter() {
        for &h in &f.added {
            *added.entry(h).or_default() += 1;
        }
        for &h in &f.removed {
            *removed.entry(h).or_default() += 1;
        }
    }
    let mut moved: HashMap<u32, (u32, u32)> = added
        .iter()
        .filter_map(|(h, a)| removed.get(h).map(|r| (*h, ((*a).min(*r), (*a).min(*r)))))
        .collect();
    if moved.is_empty() {
        return;
    }
    for f in files.iter_mut() {
        f.removed.retain(|h| match moved.get_mut(h) {
            Some((_, r)) if *r > 0 => {
                *r -= 1;
                false
            }
            _ => true,
        });
        f.added.retain(|h| match moved.get_mut(h) {
            Some((a, _)) if *a > 0 => {
                *a -= 1;
                false
            }
            _ => true,
        });
    }
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn put_hashes(out: &mut Vec<u8>, hashes: &[u32]) {
    out.extend_from_slice(&(hashes.len() as u32).to_le_bytes());
    for h in hashes {
        out.extend_from_slice(&h.to_le_bytes());
    }
}

/// Files as little-endian bytes: their count, then per file its path, its old path (length
/// `u32::MAX` for none), and the added and removed hashes, each list after its length.
pub fn encode(files: &[FileLines]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(files.len() as u32).to_le_bytes());
    for f in files {
        put_str(&mut out, &f.path);
        match &f.from {
            Some(from) => put_str(&mut out, from),
            None => out.extend_from_slice(&u32::MAX.to_le_bytes()),
        }
        put_hashes(&mut out, &f.added);
        put_hashes(&mut out, &f.removed);
    }
    out
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn u32(&mut self) -> Option<u32> {
        let (head, rest) = self.0.split_at_checked(4)?;
        self.0 = rest;
        Some(u32::from_le_bytes(head.try_into().ok()?))
    }

    fn bytes(&mut self, n: usize) -> Option<&[u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn string(&mut self) -> Option<Option<String>> {
        let n = self.u32()?;
        if n == u32::MAX {
            return Some(None);
        }
        let b = self.bytes(n as usize)?;
        Some(Some(String::from_utf8_lossy(b).into_owned()))
    }

    fn hashes(&mut self) -> Option<Vec<u32>> {
        let n = self.u32()? as usize;
        let b = self.bytes(n.checked_mul(4)?)?;
        Some(
            b.as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_le_bytes(*c))
                .collect(),
        )
    }
}

/// The inverse of [`encode`]; None for bytes it did not write.
pub fn decode(bytes: &[u8]) -> Option<Vec<FileLines>> {
    let mut r = Reader(bytes);
    let n = r.u32()?;
    let mut files = Vec::with_capacity(n.min(10_000) as usize);
    for _ in 0..n {
        let path = r.string()??;
        let from = r.string()?;
        let added = r.hashes()?;
        let removed = r.hashes()?;
        files.push(FileLines {
            path,
            from,
            added,
            removed,
        });
    }
    r.0.is_empty().then_some(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    fn h(line: &str) -> u32 {
        hash(line).unwrap()
    }

    #[test]
    fn hashes_ignore_whitespace_and_skip_punctuation() {
        assert_eq!(hash("  let x = 1;"), hash("let x=1;\r"));
        assert_ne!(hash("let x = 1;"), hash("let x = 2;"));
        assert_eq!(hash("});"), None);
        assert_eq!(hash(""), None);
        assert!(hash("pass").is_some());
    }

    #[test]
    fn parses_hunks_renames_and_quoted_paths() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let text = format!(
            "\u{1e}{a}\n\n\
             diff --git a/src/x.rs b/src/x.rs\n\
             index 1..2 100644\n\
             --- a/src/x.rs\n\
             +++ b/src/x.rs\n\
             @@ -2 +2,2 @@ fn main()\n\
             -let old = 1;\n\
             +let new = 1;\n\
             +++ counter;\n\
             @@ -9,0 +11 @@\n\
             +}}\n\
             \\ No newline at end of file\n\
             diff --git a/old name.py b/new name.py\n\
             similarity index 90%\n\
             rename from old name.py\n\
             rename to new name.py\n\
             --- a/old name.py\t\n\
             +++ b/new name.py\t\n\
             @@ -1 +1 @@\n\
             -def f(): return 1\n\
             +def f(): return 2\n\
             diff --git \"a/\\321\\226.txt\" \"b/\\321\\226.txt\"\n\
             deleted file mode 100644\n\
             --- \"a/\\321\\226.txt\"\n\
             +++ /dev/null\n\
             @@ -1,2 +0,0 @@\n\
             -gone\n\
             -also gone\n\
             diff --git a/package-lock.json b/package-lock.json\n\
             --- a/package-lock.json\n\
             +++ b/package-lock.json\n\
             @@ -1 +1 @@\n\
             -\"a\": 1\n\
             +\"a\": 2\n\
             \u{1e}{b}\n"
        );
        let commits = parse(&text);
        assert_eq!(commits.len(), 2);
        let files = &commits[0].1;
        assert_eq!(files.len(), 3, "the lock file is left out");
        assert_eq!(files[0].path, "src/x.rs");
        assert_eq!(files[0].removed, [h("let old = 1;")]);
        assert_eq!(
            files[0].added,
            [h("let new = 1;"), h("++ counter;")],
            "an added line starting with ++ is a line, not a header; the brace is left out"
        );
        assert_eq!(files[1].path, "new name.py");
        assert_eq!(files[1].from.as_deref(), Some("old name.py"));
        assert_eq!(
            files[2].path, "і.txt",
            "a deleted file counts under its path"
        );
        assert_eq!(files[2].removed.len(), 2);
        assert!(commits[1].1.is_empty());
        assert_eq!(decode(&encode(files)).as_deref(), Some(files.as_slice()));
        assert_eq!(decode(&encode(&[])), Some(vec![]));
        assert_eq!(decode(&[1, 0, 0]), None);
    }

    #[test]
    fn a_line_moved_within_a_commit_is_no_change() {
        let mut files = vec![
            FileLines {
                path: "a.py".into(),
                from: None,
                added: vec![1, 2],
                removed: vec![3, 7],
            },
            FileLines {
                path: "b.py".into(),
                from: None,
                added: vec![3],
                removed: vec![1],
            },
        ];
        cancel_moves(&mut files);
        assert_eq!(files[0].added, [2]);
        assert_eq!(files[0].removed, [7]);
        assert!(files[1].added.is_empty() && files[1].removed.is_empty());
    }

    #[test]
    fn reads_once_and_then_from_the_cache() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        std::fs::write(repo.join("a.py"), "def f():\n    return 1\n").unwrap();
        git_ok(&repo, &["add", "a.py"]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "feat: f"]);
        let one = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        std::fs::write(repo.join("a.py"), "def f():\n  return 2\n").unwrap();
        std::fs::write(repo.join("package-lock.json"), "{}\n").unwrap();
        git_ok(&repo, &["add", "."]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "fix: f"]);
        let two = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        let lock_only = {
            std::fs::write(repo.join("package-lock.json"), "{\"x\": 1}\n").unwrap();
            git_ok(&repo, &["add", "."]);
            sb.git_timed(&repo, &["commit", "-q", "-m", "chore: lock"]);
            git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string()
        };
        let store = Store::in_memory();
        let oids = vec![lock_only.clone(), two.clone(), one.clone()];
        let first = lines(&store, "r", &repo, &oids).unwrap();
        assert_eq!(first.scanned, 3);
        assert_eq!(first.commits[&one][0].added, [h("def f():"), h("return 1")]);
        assert_eq!(
            first.commits[&two],
            vec![FileLines {
                path: "a.py".into(),
                from: None,
                added: vec![h("return 2")],
                removed: vec![h("return 1")],
            }],
            "the indent alone is no change, and the lock file is left out"
        );
        assert!(first.commits[&lock_only].is_empty());
        let again = lines(&store, "r", &repo, &oids).unwrap();
        assert_eq!(again.scanned, 0);
        assert_eq!(again.commits, first.commits);
    }
}
