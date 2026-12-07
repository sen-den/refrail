//! Woodpecker CI: a pipeline's workflows and steps, and a step's log, for the log tab. Read only.
//!
//! A pipeline is found from a commit status's target, `https://<host>/repos/<id>/pipeline/<n>`
//! with an optional `/<pid>` (a workflow's or a step's number within the pipeline, as the
//! Woodpecker UI numbers them). The API (Woodpecker 3) is
//! `GET /api/repos/<id>/pipelines/<n>` (its workflows, each with its steps and their ids) and
//! `GET /api/repos/<id>/logs/<n>/<step id>` (the step's log lines, base64 in JSON), both with
//! `Authorization: Bearer <token>`.
//!
//! Each server has its own token, which the author saves in a dialog; it is kept in the OS
//! keychain, one entry per host. A token is sent only to the host it was saved for, only over
//! HTTPS (a server on this machine excepted, for tests and sandboxes), and redirects are not
//! followed, so it cannot be carried anywhere else.

use std::collections::HashMap;
use std::io::Read;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;

use crate::git::Limiter;

const KEYCHAIN_SERVICE: &str = "refrail";
const TIMEOUT: Duration = Duration::from_secs(30);
/// A step's log as JSON is read up to this size (base64 makes it a third bigger than the text).
const MAX_JSON: u64 = 48 * 1024 * 1024;

/// Woodpecker requests at once, across the app.
static LIMITER: Limiter = Limiter::new(2);

/// A pipeline as a commit status points at it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// "https", or "http" for a server on this machine.
    pub scheme: String,
    /// `host` or `host:port`, lowercase: the key of its token.
    pub host: String,
    pub repo: u64,
    pub pipeline: u64,
    /// The workflow's or step's number within the pipeline, when the page names one.
    pub pid: Option<u64>,
}

impl Target {
    /// `https://ci.example.org`: where its API is.
    pub fn base(&self) -> String {
        format!("{}://{}", self.scheme, self.host)
    }
}

/// `localhost`, `127.0.0.1` or `[::1]`, with or without a port.
fn is_local(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    matches!(name, "localhost" | "127.0.0.1" | "::1")
}

/// The scheme and host of an address, lowercase; Err for plain HTTP to another machine.
pub fn origin(url: &str) -> Option<Result<(String, String), String>> {
    let (scheme, rest) = url.trim().split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return None;
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() || host.contains('@') {
        return None;
    }
    let host = host.to_ascii_lowercase();
    if scheme == "http" && !is_local(&host) {
        return Some(Err(format!(
            "{host} serves Woodpecker over plain HTTP. refrail sends a token only over HTTPS, so open the pipeline in the browser."
        )));
    }
    Some(Ok((scheme, host)))
}

/// The pipeline a Woodpecker page's address names: None when it is no pipeline page, Err when
/// it is one that refrail will not read (plain HTTP to another machine).
pub fn target(url: &str) -> Option<Result<Target, String>> {
    let (_, rest) = url.trim().split_once("://")?;
    let path = rest.split_once('/').map_or("", |(_, p)| p);
    let path = path.split(['?', '#']).next().unwrap_or("");
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let num = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<u64>().ok())
            .flatten()
    };
    let (repo, pipeline, pid) = match parts.as_slice() {
        ["repos", id, "pipeline", n] => (num(id)?, num(n)?, None),
        ["repos", id, "pipeline", n, p] => (num(id)?, num(n)?, Some(num(p)?)),
        _ => return None,
    };
    Some(origin(url)?.map(|(scheme, host)| Target {
        scheme,
        host,
        repo,
        pipeline,
        pid,
    }))
}

// ---------------------------------------------------------------------------------------------
// Tokens

/// Where the Woodpecker tokens are kept, by host.
pub trait Tokens: Send + Sync {
    fn get(&self, host: &str) -> Option<String>;
    fn set(&self, host: &str, token: &str) -> Result<(), String>;
    fn forget(&self, host: &str);
}

/// The OS keychain: one entry per host, "woodpecker ci.example.org" under the service "refrail".
pub struct Keychain;

fn entry(host: &str) -> keyring::Result<keyring::Entry> {
    keyring::Entry::new(KEYCHAIN_SERVICE, &format!("woodpecker {host}"))
}

impl Tokens for Keychain {
    fn get(&self, host: &str) -> Option<String> {
        entry(host)
            .ok()?
            .get_password()
            .ok()
            .filter(|t| !t.trim().is_empty())
    }

    fn set(&self, host: &str, token: &str) -> Result<(), String> {
        entry(host)
            .and_then(|e| e.set_password(token))
            .map_err(|e| format!("The keychain did not take the token: {e}"))
    }

    fn forget(&self, host: &str) {
        if let Ok(e) = entry(host) {
            let _ = e.delete_credential();
        }
    }
}

/// Tokens in memory, for tests: never the real keychain.
#[derive(Default)]
pub struct Memory(Mutex<HashMap<String, String>>);

impl Tokens for Memory {
    fn get(&self, host: &str) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(host)
            .cloned()
    }

    fn set(&self, host: &str, token: &str) -> Result<(), String> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(host.to_string(), token.to_string());
        Ok(())
    }

    fn forget(&self, host: &str) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(host);
    }
}

// ---------------------------------------------------------------------------------------------
// The pipeline

/// A pipeline's step, as `GET /api/repos/<id>/pipelines/<n>` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// Its id: what the logs route takes.
    pub id: u64,
    /// Its number within the pipeline: what the UI's addresses take.
    pub pid: u64,
    pub name: String,
    /// "success", "failure", "running", "pending", "skipped", "killed", "error", ...
    pub state: String,
    pub exit_code: i64,
    pub error: Option<String>,
    pub started: bool,
}

impl Step {
    pub fn failing(&self) -> bool {
        matches!(self.state.as_str(), "failure" | "error" | "killed")
    }

    pub fn running(&self) -> bool {
        matches!(self.state.as_str(), "pending" | "running" | "created")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workflow {
    pub pid: u64,
    pub name: String,
    pub state: String,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pipeline {
    pub number: u64,
    /// The pipeline's state: "running" until every workflow is done.
    pub status: String,
    pub workflows: Vec<Workflow>,
}

impl Pipeline {
    pub fn running(&self) -> bool {
        matches!(
            self.status.as_str(),
            "pending" | "running" | "created" | "blocked"
        ) || self
            .workflows
            .iter()
            .any(|w| w.steps.iter().any(Step::running))
    }

    /// Held until someone approves it in Woodpecker ("blocked"): no step runs before that.
    pub fn waits_for_approval(&self) -> bool {
        self.status == "blocked"
    }

    /// The steps a page shows: those of the workflow its pid names (a workflow's pid, or one
    /// of its steps'), else every workflow's.
    pub fn steps_for(&self, pid: Option<u64>) -> Vec<&Step> {
        let chosen = pid.and_then(|p| {
            self.workflows
                .iter()
                .find(|w| w.pid == p || w.steps.iter().any(|s| s.pid == p))
        });
        match chosen {
            Some(w) => w.steps.iter().collect(),
            None => self.workflows.iter().flat_map(|w| &w.steps).collect(),
        }
    }
}

pub fn parse_pipeline(v: &Value) -> Pipeline {
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let num = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
    let workflows = v
        .get("workflows")
        .and_then(Value::as_array)
        .map(|ws| {
            ws.iter()
                .map(|w| Workflow {
                    pid: num(w, "pid"),
                    name: text(w, "name"),
                    state: text(w, "state"),
                    steps: w
                        .get("children")
                        .and_then(Value::as_array)
                        .map(|ss| {
                            ss.iter()
                                .map(|s| {
                                    let state = text(s, "state");
                                    Step {
                                        id: num(s, "id"),
                                        pid: num(s, "pid"),
                                        name: text(s, "name"),
                                        started: num(s, "started") > 0
                                            || matches!(
                                                state.as_str(),
                                                "running" | "success" | "failure" | "killed"
                                            ),
                                        state,
                                        exit_code: s
                                            .get("exit_code")
                                            .and_then(Value::as_i64)
                                            .unwrap_or(0),
                                        error: s
                                            .get("error")
                                            .and_then(Value::as_str)
                                            .filter(|e| !e.is_empty())
                                            .map(str::to_string),
                                    }
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default();
    Pipeline {
        number: num(v, "number"),
        status: text(v, "status"),
        workflows,
    }
}

/// A step's log lines: the output (stdout and stderr) of `GET /api/repos/<id>/logs/<n>/<step>`,
/// in order. Exit-code, metadata and progress entries are left out.
pub fn parse_log(v: &Value) -> Vec<String> {
    let Some(entries) = v.as_array() else {
        return Vec::new();
    };
    let mut entries: Vec<&Value> = entries
        .iter()
        .filter(|e| matches!(e.get("type").and_then(Value::as_u64), Some(0 | 1) | None))
        .collect();
    entries.sort_by_key(|e| e.get("line").and_then(Value::as_u64).unwrap_or(0));
    let mut lines = Vec::new();
    for e in entries {
        let data = e
            .get("data")
            .and_then(Value::as_str)
            .and_then(base64)
            .unwrap_or_default();
        let text = String::from_utf8_lossy(&data);
        for line in text.trim_end_matches('\n').split('\n') {
            lines.push(line.to_string());
        }
    }
    lines
}

/// Standard or URL-safe base64, padded or not: Go's JSON for a byte slice.
pub fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3 + 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for b in text.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b'\r' | b'\n' => continue,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------------------------------
// The client

/// Why a pipeline or a log could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WoodpeckerError {
    /// No token is saved for this host.
    NoToken(String),
    /// The host turned its token down.
    Rejected(String),
    Other(String),
}

impl std::fmt::Display for WoodpeckerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WoodpeckerError::NoToken(h) => write!(
                f,
                "No Woodpecker token is saved for {h}; add one to read its logs here."
            ),
            WoodpeckerError::Rejected(h) => {
                write!(f, "{h} turned the Woodpecker token down; save a new one.")
            }
            WoodpeckerError::Other(e) => write!(f, "{e}"),
        }
    }
}

pub struct Woodpecker {
    agent: ureq::Agent,
    tokens: Box<dyn Tokens>,
}

impl Woodpecker {
    pub fn new(tokens: Box<dyn Tokens>) -> Woodpecker {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .max_redirects(0)
            .user_agent("refrail")
            .proxy(ureq::Proxy::try_from_env())
            .build()
            .into();
        Woodpecker { agent, tokens }
    }

    pub fn has_token(&self, host: &str) -> bool {
        self.tokens.get(host).is_some()
    }

    /// Checks a token with the server (`GET /api/user`) and saves it for that host. `base` is
    /// the server's address or any page on it. Returns who the token belongs to.
    pub fn save_token(&self, base: &str, token: &str) -> Result<String, String> {
        let token = token.trim();
        if token.is_empty() {
            return Err("The token is empty.".into());
        }
        let (scheme, host) = origin(base).ok_or("Not a Woodpecker address.")??;
        let body = self
            .get(&scheme, &host, "/api/user", token)
            .map_err(|e| e.to_string())?;
        let user: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        let login = user["login"]
            .as_str()
            .ok_or_else(|| format!("{host} did not say whose token it is"))?
            .to_string();
        self.tokens.set(&host, token)?;
        Ok(login)
    }

    pub fn forget_token(&self, host: &str) {
        self.tokens.forget(&host.to_ascii_lowercase());
    }

    fn get(
        &self,
        scheme: &str,
        host: &str,
        path: &str,
        token: &str,
    ) -> Result<Vec<u8>, WoodpeckerError> {
        let other = |e: String| WoodpeckerError::Other(e);
        let url = format!("{scheme}://{host}{path}");
        let _permit = LIMITER.acquire();
        let mut resp = self
            .agent
            .get(&url)
            .header("Authorization", &format!("Bearer {token}"))
            .header("Accept", "application/json")
            .call()
            .map_err(|e| other(format!("{host} could not be reached: {e}")))?;
        match resp.status().as_u16() {
            200 => {}
            401 | 403 => return Err(WoodpeckerError::Rejected(host.to_string())),
            404 => return Err(other(format!("{host} has no such pipeline or step (404)."))),
            s @ 300..=399 => {
                return Err(other(format!(
                    "{host} answered {s} with a redirect; refrail does not follow it with the token."
                )));
            }
            s => return Err(other(format!("{host} answered HTTP {s}."))),
        }
        let mut body = Vec::new();
        resp.body_mut()
            .as_reader()
            .take(MAX_JSON)
            .read_to_end(&mut body)
            .map_err(|e| other(format!("{host}: {e}")))?;
        Ok(body)
    }

    fn token(&self, t: &Target) -> Result<String, WoodpeckerError> {
        self.tokens
            .get(&t.host)
            .ok_or_else(|| WoodpeckerError::NoToken(t.host.clone()))
    }

    fn json(&self, t: &Target, path: &str) -> Result<Value, WoodpeckerError> {
        let token = self.token(t)?;
        let body = self.get(&t.scheme, &t.host, path, &token)?;
        serde_json::from_slice(&body).map_err(|e| {
            WoodpeckerError::Other(format!(
                "{} answered something that is not JSON: {e}",
                t.host
            ))
        })
    }

    pub fn pipeline(&self, t: &Target) -> Result<Pipeline, WoodpeckerError> {
        let v = self.json(
            t,
            &format!("/api/repos/{}/pipelines/{}", t.repo, t.pipeline),
        )?;
        Ok(parse_pipeline(&v))
    }

    pub fn step_log(&self, t: &Target, step: u64) -> Result<Vec<String>, WoodpeckerError> {
        let v = self.json(
            t,
            &format!("/api/repos/{}/logs/{}/{step}", t.repo, t.pipeline),
        )?;
        Ok(parse_log(&v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_a_pipeline_address_and_refuses_plain_http_elsewhere() {
        let t = target("https://CI.Example.org/repos/7/pipeline/390/1")
            .unwrap()
            .unwrap();
        assert_eq!(
            t,
            Target {
                scheme: "https".into(),
                host: "ci.example.org".into(),
                repo: 7,
                pipeline: 390,
                pid: Some(1),
            }
        );
        assert_eq!(t.base(), "https://ci.example.org");
        let t = target("https://ci.example.org/repos/7/pipeline/390?x=1")
            .unwrap()
            .unwrap();
        assert_eq!((t.pipeline, t.pid), (390, None));
        assert!(
            target("http://127.0.0.1:9472/repos/1/pipeline/2")
                .unwrap()
                .is_ok(),
            "a server on this machine"
        );
        let refused = target("http://ci.example.org/repos/7/pipeline/390").unwrap();
        assert!(refused.unwrap_err().contains("plain HTTP"));
        for other in [
            "https://github.com/o/r/actions/runs/1/job/2",
            "https://ci.example.org/repos/7/pipeline/x",
            "https://ci.example.org/repos/7/pipeline/390/1/2",
            "https://user@ci.example.org/repos/7/pipeline/390",
            "ftp://ci.example.org/repos/7/pipeline/390",
        ] {
            assert_eq!(target(other), None, "{other}");
        }
    }

    #[test]
    fn decodes_base64_log_lines_and_picks_a_workflows_steps() {
        assert_eq!(base64("aGVsbG8gd29ybGQ=").unwrap(), b"hello world");
        assert_eq!(base64("aGk").unwrap(), b"hi");
        assert_eq!(base64("not base64!"), None);
        let log = json!([
            { "line": 1, "type": 0, "data": "c2Vjb25k" },
            { "line": 0, "type": 0, "data": "Zmlyc3Q=" },
            { "line": 2, "type": 2, "data": "MQ==" },
            { "line": 3, "type": 1, "data": null }
        ]);
        assert_eq!(parse_log(&log), vec!["first", "second", ""]);
        let p = parse_pipeline(&json!({ "number": 390, "status": "failure", "workflows": [
            { "pid": 1, "name": "build", "state": "failure", "children": [
                { "id": 11, "pid": 2, "name": "clone", "state": "success", "exit_code": 0, "started": 5 },
                { "id": 12, "pid": 3, "name": "test", "state": "failure", "exit_code": 1, "started": 6 }
            ]},
            { "pid": 4, "name": "docs", "state": "skipped", "children": [
                { "id": 13, "pid": 5, "name": "build-docs", "state": "skipped", "exit_code": 0 }
            ]}
        ]}));
        assert!(!p.running());
        let names = |pid| {
            p.steps_for(pid)
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(Some(1)), ["clone", "test"], "a workflow's pid");
        assert_eq!(
            names(Some(3)),
            ["clone", "test"],
            "a step's pid: its workflow"
        );
        assert_eq!(names(None), ["clone", "test", "build-docs"]);
        assert!(p.steps_for(Some(3))[1].failing());
        assert!(!p.steps_for(None)[2].started);
    }
}
