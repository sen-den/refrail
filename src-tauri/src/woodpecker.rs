//! Woodpecker CI: a pipeline's workflows and steps, and a step's log, for the log tab (phase
//! 33); a repo's pipelines, cron jobs and the actions on them, for the CI tab (phase 55).
//!
//! A pipeline is found from a commit status's target, `https://<host>/repos/<id>/pipeline/<n>`
//! with an optional `/<pid>` (a workflow's or a step's number within the pipeline, as the
//! Woodpecker UI numbers them). The API (Woodpecker 3, checked in the source of 3.18.1) is
//! `GET /api/repos/<id>/pipelines/<n>` (its workflows, each with its steps and their ids) and
//! `GET /api/repos/<id>/logs/<n>/<step id>` (the step's log lines, base64 in JSON), both with
//! `Authorization: Bearer <token>`. The writes are in `ci`, which names each request.
//!
//! Each server has its own token, which the author saves in a dialog; it is kept in the OS
//! keychain, one entry per host. A token is sent only to the host it was saved for, only over
//! HTTPS (a server on this machine excepted, for tests and sandboxes), and redirects are not
//! followed, so it cannot be carried anywhere else.

use std::collections::{HashMap, VecDeque};
use std::io::{BufReader, Read};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::de::{Deserializer, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::git::Limiter;

const KEYCHAIN_SERVICE: &str = "refrail";
const TIMEOUT: Duration = Duration::from_secs(30);
/// A server that cannot be reached at all (a VPN that is off) is given up on sooner.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// `current` asks again about a pipeline that is not over after this long...
const LIVE_TTL: Duration = Duration::from_secs(10);
/// ...and about one that is not there, or a host that failed, after this long.
const FAILED_TTL: Duration = Duration::from_secs(60);
/// An answer as JSON is read up to this size. A step's log is not: `read_log` takes it entry by
/// entry, however long it is.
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

    pub fn server(&self) -> Server {
        Server {
            scheme: self.scheme.clone(),
            host: self.host.clone(),
        }
    }
}

/// A Woodpecker server: where its API is, and the key of its token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    /// "https", or "http" for a server on this machine.
    pub scheme: String,
    /// `host` or `host:port`, lowercase.
    pub host: String,
}

impl Server {
    /// The server of an address (the server's own or any page on it).
    pub fn parse(url: &str) -> Result<Server, String> {
        match origin(url) {
            None => Err(format!("{} is not a Woodpecker address.", url.trim())),
            Some(Err(e)) => Err(e),
            Some(Ok((scheme, host))) => Ok(Server { scheme, host }),
        }
    }

    pub fn base(&self) -> String {
        format!("{}://{}", self.scheme, self.host)
    }
}

/// An HTTP method refrail sends to Woodpecker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
        }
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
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
    /// When it started and finished, in seconds since the epoch (0: not yet).
    pub began: i64,
    pub ended: i64,
}

impl Step {
    pub fn failing(&self) -> bool {
        matches!(self.state.as_str(), "failure" | "error" | "killed")
    }

    pub fn running(&self) -> bool {
        matches!(self.state.as_str(), "pending" | "running" | "created")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Workflow {
    pub pid: u64,
    pub name: String,
    pub state: String,
    pub error: Option<String>,
    pub began: i64,
    pub ended: i64,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pipeline {
    pub number: u64,
    /// The pipeline's state: "running" until every workflow is done.
    pub status: String,
    pub workflows: Vec<Workflow>,
    /// What the list says of it: its event, commit, branch and times.
    pub run: Run,
}

/// A pipeline as `GET /api/repos/<id>/pipelines` lists it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub number: u64,
    /// "push", "pull_request", "tag", "release", "deployment", "cron", "manual", ...
    pub event: String,
    /// "pending", "running", "success", "failure", "killed", "error", "blocked", "declined", ...
    pub status: String,
    pub branch: String,
    /// The ref it ran for: `refs/heads/dev`, `refs/pull/12/head`, a tag.
    pub reference: String,
    /// A deployment's target.
    pub deploy_to: String,
    pub commit: String,
    /// The commit message's first line.
    pub subject: String,
    pub author: String,
    /// A cron pipeline's job.
    pub cron: String,
    /// Who approved or declined a held pipeline.
    pub reviewed_by: String,
    /// Seconds since the epoch; 0 for not yet.
    pub created: i64,
    pub started: i64,
    pub finished: i64,
    /// The pipeline's own errors (a config that does not parse, say), not its steps'.
    pub errors: Vec<String>,
    /// The variables it was started with.
    pub variables: Vec<(String, String)>,
}

impl Run {
    /// Not over yet: it runs, waits for an agent, or waits for approval.
    pub fn live(&self) -> bool {
        matches!(
            self.status.as_str(),
            "pending" | "running" | "created" | "blocked"
        )
    }
}

pub fn parse_run(v: &Value) -> Run {
    let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let time = |k: &str| v.get(k).and_then(Value::as_i64).unwrap_or(0);
    let message = text("message");
    let mut variables: Vec<(String, String)> = v
        .get("variables")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .map(|(k, x)| (k.clone(), x.as_str().unwrap_or("").to_string()))
                .collect()
        })
        .unwrap_or_default();
    variables.sort();
    Run {
        number: v.get("number").and_then(Value::as_u64).unwrap_or(0),
        event: text("event"),
        status: text("status"),
        branch: text("branch"),
        reference: text("ref"),
        deploy_to: text("deploy_to"),
        commit: text("commit"),
        subject: message.lines().next().unwrap_or("").trim().to_string(),
        author: text("author"),
        cron: text("cron"),
        reviewed_by: text("reviewed_by"),
        created: time("created"),
        started: time("started"),
        finished: time("finished"),
        errors: v
            .get("errors")
            .and_then(Value::as_array)
            .map(|es| {
                es.iter()
                    .filter_map(|e| e.get("message").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        variables,
    }
}

/// A repo's cron job, as `GET /api/repos/<id>/cron` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cron {
    pub id: u64,
    pub name: String,
    pub branch: String,
    pub schedule: String,
    /// Seconds since the epoch.
    pub next: i64,
    pub enabled: bool,
}

pub fn parse_cron(v: &Value) -> Cron {
    let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    Cron {
        id: v.get("id").and_then(Value::as_u64).unwrap_or(0),
        name: text("name"),
        branch: text("branch"),
        schedule: text("schedule"),
        next: v.get("next_exec").and_then(Value::as_i64).unwrap_or(0),
        enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(true),
    }
}

/// A repo as Woodpecker knows it (`GET /api/repos/lookup/<owner>/<name>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteRepo {
    pub id: u64,
    pub full_name: String,
    pub allow_deploy: bool,
    pub config_file: String,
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
    let time = |v: &Value, k: &str| v.get(k).and_then(Value::as_i64).unwrap_or(0);
    let error = |v: &Value| {
        v.get("error")
            .and_then(Value::as_str)
            .filter(|e| !e.is_empty())
            .map(str::to_string)
    };
    let workflows = v
        .get("workflows")
        .and_then(Value::as_array)
        .map(|ws| {
            ws.iter()
                .map(|w| Workflow {
                    pid: num(w, "pid"),
                    name: text(w, "name"),
                    state: text(w, "state"),
                    error: error(w),
                    began: time(w, "started"),
                    ended: time(w, "finished"),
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
                                        error: error(s),
                                        began: time(s, "started"),
                                        ended: time(s, "finished"),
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
        run: parse_run(v),
    }
}

/// The end of a step's log.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LogTail {
    pub lines: Vec<String>,
    /// Bytes left out before them.
    pub left_out: usize,
}

/// A log entry, as Woodpecker sends it.
#[derive(Deserialize)]
struct LogEntry {
    #[serde(default, rename = "type")]
    kind: Option<u64>,
    #[serde(default)]
    line: Option<u64>,
    #[serde(default)]
    data: Option<String>,
}

/// A step's log lines: the output (stdout and stderr) of `GET /api/repos/<id>/logs/<n>/<step>`,
/// in order. Exit-code, metadata and progress entries are left out. Entries are taken one by
/// one and only the last ones, `max` bytes of text, are held, so a long log costs no more than
/// that.
pub fn read_log(reader: impl Read, max: usize) -> serde_json::Result<LogTail> {
    struct Entries {
        max: usize,
    }
    impl<'de> Visitor<'de> for Entries {
        type Value = LogTail;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a list of log entries")
        }

        /// `null`: a step with no output.
        fn visit_unit<E>(self) -> Result<LogTail, E> {
            Ok(LogTail::default())
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<LogTail, A::Error> {
            let mut held: VecDeque<(u64, String)> = VecDeque::new();
            let (mut bytes, mut left_out) = (0, 0);
            while let Some(e) = seq.next_element::<LogEntry>()? {
                if !matches!(e.kind, Some(0 | 1) | None) {
                    continue;
                }
                let data = e.data.as_deref().and_then(base64).unwrap_or_default();
                let text = String::from_utf8_lossy(&data).into_owned();
                bytes += text.len() + 1;
                held.push_back((e.line.unwrap_or(0), text));
                while bytes > self.max && held.len() > 1 {
                    let size = held.pop_front().map_or(0, |(_, t)| t.len() + 1);
                    bytes -= size;
                    left_out += size;
                }
            }
            held.make_contiguous().sort_by_key(|(line, _)| *line);
            let mut lines = Vec::with_capacity(held.len());
            for (_, text) in held {
                lines.extend(text.trim_end_matches('\n').split('\n').map(str::to_string));
            }
            Ok(LogTail { lines, left_out })
        }
    }
    let mut json =
        serde_json::Deserializer::from_reader(BufReader::with_capacity(64 * 1024, reader));
    let log = json.deserialize_any(Entries { max })?;
    json.end()?;
    Ok(log)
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

/// Why a pipeline or a log could not be read, or an action not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WoodpeckerError {
    /// No token is saved for this host.
    NoToken(String),
    /// The host turned its token down.
    Rejected(String),
    /// The token is good but may not do this (a write's 403): the host, and what it said.
    Forbidden(String, String),
    /// The host has no such pipeline, step or repo (a read's 404).
    Missing(String),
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
            WoodpeckerError::Forbidden(h, said) if said.is_empty() => write!(
                f,
                "{h} refused this token: it has no push rights on the repo (403)."
            ),
            WoodpeckerError::Forbidden(h, said) => write!(f, "{h} refused: {said} (403)."),
            WoodpeckerError::Missing(h) => {
                write!(f, "{h} has no such pipeline, step or repo (404).")
            }
            WoodpeckerError::Other(e) => write!(f, "{e}"),
        }
    }
}

/// What a server said in an error's body, shortened: Woodpecker answers a refusal with the
/// reason as text or as JSON's `message`.
fn said(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let text = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| text.to_string());
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.starts_with('{') || text.starts_with('<') {
        return String::new();
    }
    let mut short: String = text.chars().take(200).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    short
}

/// A pipeline by its server's address, its repo's id there and its number.
type PipelineKey = (String, u64, u64);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Woodpecker {
    agent: ureq::Agent,
    tokens: Box<dyn Tokens>,
    /// What `current` read, and when; None: the server has no such pipeline.
    seen: Mutex<HashMap<PipelineKey, (Instant, Option<Pipeline>)>>,
    /// Hosts that could not be reached or turned the token down, and when.
    down: Mutex<HashMap<String, Instant>>,
}

impl Woodpecker {
    pub fn new(tokens: Box<dyn Tokens>) -> Woodpecker {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .http_status_as_error(false)
            .max_redirects(0)
            .user_agent("refrail")
            .proxy(ureq::Proxy::try_from_env())
            .build()
            .into();
        Woodpecker {
            agent,
            tokens,
            seen: Mutex::new(HashMap::new()),
            down: Mutex::new(HashMap::new()),
        }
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
        lock(&self.down).remove(&host);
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
        self.request(scheme, host, Method::Get, path, None, token)
            .map(|(_, body)| body)
    }

    /// One request with the token: its status (200 or 204) and body. A 401 is the token turned
    /// down; a 403 is `Rejected` for a read and `Forbidden`, with the server's reason, for a
    /// write. Redirects are refused, so the token goes nowhere else.
    fn request(
        &self,
        scheme: &str,
        host: &str,
        method: Method,
        path: &str,
        body: Option<&Value>,
        token: &str,
    ) -> Result<(u16, Vec<u8>), WoodpeckerError> {
        self.send(scheme, host, method, path, body, token, |status, reader| {
            let mut bytes = Vec::new();
            reader
                .take(MAX_JSON)
                .read_to_end(&mut bytes)
                .map_err(|e| WoodpeckerError::Other(format!("{host}: {e}")))?;
            Ok((status, bytes))
        })
    }

    /// `request`, with a good answer's body given to `take` as it arrives.
    #[allow(clippy::too_many_arguments)]
    fn send<T>(
        &self,
        scheme: &str,
        host: &str,
        method: Method,
        path: &str,
        body: Option<&Value>,
        token: &str,
        take: impl FnOnce(u16, &mut dyn Read) -> Result<T, WoodpeckerError>,
    ) -> Result<T, WoodpeckerError> {
        let other = |e: String| WoodpeckerError::Other(e);
        let url = format!("{scheme}://{host}{path}");
        let auth = format!("Bearer {token}");
        let _permit = LIMITER.acquire();
        let sent = match method {
            Method::Get => self
                .agent
                .get(&url)
                .header("Authorization", &auth)
                .header("Accept", "application/json")
                .call(),
            Method::Post => {
                let req = self
                    .agent
                    .post(&url)
                    .header("Authorization", &auth)
                    .header("Accept", "application/json");
                match body {
                    Some(b) => req
                        .header("Content-Type", "application/json")
                        .send(b.to_string()),
                    None => req.send_empty(),
                }
            }
        };
        let mut resp = sent.map_err(|e| other(format!("{host} could not be reached: {e}")))?;
        let status = resp.status().as_u16();
        if matches!(status, 200 | 204) {
            return take(status, &mut resp.body_mut().as_reader());
        }
        let mut bytes = Vec::new();
        resp.body_mut()
            .as_reader()
            .take(MAX_JSON)
            .read_to_end(&mut bytes)
            .map_err(|e| other(format!("{host}: {e}")))?;
        match status {
            401 => Err(WoodpeckerError::Rejected(host.to_string())),
            403 if method == Method::Get => Err(WoodpeckerError::Rejected(host.to_string())),
            403 => Err(WoodpeckerError::Forbidden(host.to_string(), said(&bytes))),
            404 if method == Method::Get => Err(WoodpeckerError::Missing(host.to_string())),
            s @ 300..=399 => Err(other(format!(
                "{host} answered {s} with a redirect; refrail does not follow it with the token."
            ))),
            s => {
                let said = said(&bytes);
                Err(other(if said.is_empty() {
                    format!("{host} answered HTTP {s}.")
                } else {
                    format!("{host} answered HTTP {s}: {said}")
                }))
            }
        }
    }

    fn token_for(&self, host: &str) -> Result<String, WoodpeckerError> {
        self.tokens
            .get(host)
            .ok_or_else(|| WoodpeckerError::NoToken(host.to_string()))
    }

    fn token(&self, t: &Target) -> Result<String, WoodpeckerError> {
        self.token_for(&t.host)
    }

    fn parse_json(host: &str, body: &[u8]) -> Result<Value, WoodpeckerError> {
        serde_json::from_slice(body).map_err(|e| {
            WoodpeckerError::Other(format!("{host} answered something that is not JSON: {e}"))
        })
    }

    fn json(&self, t: &Target, path: &str) -> Result<Value, WoodpeckerError> {
        let token = self.token(t)?;
        let body = self.get(&t.scheme, &t.host, path, &token)?;
        Self::parse_json(&t.host, &body)
    }

    /// A GET on a server, as JSON.
    pub fn read(&self, s: &Server, path: &str) -> Result<Value, WoodpeckerError> {
        let token = self.token_for(&s.host)?;
        let body = self.get(&s.scheme, &s.host, path, &token)?;
        Self::parse_json(&s.host, &body)
    }

    /// A POST on a server: its JSON answer, or None for 204 (No Content).
    pub fn post(
        &self,
        s: &Server,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Option<Value>, WoodpeckerError> {
        let token = self.token_for(&s.host)?;
        let (status, bytes) = self.request(&s.scheme, &s.host, Method::Post, path, body, &token)?;
        if status == 204 || bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(None);
        }
        Self::parse_json(&s.host, &bytes).map(Some)
    }

    pub fn pipeline(&self, t: &Target) -> Result<Pipeline, WoodpeckerError> {
        let v = self.json(
            t,
            &format!("/api/repos/{}/pipelines/{}", t.repo, t.pipeline),
        )?;
        Ok(parse_pipeline(&v))
    }

    /// The pipeline as it is now, for a CI mark: one that is over is read once, any other again
    /// after [`LIVE_TTL`]. None when it cannot be told: no token, no such pipeline, `budget`
    /// (the requests the caller still allows) spent, or a host that failed, which is then left
    /// alone for [`FAILED_TTL`].
    pub fn current(&self, t: &Target, budget: &mut usize) -> Option<Pipeline> {
        let key = (t.base(), t.repo, t.pipeline);
        if let Some((at, p)) = lock(&self.seen).get(&key) {
            let fresh = match p {
                Some(p) => !p.running() || at.elapsed() < LIVE_TTL,
                None => at.elapsed() < FAILED_TTL,
            };
            if fresh {
                return p.clone();
            }
        }
        let down = lock(&self.down)
            .get(&t.host)
            .is_some_and(|at| at.elapsed() < FAILED_TTL);
        if down || *budget == 0 {
            return None;
        }
        let read = match self.pipeline(t) {
            Ok(p) => Some(p),
            Err(WoodpeckerError::NoToken(_)) => return None,
            // Only this pipeline is missing: the host answers.
            Err(WoodpeckerError::Missing(_)) => None,
            Err(_) => {
                lock(&self.down).insert(t.host.clone(), Instant::now());
                return None;
            }
        };
        *budget -= 1;
        lock(&self.seen).insert(key, (Instant::now(), read.clone()));
        read
    }

    /// The end of a step's log: `max` bytes of its text at most.
    pub fn step_log(&self, t: &Target, step: u64, max: usize) -> Result<LogTail, WoodpeckerError> {
        let token = self.token(t)?;
        let path = format!("/api/repos/{}/logs/{}/{step}", t.repo, t.pipeline);
        self.send(
            &t.scheme,
            &t.host,
            Method::Get,
            &path,
            None,
            &token,
            |_, body| {
                read_log(body, max).map_err(|e| {
                    WoodpeckerError::Other(format!("{}'s log could not be read: {e}", t.host))
                })
            },
        )
    }

    /// A page of a repo's pipelines, newest first; `query` is the filter's query string.
    pub fn runs(&self, s: &Server, repo: u64, query: &str) -> Result<Vec<Run>, WoodpeckerError> {
        let v = self.read(s, &format!("/api/repos/{repo}/pipelines?{query}"))?;
        Ok(v.as_array()
            .map(|a| a.iter().map(parse_run).collect())
            .unwrap_or_default())
    }

    /// One pipeline with its workflows and steps.
    pub fn pipeline_of(&self, s: &Server, repo: u64, n: u64) -> Result<Pipeline, WoodpeckerError> {
        let v = self.read(s, &format!("/api/repos/{repo}/pipelines/{n}"))?;
        Ok(parse_pipeline(&v))
    }

    pub fn crons(&self, s: &Server, repo: u64) -> Result<Vec<Cron>, WoodpeckerError> {
        let v = self.read(s, &format!("/api/repos/{repo}/cron"))?;
        Ok(v.as_array()
            .map(|a| a.iter().map(parse_cron).collect())
            .unwrap_or_default())
    }

    /// A repo by its forge name (`owner/name`).
    pub fn lookup(&self, s: &Server, full_name: &str) -> Result<RemoteRepo, WoodpeckerError> {
        let v = self.read(s, &format!("/api/repos/lookup/{full_name}"))?;
        Self::remote_repo(s, &v, full_name)
    }

    /// A repo by its id there: where its pipelines are, and whether it allows deployments.
    pub fn repo_by_id(&self, s: &Server, id: u64) -> Result<RemoteRepo, WoodpeckerError> {
        let v = self.read(s, &format!("/api/repos/{id}"))?;
        Self::remote_repo(s, &v, &format!("repo {id}"))
    }

    fn remote_repo(s: &Server, v: &Value, what: &str) -> Result<RemoteRepo, WoodpeckerError> {
        let id = v.get("id").and_then(Value::as_u64).ok_or_else(|| {
            WoodpeckerError::Other(format!("{} did not give {what}'s id", s.host))
        })?;
        let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        Ok(RemoteRepo {
            id,
            full_name: text("full_name"),
            allow_deploy: v
                .get("allow_deploy")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            config_file: text("config_file"),
        })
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
        let log = log.to_string();
        let all = read_log(log.as_bytes(), 1000).unwrap();
        assert_eq!(
            (all.lines, all.left_out),
            (vec!["first".into(), "second".into(), "".into()], 0)
        );
        assert_eq!(
            read_log("null".as_bytes(), 1000).unwrap(),
            LogTail::default()
        );
        assert!(read_log(&log.as_bytes()[..log.len() - 3], 1000).is_err());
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
