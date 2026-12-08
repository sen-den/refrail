//! Find in files at a revision (the Files tab's Ctrl+Shift+F): `git grep` over a commit's tree,
//! nothing read from the disk. Read only. A new search stops the one before it.

use std::io::BufRead;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::git::{GitError, SLOW, git};
use crate::refs::check_oid;

/// Most matching lines listed; past that the answer says more were found.
pub const MAX_LINES: usize = 2000;
/// Characters of a line kept around its first match.
const SHOWN_CHARS: usize = 400;
/// Characters before the first match kept when the line is cut.
const BEFORE: usize = 120;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrepQuery {
    pub text: String,
    pub match_case: bool,
    pub whole_word: bool,
    pub regex: bool,
    /// Folders, files or globs (`*.py`), separated by commas or spaces; `!x` leaves x out.
    pub paths: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GrepLine {
    pub path: String,
    pub line: u32,
    /// The line's text, or the part of it around its first match when it is long.
    pub text: String,
    /// Characters of the line left out before `text`.
    pub skipped: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrepAnswer {
    pub lines: Vec<GrepLine>,
    pub files: usize,
    /// More lines matched than were listed.
    pub more: bool,
    /// The regular expression flavour git used: "perl" when it has PCRE, else "extended".
    pub flavour: &'static str,
}

/// The pathspecs of a filter: `app`, `*.py`, `!tests` (excluded).
pub fn pathspecs(filter: &str) -> Vec<String> {
    filter
        .split([',', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| match s.strip_prefix('!') {
            Some(rest) if !rest.is_empty() => format!(":(exclude){rest}"),
            _ => s.to_string(),
        })
        .collect()
}

static RUNNING: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// Searches the tree of `commit` for `q`, stopping the search that ran before it.
pub fn grep(repo: &Path, commit: &str, q: &GrepQuery) -> Result<GrepAnswer, GitError> {
    check_oid(commit)?;
    let flag = Arc::new(AtomicBool::new(false));
    if let Some(before) = RUNNING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .replace(Arc::clone(&flag))
    {
        before.store(true, Ordering::SeqCst);
    }
    let answer = match run(repo, commit, q, "-P", &flag) {
        // A git without PCRE says so; extended expressions then.
        Err(GitError::Failed { stderr, .. })
            if q.regex && stderr.to_lowercase().contains("pcre") =>
        {
            run(repo, commit, q, "-E", &flag).map(|a| GrepAnswer {
                flavour: "extended",
                ..a
            })
        }
        other => other,
    };
    let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
    if running.as_ref().is_some_and(|f| Arc::ptr_eq(f, &flag)) {
        *running = None;
    }
    answer
}

fn run(
    repo: &Path,
    commit: &str,
    q: &GrepQuery,
    flavour: &str,
    cancel: &Arc<AtomicBool>,
) -> Result<GrepAnswer, GitError> {
    let mut args: Vec<String> = [
        "grep",
        "-n",
        "-z",
        "--column",
        "-I",
        "--no-color",
        "--full-name",
    ]
    .map(String::from)
    .to_vec();
    if !q.match_case {
        args.push("-i".into());
    }
    if q.whole_word {
        args.push("-w".into());
    }
    args.push(if q.regex { flavour.into() } else { "-F".into() });
    args.extend(["-e".into(), q.text.clone(), commit.into(), "--".into()]);
    args.extend(pathspecs(&q.paths));
    let mut stream = git(&args)
        .cwd(repo)
        .timeout(SLOW)
        .cancel_on(Arc::clone(cancel))
        .stream()?;
    let prefix = format!("{commit}:");
    let mut lines = Vec::new();
    let mut files = 0;
    let mut more = false;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match stream.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => return Err(stream.output_error(e.to_string())),
        }
        if lines.len() >= MAX_LINES {
            more = true;
            break;
        }
        if buf.last() == Some(&b'\n') {
            buf.pop();
        }
        // <commit>:<path> NUL <line> NUL <column> NUL <text>
        let mut fields = buf.splitn(4, |b| *b == 0);
        let (Some(name), Some(line), Some(column), Some(text)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let name = String::from_utf8_lossy(name);
        let path = name.strip_prefix(&prefix).unwrap_or(&name).to_string();
        let line: u32 = String::from_utf8_lossy(line).parse().unwrap_or(0);
        let column: usize = String::from_utf8_lossy(column).parse().unwrap_or(1);
        let (text, skipped) = around(text, column.saturating_sub(1));
        if lines.last().is_none_or(|l: &GrepLine| l.path != path) {
            files += 1;
        }
        lines.push(GrepLine {
            path,
            line,
            text,
            skipped,
        });
    }
    if more {
        // Dropping the stream stops git.
        drop(stream);
    } else {
        match stream.finish() {
            Ok(()) => {}
            // git grep says "nothing found" with exit code 1.
            Err(GitError::Failed {
                code: Some(1),
                stderr,
                ..
            }) if stderr.trim().is_empty() => {}
            Err(e) => return Err(e),
        }
    }
    Ok(GrepAnswer {
        lines,
        files,
        more,
        flavour: if flavour == "-P" { "perl" } else { "extended" },
    })
}

/// A line's text, cut to [`SHOWN_CHARS`] around the match at byte `at` when it is longer.
fn around(bytes: &[u8], at: usize) -> (String, u32) {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_end_matches('\r');
    let chars = text.chars().count();
    if chars <= SHOWN_CHARS {
        return (text.to_string(), 0);
    }
    let before = String::from_utf8_lossy(&bytes[..at.min(bytes.len())])
        .chars()
        .count();
    let from = before
        .saturating_sub(BEFORE)
        .min(chars.saturating_sub(SHOWN_CHARS));
    (
        text.chars().skip(from).take(SHOWN_CHARS).collect(),
        from as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Sandbox, git_ok};

    fn query(text: &str) -> GrepQuery {
        GrepQuery {
            text: text.into(),
            match_case: false,
            whole_word: false,
            regex: false,
            paths: String::new(),
        }
    }

    #[test]
    fn finds_lines_at_a_revision_and_not_at_another() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        let one = sb.commit_at(
            &repo,
            &[
                ("app/marks.py", "PASS = 60\nretake = False\n"),
                ("web/app.ts", "const retakes = 1;\n"),
                ("README.md", "No retakes.\n"),
                ("logo.bin", "a\0b retake"),
            ],
            "first",
            (1_700_000_000, "+0000"),
            None,
        );
        let two = sb.commit_at(
            &repo,
            &[
                ("app/marks.py", "PASS = 60\n"),
                ("web/app.ts", "const x = 1;\n"),
                ("README.md", "Nothing.\n"),
            ],
            "second",
            (1_700_000_100, "+0000"),
            None,
        );

        let a = grep(&repo, &one, &query("retake")).unwrap();
        let found: Vec<(String, u32)> = a.lines.iter().map(|l| (l.path.clone(), l.line)).collect();
        assert_eq!(
            found,
            [
                ("README.md".to_string(), 1),
                ("app/marks.py".into(), 2),
                ("web/app.ts".into(), 1)
            ],
            "binary files are left out"
        );
        assert_eq!((a.files, a.more), (3, false));
        assert!(
            grep(&repo, &two, &query("retake"))
                .unwrap()
                .lines
                .is_empty(),
            "nothing found is not an error"
        );

        // Case, whole word, an expression, a path filter.
        let cased = GrepQuery {
            match_case: true,
            ..query("No")
        };
        assert_eq!(grep(&repo, &one, &cased).unwrap().lines.len(), 1);
        let word = GrepQuery {
            whole_word: true,
            ..query("retake")
        };
        assert_eq!(
            grep(&repo, &one, &word).unwrap().lines.len(),
            1,
            "retakes is another word"
        );
        let re = GrepQuery {
            regex: true,
            ..query(r"retakes?\b.*\d")
        };
        assert_eq!(grep(&repo, &one, &re).unwrap().lines[0].path, "web/app.ts");
        let only = GrepQuery {
            paths: "*.py".into(),
            ..query("retake")
        };
        assert_eq!(grep(&repo, &one, &only).unwrap().lines.len(), 1);
        let not = GrepQuery {
            paths: "!app".into(),
            ..query("retake")
        };
        assert_eq!(grep(&repo, &one, &not).unwrap().files, 2);
        // A query that starts with a dash is still the text.
        assert!(grep(&repo, &one, &query("-x")).unwrap().lines.is_empty());
        git_ok(&repo, &["status"]);
    }

    #[test]
    fn long_lines_are_cut_around_the_match_and_many_lines_stop_at_the_limit() {
        let sb = Sandbox::new();
        let repo = sb.repo("repo");
        let long = format!("{}needle{}\n", "a".repeat(1000), "b".repeat(1000));
        let many: String = (0..MAX_LINES + 10)
            .map(|i| format!("needle {i}\n"))
            .collect();
        let c = sb.commit_at(
            &repo,
            &[("long.txt", &long), ("many.txt", &many)],
            "files",
            (1_700_000_000, "+0000"),
            None,
        );
        let a = grep(&repo, &c, &query("needle")).unwrap();
        assert!(a.more);
        assert_eq!(a.lines.len(), MAX_LINES);
        let l = &a.lines[0];
        assert_eq!(l.path, "long.txt");
        assert_eq!(l.text.chars().count(), SHOWN_CHARS);
        assert_eq!(l.skipped as usize, 1000 - BEFORE);
        assert!(l.text[BEFORE..].starts_with("needle"));
    }

    #[test]
    fn pathspecs_split_and_exclude() {
        assert_eq!(
            pathspecs(" app, *.py !tests "),
            ["app", "*.py", ":(exclude)tests"]
        );
        assert!(pathspecs("").is_empty());
    }
}
