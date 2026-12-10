//! Claude Code, run headless (`claude -p`) with the user's own login: the catch-up digest of
//! new commits ([`digest`]), summaries of commits picked in the Log ([`summary`], which keeps every
//! summary on its commits) and the pre-finalize review ([`review`]); and opened in a terminal
//! window for a hand-off.
//!
//! A headless run is read only: `--restricted` (no tool that runs commands or code, no user or
//! project settings, so no hooks), the file tools `Read`, `Grep` and `Glob` only, every other
//! permission denied without asking, no saved session, a cost cap and a timeout. refrail writes
//! the git facts into the prompt itself; Claude may read the checkout for context. Answers are
//! structured (`--json-schema`) and cached in the store per repo and range.

pub mod digest;
pub mod review;
pub mod summary;

use std::path::Path;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use crate::git::{self, git};

/// The file tools a headless run may use; nothing else.
const TOOLS: &str = "Read,Grep,Glob";

/// Whether Claude Code can run here, and as whom.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeStatus {
    pub installed: bool,
    pub version: Option<String>,
    pub logged_in: bool,
    /// How it signs in: "claude.ai", "apiKey", ... as `claude auth status` says.
    pub auth: Option<String>,
    pub error: Option<String>,
}

/// `claude --version` and `claude auth status`. Nothing is sent anywhere.
pub fn status() -> ClaudeStatus {
    let version = match git::claude(["--version"])
        .timeout(Duration::from_secs(20))
        .text()
    {
        Ok(v) => v.trim().to_string(),
        Err(_) => return ClaudeStatus::default(),
    };
    let mut status = ClaudeStatus {
        installed: true,
        version: Some(version),
        ..Default::default()
    };
    // It exits 1 when nobody is signed in, with the JSON on stdout either way.
    match git::claude(["auth", "status", "--json"])
        .timeout(Duration::from_secs(20))
        .output()
    {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout);
            match serde_json::from_str::<Value>(text.trim()) {
                Ok(v) => {
                    status.logged_in = v["loggedIn"].as_bool().unwrap_or(false);
                    status.auth = v["authMethod"]
                        .as_str()
                        .filter(|m| *m != "none")
                        .map(str::to_string);
                }
                Err(_) => status.error = Some(format!("claude auth status said: {}", text.trim())),
            }
        }
        Err(e) => status.error = Some(e.to_string()),
    }
    status
}

/// What a headless run answered, with what it cost.
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Answered {
    /// The structured answer, as the schema asked.
    pub value: Value,
    /// In US dollars, as Claude Code counts it (notional on a subscription).
    pub cost_usd: Option<f64>,
    pub ms: u64,
    pub model: Option<String>,
    /// When it was asked, milliseconds since the epoch.
    pub at: i64,
}

/// One headless question.
pub struct Ask<'a> {
    pub prompt: &'a str,
    pub schema: &'a Value,
    /// A model alias (`sonnet`) or None for Claude Code's default.
    pub model: Option<&'a str>,
    pub budget_usd: f64,
    pub timeout: Duration,
}

/// The arguments of a headless, read-only run.
fn args(ask: &Ask) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "json",
        "--restricted",
        "--tools",
        TOOLS,
        "--allowedTools",
        TOOLS,
        "--permission-prompts",
        "none",
        "--no-session-persistence",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.push("--max-budget-usd".into());
    args.push(format!("{:.2}", ask.budget_usd));
    args.push("--json-schema".into());
    args.push(ask.schema.to_string());
    if let Some(m) = ask.model {
        args.push("--model".into());
        args.push(m.to_string());
    }
    args
}

/// Runs Claude Code headless in `dir` with the prompt on stdin, and reads its structured answer.
pub fn ask(dir: &Path, ask: &Ask) -> Result<Answered, String> {
    let started = Instant::now();
    let out = git::claude(args(ask))
        .cwd(dir)
        .input(ask.prompt.as_bytes().to_vec())
        .timeout(ask.timeout)
        .output()
        .map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if stdout.trim().is_empty() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "Claude Code said nothing ({}): {}",
            out.status,
            stderr.trim().chars().take(400).collect::<String>()
        ));
    }
    let mut answered = parse(&stdout)?;
    if answered.ms == 0 {
        answered.ms = started.elapsed().as_millis() as u64;
    }
    Ok(answered)
}

/// Reads `claude -p --output-format json`: the result message, with the structured answer in
/// `structured_output` (or, failing that, JSON in `result`).
pub fn parse(stdout: &str) -> Result<Answered, String> {
    let v: Value = serde_json::from_str(stdout.trim())
        .map_err(|e| format!("Claude Code's answer is not JSON ({e})"))?;
    let result = v["result"].as_str().unwrap_or_default();
    if v["is_error"].as_bool() == Some(true) {
        let reason = v["terminal_reason"].as_str().unwrap_or("an error");
        return Err(if reason == "budget_exhausted" {
            format!(
                "Claude Code stopped at its cost cap before answering ({} turns, ${:.2}).",
                v["num_turns"].as_u64().unwrap_or(0),
                v["total_cost_usd"].as_f64().unwrap_or(0.0)
            )
        } else if result.is_empty() {
            format!("Claude Code stopped: {reason}")
        } else {
            result.to_string()
        });
    }
    let value = match v.get("structured_output").filter(|s| s.is_object()) {
        Some(s) => s.clone(),
        None => serde_json::from_str(strip_fence(result)).map_err(|_| {
            format!(
                "Claude Code answered without the structure asked for: {}",
                short(result)
            )
        })?,
    };
    Ok(Answered {
        value,
        cost_usd: v["total_cost_usd"].as_f64(),
        ms: v["duration_ms"].as_u64().unwrap_or(0),
        model: v["modelUsage"]
            .as_object()
            .and_then(|m| m.keys().next().cloned()),
        at: now_ms(),
    })
}

fn strip_fence(s: &str) -> &str {
    let s = s.trim();
    let s = s
        .strip_prefix("```json")
        .or_else(|| s.strip_prefix("```"))
        .unwrap_or(s);
    s.strip_suffix("```").unwrap_or(s).trim()
}

fn short(s: &str) -> String {
    let s: String = s.chars().take(200).collect();
    s.replace('\n', " ")
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// A stable key for a cached answer (FNV-1a over the parts): the same range of commits gets the
/// same key in every run of refrail.
pub fn key(parts: &[&str]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in p.bytes().chain(std::iter::once(0)) {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{h:016x}")
}

/// Opens Claude Code in a terminal window in `dir`, starting on `prompt`: the hand-off. The
/// person drives it from there, with their own permission settings.
pub fn hand_off(dir: &Path, prompt: &str) -> Result<(), String> {
    git::open_in_terminal(
        &git::claude_program(),
        &[prompt.to_string()],
        dir,
        "refrail hand-off",
    )
    .map_err(|e| format!("Could not open a terminal for Claude Code: {e}"))
}

/// Opens `claude auth login` in a terminal window, for the person to sign in.
pub fn sign_in() -> Result<(), String> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    git::open_in_terminal(
        &git::claude_program(),
        &["auth".to_string(), "login".to_string()],
        &home,
        "Claude Code sign-in",
    )
    .map_err(|e| format!("Could not open a terminal: {e}"))
}

/// The commits `tip` has that `base` does not, as `git log` lines for a prompt.
pub(crate) fn commit_lines(repo: &Path, range: &[&str], max: usize) -> Result<String, String> {
    let max = format!("--max-count={max}");
    let mut args = vec![
        "log",
        "--no-color",
        "--no-show-signature",
        "--use-mailmap",
        "--date=short",
        "--format=%h %ad %aN: %s",
        max.as_str(),
        "--end-of-options",
    ];
    args.extend_from_slice(range);
    git(args)
        .cwd(repo)
        .timeout(git::SLOW)
        .text()
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_structured_answer() {
        let out = r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":4210,
            "result":"Done.","total_cost_usd":0.0312,"modelUsage":{"claude-sonnet-5-5":{}},
            "structured_output":{"headline":"Two fixes landed"}}"#;
        let a = parse(out).unwrap();
        assert_eq!(a.value["headline"], "Two fixes landed");
        assert_eq!(a.cost_usd, Some(0.0312));
        assert_eq!(a.ms, 4210);
        assert_eq!(a.model.as_deref(), Some("claude-sonnet-5-5"));
    }

    #[test]
    fn falls_back_to_json_in_the_result_text() {
        let out =
            r#"{"is_error":false,"result":"```json\n{\"summary\":\"fine\",\"risks\":[]}\n```"}"#;
        assert_eq!(parse(out).unwrap().value["summary"], "fine");
        let prose = r#"{"is_error":false,"result":"I could not do that."}"#;
        assert!(parse(prose).unwrap_err().contains("without the structure"));
    }

    #[test]
    fn says_why_claude_failed() {
        let expired = r#"{"is_error":true,"result":"Failed to authenticate: OAuth session expired and could not be refreshed","terminal_reason":"api_error"}"#;
        assert_eq!(
            parse(expired).unwrap_err(),
            "Failed to authenticate: OAuth session expired and could not be refreshed"
        );
        assert!(parse("not json").unwrap_err().contains("not JSON"));
        let capped = r#"{"is_error":true,"result":"","terminal_reason":"budget_exhausted","num_turns":9,"total_cost_usd":2.0412}"#;
        assert_eq!(
            parse(capped).unwrap_err(),
            "Claude Code stopped at its cost cap before answering (9 turns, $2.04)."
        );
    }

    #[test]
    fn runs_read_only() {
        let schema = serde_json::json!({"type": "object"});
        let a = args(&Ask {
            prompt: "x",
            schema: &schema,
            model: Some("sonnet"),
            budget_usd: 0.5,
            timeout: Duration::from_secs(1),
        });
        let joined = a.join(" ");
        for needed in [
            "-p",
            "--restricted",
            "--tools Read,Grep,Glob",
            "--allowedTools Read,Grep,Glob",
            "--permission-prompts none",
            "--no-session-persistence",
            "--max-budget-usd 0.50",
            "--model sonnet",
        ] {
            assert!(joined.contains(needed), "{needed} in {joined}");
        }
        assert!(!joined.contains("Bash") && !joined.contains("Edit") && !joined.contains("Write"));
    }

    #[test]
    fn keys_are_stable_and_tell_parts_apart() {
        assert_eq!(key(&["a", "b"]), key(&["a", "b"]));
        assert_ne!(key(&["ab", ""]), key(&["a", "b"]));
        assert_eq!(key(&["x"]).len(), 16);
    }
}
