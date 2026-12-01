//! How the trunk's code grew, month by month: the lines at the end of each month by language
//! and by top folder. The trunk's first-parent history gives a snapshot per month; each step
//! between two snapshots is a `git diff --numstat --no-renames`, so a moved file leaves its old
//! folder as it enters the new one. Steps are cached by their two commits.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::blame::{self, numstat_entries, skipped};
use crate::git::{self, GitError, git};

/// Lines gained (or lost) between two snapshots, by language and by top folder.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delta {
    pub languages: BTreeMap<String, i64>,
    pub folders: BTreeMap<String, i64>,
}

/// The language a path's lines count under, by its extension or name.
pub fn language(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    if name == "dockerfile" || name.starts_with("dockerfile.") {
        return "Docker";
    }
    if name == "makefile" {
        return "Make";
    }
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
    match ext {
        "py" | "pyi" => "Python",
        "ts" | "tsx" | "mts" | "cts" => "TypeScript",
        "js" | "jsx" | "mjs" | "cjs" => "JavaScript",
        "rs" => "Rust",
        "go" => "Go",
        "java" | "kt" | "kts" => "Java/Kotlin",
        "cs" => "C#",
        "c" | "h" | "cc" | "cpp" | "hpp" => "C/C++",
        "html" | "htm" | "jinja" | "j2" | "hbs" | "vue" | "svelte" => "HTML",
        "css" | "scss" | "sass" | "less" => "CSS",
        "md" | "rst" | "txt" | "adoc" => "Docs",
        "tex" | "bib" | "sty" | "cls" => "TeX",
        "json" => "JSON",
        "yml" | "yaml" | "toml" | "ini" | "cfg" | "conf" | "env" => "Config",
        "sql" => "SQL",
        "sh" | "bash" | "ps1" | "bat" | "cmd" => "Shell",
        "csv" | "tsv" | "xml" => "Data",
        "po" | "pot" => "Translations",
        _ => "Other",
    }
}

/// The first folder of a path, or "(top level)" for a file at the root.
pub fn top_folder(path: &str) -> String {
    match path.split_once('/') {
        Some((dir, _)) => dir.to_string(),
        None => "(top level)".to_string(),
    }
}

/// The trunk's snapshot at the end of each month (UTC), from the month of its first commit to
/// the tip's month: (`YYYY-MM`, the last first-parent commit by then). A month with no commit
/// keeps the one before.
pub fn month_ends(repo: &Path, tip: &str) -> Result<Vec<(String, String)>, GitError> {
    let text = git(["log", "--first-parent", "--format=%H %ct", tip])
        .cwd(repo)
        .timeout(git::SLOW)
        .text()?;
    let mut by_month: BTreeMap<String, (i64, String)> = BTreeMap::new();
    for line in text.lines() {
        let Some((oid, time)) = line.split_once(' ') else {
            continue;
        };
        let Ok(time) = time.parse::<i64>() else {
            continue;
        };
        let month = blame::month(time);
        // Committer times are not always in order; the newest commit of the month wins.
        let entry = by_month
            .entry(month)
            .or_insert_with(|| (time, oid.to_string()));
        if time > entry.0 {
            *entry = (time, oid.to_string());
        }
    }
    let (Some(first), Some(last)) = (by_month.keys().next(), by_month.keys().next_back()) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    let mut month = first.clone();
    let mut current = String::new();
    loop {
        if let Some((_, oid)) = by_month.get(&month) {
            current = oid.clone();
        }
        out.push((month.clone(), current.clone()));
        if &month == last {
            break;
        }
        month = next_month(&month);
    }
    Ok(out)
}

fn next_month(month: &str) -> String {
    let (y, m) = month.split_once('-').unwrap_or(("1970", "01"));
    let (y, m): (i64, u32) = (y.parse().unwrap_or(1970), m.parse().unwrap_or(1));
    if m == 12 {
        format!("{:04}-01", y + 1)
    } else {
        format!("{y:04}-{:02}", m + 1)
    }
}

/// The steps between consecutive snapshots, starting from `empty` (the empty tree): each
/// distinct (base, head) pair once, in order.
pub fn steps(months: &[(String, String)], empty: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut base = empty.to_string();
    for (_, oid) in months {
        if *oid != base {
            out.push((base.clone(), oid.clone()));
            base = oid.clone();
        }
    }
    out
}

/// What changed between two snapshots, in lines by language and top folder.
pub fn step(repo: &Path, base: &str, head: &str) -> Result<Delta, GitError> {
    let out = git(["diff", "--numstat", "--no-renames", "-z", base, head])
        .cwd(repo)
        .timeout(git::SLOW)
        .run()?;
    let mut delta = Delta::default();
    for (added, removed, path) in numstat_entries(&String::from_utf8_lossy(&out)) {
        let (Some(added), Some(removed)) = (added, removed) else {
            continue;
        };
        if skipped(&path) {
            continue;
        }
        let change = i64::from(added) - i64::from(removed);
        if change == 0 {
            continue;
        }
        *delta
            .languages
            .entry(language(&path).to_string())
            .or_default() += change;
        *delta.folders.entry(top_folder(&path)).or_default() += change;
    }
    Ok(delta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    #[test]
    fn names_languages_and_folders() {
        assert_eq!(language("src/app.tsx"), "TypeScript");
        assert_eq!(language("api/views.py"), "Python");
        assert_eq!(language("Dockerfile"), "Docker");
        assert_eq!(language("docs/README.md"), "Docs");
        assert_eq!(language("LICENSE"), "Other");
        assert_eq!(top_folder("src/app/main.rs"), "src");
        assert_eq!(top_folder("setup.py"), "(top level)");
        assert_eq!(next_month("2024-12"), "2025-01");
        assert_eq!(next_month("2024-03"), "2024-04");
    }

    #[test]
    fn steps_between_month_ends_count_moves_out_and_in() {
        let sb = Sandbox::new();
        let repo = sb.repo("r");
        std::fs::create_dir_all(repo.join("old")).unwrap();
        std::fs::write(repo.join("old/a.py"), "1\n2\n3\n").unwrap();
        git_ok(&repo, &["add", "."]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "a"]);
        let first = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        // The file moves and grows by a line.
        std::fs::create_dir_all(repo.join("new")).unwrap();
        git_ok(&repo, &["mv", "old/a.py", "new/a.py"]);
        std::fs::write(repo.join("new/a.py"), "1\n2\n3\n4\n").unwrap();
        git_ok(&repo, &["add", "."]);
        sb.git_timed(&repo, &["commit", "-q", "-m", "move"]);
        let tip = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();

        let empty = blame::empty_tree(&repo).unwrap();
        let first_step = step(&repo, &empty, &first).unwrap();
        assert_eq!(first_step.languages["Python"], 3);
        assert_eq!(first_step.languages["Docs"], 1, "README.md");
        assert_eq!(first_step.folders["old"], 3);
        let moved = step(&repo, &first, &tip).unwrap();
        assert_eq!(moved.folders["old"], -3, "the old folder loses its lines");
        assert_eq!(moved.folders["new"], 4);
        assert_eq!(moved.languages["Python"], 1);

        // Every commit is in the sandbox's month (November 2023): one snapshot, one step.
        let months = month_ends(&repo, &tip).unwrap();
        assert_eq!(months, [("2023-11".to_string(), tip.clone())]);
        assert_eq!(steps(&months, &empty), [(empty.clone(), tip.clone())]);
        // A month with no commit keeps the snapshot before it.
        let gap = vec![
            ("2024-01".to_string(), "a".to_string()),
            ("2024-02".to_string(), "a".to_string()),
            ("2024-03".to_string(), "b".to_string()),
        ];
        assert_eq!(
            steps(&gap, "e"),
            [
                ("e".to_string(), "a".to_string()),
                ("a".to_string(), "b".to_string())
            ]
        );
    }
}
