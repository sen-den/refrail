//! The files of the trunk's tip and who wrote their lines, by `git blame`. A file's blame is
//! cached by its path and blob, so a new tip re-reads only the files that changed.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use crate::git::{self, GitError, git};

/// A text file of the tip the insights read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TipFile {
    pub path: String,
    pub blob: String,
    pub lines: u32,
}

/// A file's lines by who wrote them and on which day: (`Name <email>` as committed, the
/// author time's [`day`], lines). A day of 0 is a commit whose time blame did not give.
pub type Runs = Vec<(String, u32, u32)>;

/// Files no one writes by hand, left out of every count: lock files, minified files and source
/// maps, and anything under a vendor folder.
pub fn skipped(path: &str) -> bool {
    const LOCKS: [&str; 10] = [
        "package-lock.json",
        "yarn.lock",
        "pnpm-lock.yaml",
        "poetry.lock",
        "pipfile.lock",
        "cargo.lock",
        "composer.lock",
        "gemfile.lock",
        "go.sum",
        "uv.lock",
    ];
    const VENDOR: [&str; 4] = ["vendor", "vendored", "third_party", "node_modules"];
    let lower = path.to_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    LOCKS.contains(&name)
        || name.ends_with(".min.js")
        || name.ends_with(".min.css")
        || name.ends_with(".map")
        || lower
            .split('/')
            .rev()
            .skip(1)
            .any(|dir| VENDOR.contains(&dir))
}

/// The empty tree's id in this repo (it differs between SHA-1 and SHA-256 repos).
pub fn empty_tree(repo: &Path) -> Result<String, GitError> {
    Ok(git(["hash-object", "-t", "tree", "--stdin"])
        .cwd(repo)
        .input(Vec::new())
        .text()?
        .trim()
        .to_string())
}

/// The text files of `tip` with their blob and line count, but the ones [`skipped`]. Binary
/// files, symlinks and submodules are left out too.
pub fn tip_files(repo: &Path, tip: &str) -> Result<Vec<TipFile>, GitError> {
    let tree = git(["ls-tree", "-r", "-z", tip])
        .cwd(repo)
        .timeout(git::SLOW)
        .run()?;
    let mut blobs: HashMap<String, String> = HashMap::new();
    for entry in String::from_utf8_lossy(&tree).split('\0') {
        // "<mode> <type> <oid>\t<path>"
        let Some((meta, path)) = entry.split_once('\t') else {
            continue;
        };
        let mut f = meta.split(' ');
        let (Some(mode), Some(kind), Some(oid)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        if kind == "blob" && mode != "120000" {
            blobs.insert(path.to_string(), oid.to_string());
        }
    }
    let empty = empty_tree(repo)?;
    let numstat = git(["diff", "--numstat", "--no-renames", "-z", &empty, tip])
        .cwd(repo)
        .timeout(git::SLOW)
        .run()?;
    let mut files: Vec<TipFile> = numstat_entries(&String::from_utf8_lossy(&numstat))
        .into_iter()
        .filter_map(|(added, _, path)| {
            let lines = added?;
            let blob = blobs.get(&path)?;
            (lines > 0 && !skipped(&path)).then(|| TipFile {
                path,
                blob: blob.clone(),
                lines,
            })
        })
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// `git diff --numstat --no-renames -z` entries: lines added and removed (None for a binary
/// file) and the path.
pub fn numstat_entries(text: &str) -> Vec<(Option<u32>, Option<u32>, String)> {
    text.split('\0')
        .filter_map(|entry| {
            let mut parts = entry.trim_start_matches('\n').splitn(3, '\t');
            let (Some(added), Some(removed), Some(path)) =
                (parts.next(), parts.next(), parts.next())
            else {
                return None;
            };
            (!path.is_empty()).then(|| (added.parse().ok(), removed.parse().ok(), path.to_string()))
        })
        .collect()
}

/// Who wrote each line of `path` as `tip` has it, ignoring whitespace changes (`-w`), so a
/// reformat does not take the lines over.
pub fn blame(repo: &Path, tip: &str, path: &str) -> Result<Runs, GitError> {
    let out = git(["blame", "--incremental", "-w", tip, "--", path])
        .cwd(repo)
        .timeout(git::SLOW)
        .run()?;
    Ok(parse(&String::from_utf8_lossy(&out)))
}

/// Days since 1970-01-01 of a time in seconds, in UTC.
pub fn day(time: i64) -> u32 {
    u32::try_from(time.div_euclid(86_400)).unwrap_or(0)
}

/// `YYYY-MM` of a time in seconds, in UTC.
pub fn month(time: i64) -> String {
    let (y, m, _) = crate::stats::civil(time.div_euclid(86_400));
    format!("{y:04}-{m:02}")
}

/// Reads `git blame --incremental`: a group line (`<oid> <orig> <final> <lines>`), the commit's
/// headers the first time the commit appears, and `filename` closing the group.
fn parse(text: &str) -> Runs {
    let mut commits: HashMap<String, (String, u32)> = HashMap::new();
    let mut lines: BTreeMap<(String, u32), u32> = BTreeMap::new();
    let mut group: Option<(String, u32)> = None;
    let (mut name, mut mail, mut time) = (String::new(), String::new(), None::<i64>);
    for line in text.lines() {
        let mut words = line.split(' ');
        let first = words.next().unwrap_or_default();
        if first.len() >= 40 && first.bytes().all(|b| b.is_ascii_hexdigit()) {
            let count = words.nth(2).and_then(|n| n.parse().ok()).unwrap_or(0);
            group = Some((first.to_string(), count));
            (name, mail, time) = (String::new(), String::new(), None);
            continue;
        }
        if let Some(v) = line.strip_prefix("author-mail ") {
            mail = v.to_string();
        } else if let Some(v) = line.strip_prefix("author-time ") {
            time = v.parse().ok();
        } else if let Some(v) = line.strip_prefix("author ") {
            name = v.to_string();
        } else if line.starts_with("filename ") {
            let Some((oid, count)) = group.take() else {
                continue;
            };
            if let Some(t) = time
                && !commits.contains_key(&oid)
            {
                commits.insert(oid.clone(), (format!("{name} {mail}"), day(t)));
            }
            let key = commits
                .get(&oid)
                .cloned()
                .unwrap_or_else(|| ("Unknown <>".to_string(), 0));
            *lines.entry(key).or_default() += count;
        }
    }
    lines.into_iter().map(|((a, m), n)| (a, m, n)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    #[test]
    fn leaves_out_lock_minified_and_vendored_files() {
        for path in [
            "package-lock.json",
            "web/yarn.lock",
            "Cargo.lock",
            "static/app.min.js",
            "static/app.js.map",
            "static/vendor/jquery.js",
            "a/third_party/x.py",
        ] {
            assert!(skipped(path), "{path}");
        }
        for path in ["src/vendor.py", "vendors/x.py", "src/app.js", "lock.json"] {
            assert!(!skipped(path), "{path}");
        }
    }

    #[test]
    fn parses_incremental_blame() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let text = format!(
            "{a} 1 1 2\nauthor Olga\nauthor-mail <olga@x>\nauthor-time 1700000000\nauthor-tz +0200\nsummary s\nfilename f.txt\n\
             {b} 3 3 1\nauthor Ivan\nauthor-mail <ivan@x>\nauthor-time 1600000000\nsummary t\nprevious {a} f.txt\nfilename f.txt\n\
             {a} 5 4 3\nfilename f.txt\n"
        );
        assert_eq!(
            parse(&text),
            vec![
                // 2020-09-13 and 2023-11-14.
                ("Ivan <ivan@x>".to_string(), 18_518, 1),
                ("Olga <olga@x>".to_string(), 19_675, 5),
            ]
        );
    }

    #[test]
    fn lists_text_files_and_blames_them() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        std::fs::create_dir_all(repo.join("src/vendor")).unwrap();
        std::fs::write(repo.join("logo.png"), [0u8, 159, 146, 150, 0, 1]).unwrap();
        std::fs::write(repo.join("src/vendor/lib.js"), "x\n").unwrap();
        std::fs::write(repo.join("package-lock.json"), "{}\n").unwrap();
        std::fs::write(repo.join("empty.txt"), "").unwrap();
        git_ok(&repo, &["add", "."]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "assets"]);
        sb.commit_by(&repo, "src/a.py", "feat: a", ("Olga", "olga@example.com"));
        // Olga's line, then a second line by Test.
        std::fs::write(repo.join("src/a.py"), "feat: a\nmore\n").unwrap();
        git_ok(&repo, &["add", "."]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "more"]);
        let tip = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();

        let files = tip_files(&repo, &tip).unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            ["README.md", "src/a.py"],
            "no binary, vendored, lock or empty file"
        );
        assert_eq!(files[1].lines, 2);
        let blob = git_ok(&repo, &["rev-parse", &format!("{tip}:src/a.py")]);
        assert_eq!(files[1].blob, blob.trim());

        let runs = blame(&repo, &tip, "src/a.py").unwrap();
        let by: HashMap<&str, u32> = runs.iter().map(|(a, _, n)| (a.as_str(), *n)).collect();
        assert_eq!(by["Olga <olga@example.com>"], 1);
        assert_eq!(by["Test <test@example.com>"], 1);
        // The sandbox clock starts at 2023-11-14.
        assert!(
            runs.iter()
                .all(|(_, d, _)| month(i64::from(*d) * 86_400) == "2023-11")
        );
    }
}
