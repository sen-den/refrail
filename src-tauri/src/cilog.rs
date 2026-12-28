//! CI logs: a failed or running check's log, read from GitHub Actions or a Woodpecker server and
//! shown in a log tab, the failing step first, as plain text. Read only.
//!
//! Every token goes only to its own host: GitHub's to its API host (the storage host GitHub
//! redirects a log to gets none, see `Github::actions_log`), a Woodpecker token to the server
//! it was saved for, over HTTPS (see `woodpecker`).

use std::collections::VecDeque;
use std::io::Read;
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::github::{Check, CiState, Github, GithubError};
use crate::woodpecker::{self, Target, Woodpecker, WoodpeckerError};

/// What a log may hold, shared among its steps by `share`.
pub const MAX_LOG: usize = 50 * 1024 * 1024;
/// The end every step keeps, however long the others are.
const STEP_END: usize = 256 * 1024;
/// What a line counts as at least, so that a log is at most about 546,000 lines: a page is no
/// taller than 33.5 million device pixels, and the lines past that (18 pixels each, times the
/// display's scaling, up to 300%) could not be scrolled to.
const LINE_COST: usize = 96;
/// Logs of finished checks kept in memory, and the text they may hold together.
const KEPT: usize = 10;
const KEPT_BYTES: usize = 2 * MAX_LOG;

/// A check whose log to read: the commit, and the check as its CI lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogRef {
    pub oid: String,
    pub check: Check,
}

/// Where a check's log is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A GitHub Actions job.
    Actions {
        owner: String,
        name: String,
        job: u64,
    },
    /// A Woodpecker pipeline, and the workflow or step its page names.
    Woodpecker(Target),
}

impl Source {
    fn key(&self) -> String {
        match self {
            Source::Actions { owner, name, job } => format!("actions {owner}/{name} {job}"),
            Source::Woodpecker(t) => {
                format!(
                    "woodpecker {} {} {} {:?}",
                    t.base(),
                    t.repo,
                    t.pipeline,
                    t.pid
                )
            }
        }
    }
}

/// A GitHub Actions job from its check run's page (`github.com/<o>/<r>/actions/runs/<run>/job/<job>`,
/// or the older `github.com/<o>/<r>/runs/<id>`); the check run's id, when known, is the job's.
fn actions_job(url: &str, id: Option<u64>) -> Option<Source> {
    let rest = url.trim().strip_prefix("https://github.com/")?;
    let path = rest.split(['?', '#']).next().unwrap_or("");
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let num = |s: &str| s.parse::<u64>().ok();
    let (owner, name, job) = match parts.as_slice() {
        [o, n, "actions", "runs", _, "job", j] => (o, n, num(j)?),
        [o, n, "runs", j] => (o, n, num(j)?),
        _ => return None,
    };
    Some(Source::Actions {
        owner: owner.to_string(),
        name: name.to_string(),
        job: id.unwrap_or(job),
    })
}

/// Where a check's log can be read: None when refrail cannot read it (only its page can be
/// opened), Err when it will not (a Woodpecker server over plain HTTP).
pub fn source_of(check: &Check) -> Result<Option<Source>, String> {
    let Some(url) = check.url.as_deref() else {
        return Ok(None);
    };
    if let Some(s) = actions_job(url, check.id) {
        return Ok(Some(s));
    }
    match woodpecker::target(url) {
        Some(Ok(t)) => Ok(Some(Source::Woodpecker(t))),
        Some(Err(e)) => Err(e),
        None => Ok(None),
    }
}

/// What the CI popover shows about a check's log before reading it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogSource {
    /// "actions" or "woodpecker"; None when refrail cannot read this check's log.
    pub kind: Option<&'static str>,
    /// A Woodpecker server: `ci.example.org`, and its address.
    pub host: Option<String>,
    pub base: Option<String>,
    /// A token is saved for it (GitHub Actions uses GitHub's).
    pub token: bool,
    /// Why refrail will not read it.
    pub refused: Option<String>,
}

/// A Woodpecker server that needs a token first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenHost {
    pub host: String,
    pub base: String,
}

/// Why a log could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogError {
    pub message: String,
    /// The server to save a token for, when that is what is missing.
    pub token_for: Option<TokenHost>,
}

impl LogError {
    fn plain(message: impl Into<String>) -> LogError {
        LogError {
            message: message.into(),
            token_for: None,
        }
    }
}

/// A log, in sections.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CiLog {
    /// "GitHub Actions" or "Woodpecker".
    pub source: &'static str,
    pub check: String,
    pub url: Option<String>,
    /// Still running: read it again for more.
    pub running: bool,
    /// Held until someone approves it in the CI (Woodpecker's "blocked"): no step has run, and
    /// `running` stays true so the next read asks again.
    pub waits_for_approval: bool,
    /// The failing steps first, then the others in their order.
    pub sections: Vec<Section>,
    /// Bytes left out in all: each section's `left_out`, and what a GitHub Actions job's log lost
    /// before its first section.
    pub left_out: usize,
    /// The Woodpecker server it came from, for its token dialog.
    pub server: Option<TokenHost>,
}

/// A step of a log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Section {
    pub title: String,
    /// "failure", "success", "running", "skipped", ...: None when the log does not say.
    pub state: Option<String>,
    pub failing: bool,
    pub exit_code: Option<i64>,
    /// Plain text: no ANSI codes, no runner markers.
    pub lines: Vec<String>,
    /// Bytes left out of its start.
    pub left_out: usize,
}

impl Section {
    fn new(title: impl Into<String>) -> Section {
        Section {
            title: title.into(),
            state: None,
            failing: false,
            exit_code: None,
            lines: Vec::new(),
            left_out: 0,
        }
    }

    fn cost(&self) -> usize {
        self.lines.iter().map(|l| cost(l)).sum()
    }

    /// Keeps its last lines that cost at most `room` (the end of the last one, when that alone is
    /// longer), and counts the rest as left out.
    fn keep_end(&mut self, room: usize) {
        let mut kept = 0;
        let mut from = self.lines.len();
        while from > 0 && kept + cost(&self.lines[from - 1]) <= room {
            from -= 1;
            kept += cost(&self.lines[from]);
        }
        if from == self.lines.len()
            && let Some(last) = self.lines.last_mut()
        {
            let mut at = last.len().saturating_sub(room);
            while !last.is_char_boundary(at) {
                at += 1;
            }
            self.left_out += at;
            last.drain(..at);
            from -= 1;
        }
        self.left_out += self.lines.drain(..from).map(|l| l.len() + 1).sum::<usize>();
        self.lines.shrink_to_fit();
    }
}

fn cost(line: &str) -> usize {
    (line.len() + 1).max(LINE_COST)
}

/// A line as a terminal would show it: what follows its last carriage return, without ANSI
/// escape codes or other control characters (tabs kept).
pub fn plain(line: &str) -> String {
    let line = line.trim_end_matches('\r');
    let line = line.rfind('\r').map_or(line, |i| &line[i + 1..]);
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.next() {
                // CSI: parameters, then a final byte from @ to ~.
                Some('[') => {
                    for n in chars.by_ref() {
                        if ('\x40'..='\x7e').contains(&n) {
                            break;
                        }
                    }
                }
                // OSC: up to BEL or ESC \.
                Some(']') => {
                    while let Some(n) = chars.next() {
                        if n == '\x07' {
                            break;
                        }
                        if n == '\x1b' {
                            if chars.peek() == Some(&'\\') {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if c == '\t' || !c.is_control() {
            out.push(c);
        }
    }
    out
}

/// A GitHub Actions log line without its timestamp (`2026-12-05T19:11:32.8240784Z `).
fn untimed(line: &str) -> &str {
    let b = line.as_bytes();
    let stamped =
        b.len() >= 20 && b[..4].iter().all(u8::is_ascii_digit) && b[4] == b'-' && b[10] == b'T';
    if !stamped {
        return line;
    }
    match line.find('Z') {
        Some(z) if z <= 34 => line[z + 1..].strip_prefix(' ').unwrap_or(&line[z + 1..]),
        _ => line,
    }
}

/// A GitHub Actions job log in steps: each `##[group]Run …` starts one, as do "Post job
/// cleanup." and "Cleaning up orphan processes"; what comes before the first is "Set up job".
/// A step with an `##[error]` line is failing. Runner markers become words ("Error: …").
pub fn actions_sections(text: &str, cut: bool) -> Vec<Section> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let first = if cut {
        "Set up job (its start is left out)"
    } else {
        "Set up job"
    };
    let mut sections = vec![Section::new(first)];
    for raw in text.trim_end_matches('\n').split('\n') {
        let line = plain(untimed(raw));
        if let Some(title) = line.strip_prefix("##[group]Run ") {
            sections.push(Section::new(format!("Run {title}")));
            continue;
        }
        if line == "Post job cleanup." {
            sections.push(Section::new("Post job cleanup"));
            continue;
        }
        if line.starts_with("Cleaning up orphan processes") {
            let mut s = Section::new("Complete job");
            s.lines.push(line);
            sections.push(s);
            continue;
        }
        if line == "##[endgroup]" {
            continue;
        }
        let current = sections.last_mut().expect("one section at least");
        let text = if let Some(rest) = line.strip_prefix("##[error]") {
            current.failing = true;
            current.state = Some("failure".into());
            format!("Error: {rest}")
        } else if let Some(rest) = line.strip_prefix("##[warning]") {
            format!("Warning: {rest}")
        } else if let Some(rest) = line.strip_prefix("##[notice]") {
            format!("Notice: {rest}")
        } else if let Some(rest) = line.strip_prefix("##[debug]") {
            format!("Debug: {rest}")
        } else if let Some(rest) = line
            .strip_prefix("##[group]")
            .or_else(|| line.strip_prefix("##[command]"))
            .or_else(|| line.strip_prefix("[command]"))
        {
            rest.to_string()
        } else {
            line
        };
        current.lines.push(text);
    }
    sections.retain(|s| !(s.lines.is_empty() && s.title == "Set up job"));
    sections
}

/// The failing sections first, then the others in their order.
fn failing_first(sections: Vec<Section>) -> Vec<Section> {
    let (mut failing, rest): (Vec<Section>, Vec<Section>) =
        sections.into_iter().partition(|s| s.failing);
    failing.extend(rest);
    failing
}

/// Cuts the sections to `max` in all, each at its start. Every section keeps its end
/// (`STEP_END`, or an even share when there are many); what is left goes to the failing ones
/// first, then the running ones, then the others, the shortest first so that a long one is cut
/// rather than several short ones.
fn share(sections: &mut [Section], max: usize) {
    let costs: Vec<usize> = sections.iter().map(Section::cost).collect();
    if costs.iter().sum::<usize>() <= max {
        return;
    }
    let end = STEP_END.min(max / sections.len());
    let mut rooms: Vec<usize> = costs.iter().map(|c| end.min(*c)).collect();
    let mut left = max - rooms.iter().sum::<usize>();
    let mut order: Vec<usize> = (0..sections.len()).collect();
    order.sort_by_key(|&i| {
        let s = &sections[i];
        let rank = match s.state.as_deref() {
            _ if s.failing => 0,
            Some("running") => 1,
            _ => 2,
        };
        (rank, costs[i])
    });
    for i in order {
        let more = left.min(costs[i] - rooms[i]);
        rooms[i] += more;
        left -= more;
    }
    for (i, s) in sections.iter_mut().enumerate() {
        if rooms[i] < costs[i] {
            s.keep_end(rooms[i]);
        }
    }
}

/// Reads to the end, keeping the last `max` bytes from the start of a line; returns them and
/// how many bytes were left out before them.
pub fn read_tail(mut reader: impl Read, max: usize) -> std::io::Result<(Vec<u8>, usize)> {
    let mut buf: Vec<u8> = Vec::new();
    let mut left_out = 0;
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 2 * max {
            let drop = buf.len() - max;
            buf.drain(..drop);
            left_out += drop;
        }
    }
    if buf.len() > max {
        let drop = buf.len() - max;
        buf.drain(..drop);
        left_out += drop;
    }
    if left_out > 0 {
        // Start at a whole line.
        let start = buf
            .iter()
            .position(|&b| b == b'\n')
            .map_or(buf.len(), |i| i + 1);
        buf.drain(..start);
        left_out += start;
    }
    Ok((buf, left_out))
}

/// Reads CI logs and keeps the finished ones.
pub struct CiLogs {
    github: Arc<Github>,
    woodpecker: Woodpecker,
    kept: Mutex<VecDeque<(String, Arc<CiLog>)>>,
}

impl CiLogs {
    pub fn new(github: Arc<Github>, woodpecker: Woodpecker) -> CiLogs {
        CiLogs {
            github,
            woodpecker,
            kept: Mutex::new(VecDeque::new()),
        }
    }

    pub fn woodpecker(&self) -> &Woodpecker {
        &self.woodpecker
    }

    /// What the popover says about a check's log.
    pub fn describe(&self, check: &Check) -> LogSource {
        match source_of(check) {
            Ok(Some(Source::Actions { .. })) => LogSource {
                kind: Some("actions"),
                token: true,
                ..Default::default()
            },
            Ok(Some(Source::Woodpecker(t))) => LogSource {
                kind: Some("woodpecker"),
                token: self.woodpecker.has_token(&t.host),
                base: Some(t.base()),
                host: Some(t.host),
                refused: None,
            },
            Ok(None) => LogSource::default(),
            Err(e) => LogSource {
                refused: Some(e),
                ..Default::default()
            },
        }
    }

    /// A check's log: a finished one from memory unless `fresh`.
    pub fn read(&self, log: &LogRef, fresh: bool) -> Result<Arc<CiLog>, LogError> {
        let check = &log.check;
        let source = source_of(check).map_err(LogError::plain)?.ok_or_else(|| {
            LogError::plain(format!(
                "refrail cannot read {}'s log; open it in the browser.",
                check.name
            ))
        })?;
        let key = source.key();
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if !fresh && let Some((_, hit)) = kept.iter().find(|(k, _)| *k == key) {
            return Ok(Arc::clone(hit));
        }
        drop(kept);
        let built = Arc::new(match &source {
            Source::Actions { owner, name, job } => self.actions(check, owner, name, *job)?,
            Source::Woodpecker(t) => self.woodpecker_log(check, t)?,
        });
        kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        kept.retain(|(k, _)| *k != key);
        if !built.running {
            kept.push_front((key, Arc::clone(&built)));
            kept.truncate(KEPT);
            let mut held = 0;
            let fit = kept.iter().take_while(|(_, l)| {
                held += l.sections.iter().map(Section::cost).sum::<usize>();
                held <= KEPT_BYTES
            });
            let fit = fit.count();
            kept.truncate(fit);
        }
        Ok(built)
    }

    fn actions(&self, check: &Check, owner: &str, name: &str, job: u64) -> Result<CiLog, LogError> {
        let running = check.state == CiState::Pending;
        let (text, left_out) = self
            .github
            .actions_log(owner, name, job, MAX_LOG)
            .map_err(|e| match e {
                GithubError::Api(m) if m.contains("no log") && running => LogError::plain(format!(
                    "GitHub serves a job's log once the job ends; {} is still running, so watch it in the browser.",
                    check.name
                )),
                e => LogError::plain(e.to_string()),
            })?;
        let mut sections = failing_first(actions_sections(&text, left_out > 0));
        share(&mut sections, MAX_LOG);
        let left_out = left_out + sections.iter().map(|s| s.left_out).sum::<usize>();
        Ok(CiLog {
            source: "GitHub Actions",
            check: check.name.clone(),
            url: check.url.clone(),
            running,
            waits_for_approval: false,
            sections,
            left_out,
            server: None,
        })
    }

    fn woodpecker_log(&self, check: &Check, t: &Target) -> Result<CiLog, LogError> {
        let error = |e: WoodpeckerError| match e {
            WoodpeckerError::NoToken(_) | WoodpeckerError::Rejected(_) => LogError {
                message: e.to_string(),
                token_for: Some(TokenHost {
                    host: t.host.clone(),
                    base: t.base(),
                }),
            },
            e @ (WoodpeckerError::Forbidden(..) | WoodpeckerError::Missing(_)) => {
                LogError::plain(e.to_string())
            }
            WoodpeckerError::Other(m) => LogError::plain(m),
        };
        let pipeline = self.woodpecker.pipeline(t).map_err(error)?;
        let mut sections = Vec::new();
        for step in pipeline.steps_for(t.pid) {
            let mut s = Section::new(step.name.clone());
            s.state = Some(step.state.clone());
            s.failing = step.failing();
            if step.failing() {
                s.exit_code = Some(step.exit_code);
            }
            if step.started {
                let log = self
                    .woodpecker
                    .step_log(t, step.id, MAX_LOG)
                    .map_err(error)?;
                s.lines = log.lines.iter().map(|l| plain(l)).collect();
                s.left_out = log.left_out;
            }
            if let Some(e) = &step.error {
                s.lines.push(format!("Error: {e}"));
            } else if step.failing() {
                s.lines.push(format!("Error: exit code {}", step.exit_code));
            }
            sections.push(s);
            // At each step, so that several long ones are never held whole together.
            share(&mut sections, MAX_LOG);
        }
        let sections = failing_first(sections);
        let left_out = sections.iter().map(|s| s.left_out).sum();
        Ok(CiLog {
            source: "Woodpecker",
            check: check.name.clone(),
            url: check.url.clone(),
            running: pipeline.running(),
            waits_for_approval: pipeline.waits_for_approval(),
            sections,
            left_out,
            server: Some(TokenHost {
                host: t.host.clone(),
                base: t.base(),
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use crate::woodpecker::{Memory, Tokens};
    use serde_json::json;
    use std::io::Write as _;
    use std::net::TcpListener;

    /// A path the fake server answers: its status, extra headers and body.
    type Route = (String, u16, Vec<(String, String)>, String);

    /// One request as a fake server saw it: its path and its Authorization header.
    type Seen = Arc<Mutex<Vec<(String, Option<String>)>>>;

    /// An HTTP server on localhost answering each path from `routes` (status, extra headers,
    /// body; 404 otherwise), and what it was asked. `{base}` in a header or body is its own
    /// address.
    fn fake(routes: Vec<Route>) -> (String, Seen) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen: Seen = Arc::default();
        let log = Arc::clone(&seen);
        let me = base.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while !String::from_utf8_lossy(&buf).contains("\r\n\r\n") {
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let head = String::from_utf8_lossy(&buf).to_string();
                let path = head
                    .lines()
                    .next()
                    .and_then(|l| l.split(' ').nth(1))
                    .unwrap_or("")
                    .to_string();
                let auth = head.lines().find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("authorization")
                        .then(|| v.trim().to_string())
                });
                log.lock().unwrap().push((path.clone(), auth));
                let (status, headers, body) = routes
                    .iter()
                    .find(|r| r.0 == path)
                    .map(|r| (r.1, r.2.clone(), r.3.replace("{base}", &me)))
                    .unwrap_or((404, Vec::new(), "{}".into()));
                let mut out = format!(
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                for (k, v) in headers {
                    out.push_str(&format!("{k}: {}\r\n", v.replace("{base}", &me)));
                }
                out.push_str("\r\n");
                out.push_str(&body);
                let _ = stream.write_all(out.as_bytes());
            }
        });
        (base, seen)
    }

    fn route(path: &str, status: u16, headers: &[(&str, &str)], body: &str) -> Route {
        (
            path.to_string(),
            status,
            headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body.to_string(),
        )
    }

    fn logs(github: Github, tokens: Memory) -> CiLogs {
        CiLogs::new(Arc::new(github), Woodpecker::new(Box::new(tokens)))
    }

    fn github(rest: &str) -> Github {
        Github::for_test(
            Arc::new(Store::in_memory()),
            format!("{rest}/graphql"),
            "gh-token",
        )
        .with_rest(rest.to_string())
    }

    fn check(name: &str, state: CiState, url: &str, id: Option<u64>) -> LogRef {
        LogRef {
            oid: "a".repeat(40),
            check: Check {
                name: name.into(),
                state,
                url: Some(url.into()),
                id,
                since: None,
            },
        }
    }

    const ACTIONS_LOG: &str = "\u{feff}2026-12-05T19:11:25.4932025Z ##[group]Runner Image Provisioner\n\
2026-12-05T19:11:25.4937721Z Hosted Compute Agent\n\
2026-12-05T19:11:25.4937800Z ##[endgroup]\n\
2026-12-05T19:11:26.9913486Z ##[group]Run actions/checkout@v4\n\
2026-12-05T19:11:26.9913600Z with:\n\
2026-12-05T19:11:26.9932014Z ##[endgroup]\n\
2026-12-05T19:11:27.0000000Z Syncing repository: team/theta\n\
2026-12-05T19:11:32.8240784Z ##[group]Run cargo test\n\
2026-12-05T19:11:32.8241160Z \u{1b}[36;1mcargo test\u{1b}[0m\n\
2026-12-05T19:11:32.8281109Z ##[endgroup]\n\
2026-12-05T19:12:40.3642696Z test marks::rounds_half_up ... \u{1b}[31mFAILED\u{1b}[0m\n\
2026-12-05T19:12:40.3643000Z progress 10%\rprogress 100%\n\
2026-12-05T19:12:48.0198655Z ##[error]Process completed with exit code 101.\n\
2026-12-05T19:12:48.0380439Z Post job cleanup.\n\
2026-12-05T19:12:48.0390000Z [command]/usr/bin/git version\n\
2026-12-05T19:12:48.2783042Z Cleaning up orphan processes\n";

    #[test]
    fn follows_githubs_redirect_without_the_token_and_puts_the_failing_step_first() {
        let (storage, storage_seen) = fake(vec![route("/blob/5?sig=x", 200, &[], ACTIONS_LOG)]);
        let location = format!("{storage}/blob/5?sig=x");
        let (api, api_seen) = fake(vec![route(
            "/repos/team/theta/actions/jobs/501/logs",
            302,
            &[("Location", location.as_str())],
            "",
        )]);
        let logs = logs(github(&api), Memory::default());
        let r = check(
            "tests",
            CiState::Failure,
            "https://github.com/team/theta/actions/runs/9/job/7",
            Some(501),
        );
        let log = logs.read(&r, false).unwrap();
        assert_eq!(
            api_seen.lock().unwrap().as_slice(),
            [(
                "/repos/team/theta/actions/jobs/501/logs".to_string(),
                Some("Bearer gh-token".to_string())
            )],
            "the check run's id is the job's"
        );
        assert_eq!(
            storage_seen.lock().unwrap().as_slice(),
            [("/blob/5?sig=x".to_string(), None)],
            "the storage host gets no token"
        );
        let titles: Vec<&str> = log.sections.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Run cargo test",
                "Set up job",
                "Run actions/checkout@v4",
                "Post job cleanup",
                "Complete job"
            ]
        );
        let failing = &log.sections[0];
        assert!(failing.failing);
        assert_eq!(
            failing.lines,
            [
                "cargo test",
                "test marks::rounds_half_up ... FAILED",
                "progress 100%",
                "Error: Process completed with exit code 101."
            ]
        );
        assert_eq!(
            log.sections[1].lines,
            ["Runner Image Provisioner", "Hosted Compute Agent"]
        );
        assert_eq!(log.sections[3].lines, ["/usr/bin/git version"]);
        assert!(!log.running);
        assert_eq!(log.left_out, 0);

        logs.read(&r, false).unwrap();
        assert_eq!(api_seen.lock().unwrap().len(), 1, "a finished log is kept");
        logs.read(&r, true).unwrap();
        assert_eq!(api_seen.lock().unwrap().len(), 2, "fresh reads it again");
    }

    fn b64(text: &str) -> String {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for c in text.as_bytes().chunks(3) {
            let n = c
                .iter()
                .enumerate()
                .fold(0u32, |n, (i, b)| n | ((*b as u32) << (16 - 8 * i)));
            for i in 0..4 {
                if i <= c.len() {
                    out.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    fn entries(lines: &[&str]) -> String {
        let list: Vec<_> = lines
            .iter()
            .enumerate()
            .map(|(i, l)| json!({ "id": i, "step_id": 0, "line": i, "time": 0, "type": 0, "data": b64(l) }))
            .collect();
        json!(list).to_string()
    }

    #[test]
    fn reads_a_woodpecker_pipeline_and_two_steps_logs() {
        let pipeline = json!({ "number": 390, "status": "failure", "workflows": [
            { "pid": 1, "name": "build", "state": "failure", "children": [
                { "id": 11, "pid": 2, "name": "clone", "state": "success", "exit_code": 0, "started": 5 },
                { "id": 12, "pid": 3, "name": "test", "state": "failure", "exit_code": 2, "started": 6 },
                { "id": 13, "pid": 4, "name": "deploy", "state": "skipped", "exit_code": 0 }
            ]}
        ]});
        let (wp, seen) = fake(vec![
            route(
                "/api/repos/7/pipelines/390",
                200,
                &[],
                &pipeline.to_string(),
            ),
            route(
                "/api/repos/7/logs/390/11",
                200,
                &[],
                &entries(&["+ git fetch", "HEAD is now at 1f5a965"]),
            ),
            route(
                "/api/repos/7/logs/390/12",
                200,
                &[],
                &entries(&[
                    "+ pytest",
                    "\u{1b}[31mE   assert 49 >= 50\u{1b}[0m",
                    "1 failed",
                ]),
            ),
        ]);
        let host = wp.trim_start_matches("http://").to_string();
        let tokens = Memory::default();
        tokens.set(&host, "wp-token").unwrap();
        let logs = logs(github("http://127.0.0.1:9"), tokens);
        let r = check(
            "ci/woodpecker/push/build",
            CiState::Failure,
            &format!("{wp}/repos/7/pipeline/390/1"),
            None,
        );
        let log = logs.read(&r, false).unwrap();
        assert_eq!(log.source, "Woodpecker");
        let titles: Vec<(&str, Option<&str>)> = log
            .sections
            .iter()
            .map(|s| (s.title.as_str(), s.state.as_deref()))
            .collect();
        assert_eq!(
            titles,
            [
                ("test", Some("failure")),
                ("clone", Some("success")),
                ("deploy", Some("skipped"))
            ]
        );
        assert_eq!(
            log.sections[0].lines,
            [
                "+ pytest",
                "E   assert 49 >= 50",
                "1 failed",
                "Error: exit code 2"
            ]
        );
        assert_eq!(log.sections[0].exit_code, Some(2));
        assert_eq!(
            log.sections[1].lines,
            ["+ git fetch", "HEAD is now at 1f5a965"]
        );
        assert!(
            log.sections[2].lines.is_empty(),
            "a skipped step has no log to read"
        );
        let seen = seen.lock().unwrap();
        assert_eq!(
            seen.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(),
            [
                "/api/repos/7/pipelines/390",
                "/api/repos/7/logs/390/11",
                "/api/repos/7/logs/390/12"
            ]
        );
        assert!(
            seen.iter()
                .all(|(_, a)| a.as_deref() == Some("Bearer wp-token")),
            "{seen:?}"
        );
    }

    #[test]
    fn a_pipeline_waiting_for_approval_says_so_and_is_asked_again_each_time() {
        let pipeline = json!({ "number": 390, "status": "blocked", "workflows": [
            { "pid": 1, "name": "build", "state": "blocked", "children": [
                { "id": 21, "pid": 2, "name": "clone", "state": "blocked", "exit_code": 0, "started": 0 },
                { "id": 22, "pid": 3, "name": "build", "state": "blocked", "exit_code": 0, "started": 0 }
            ]}
        ]});
        let (wp, seen) = fake(vec![route(
            "/api/repos/7/pipelines/390",
            200,
            &[],
            &pipeline.to_string(),
        )]);
        let host = wp.trim_start_matches("http://").to_string();
        let tokens = Memory::default();
        tokens.set(&host, "wp-token").unwrap();
        let logs = logs(github("http://127.0.0.1:9"), tokens);
        let r = check(
            "ci/woodpecker/push/build",
            CiState::Pending,
            &format!("{wp}/repos/7/pipeline/390/1"),
            None,
        );
        let log = logs.read(&r, false).unwrap();
        assert!(log.waits_for_approval);
        assert!(log.running, "not final, so it is not kept");
        let titles: Vec<(&str, Option<&str>, usize)> = log
            .sections
            .iter()
            .map(|s| (s.title.as_str(), s.state.as_deref(), s.lines.len()))
            .collect();
        assert_eq!(
            titles,
            [("clone", Some("blocked"), 0), ("build", Some("blocked"), 0)]
        );
        logs.read(&r, false).unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(
            seen.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(),
            ["/api/repos/7/pipelines/390", "/api/repos/7/pipelines/390"],
            "no step's log is asked for, and the pipeline is asked again after approval"
        );
    }

    #[test]
    fn a_woodpecker_token_goes_only_to_its_own_host_and_never_over_plain_http() {
        let (wp, seen) = fake(vec![route("/api/repos/7/pipelines/390", 200, &[], "{}")]);
        let tokens = Memory::default();
        tokens.set("ci.example.org", "wp-token").unwrap();
        let logs = logs(github("http://127.0.0.1:9"), tokens);
        let r = check(
            "build",
            CiState::Failure,
            &format!("{wp}/repos/7/pipeline/390"),
            None,
        );
        let err = logs.read(&r, false).unwrap_err();
        let host = wp.trim_start_matches("http://").to_string();
        assert_eq!(
            err.token_for,
            Some(TokenHost {
                host: host.clone(),
                base: wp.clone()
            }),
            "{}",
            err.message
        );
        assert!(
            seen.lock().unwrap().is_empty(),
            "nothing is sent without its own token"
        );
        assert_eq!(
            logs.describe(&r.check),
            LogSource {
                kind: Some("woodpecker"),
                host: Some(host),
                base: Some(wp),
                token: false,
                refused: None
            }
        );

        let plain_http = check(
            "build",
            CiState::Failure,
            "http://ci.example.org/repos/7/pipeline/390",
            None,
        );
        let err = logs.read(&plain_http, false).unwrap_err();
        assert!(err.message.contains("plain HTTP"), "{}", err.message);
        assert_eq!(err.token_for, None);
        assert!(logs.describe(&plain_http.check).refused.is_some());
        assert!(
            logs.woodpecker()
                .save_token("http://ci.example.org", "x")
                .unwrap_err()
                .contains("plain HTTP")
        );
    }

    /// A step of `n` lines, each costing 100: "0…", "1…".
    fn step(title: &str, state: &str, n: usize) -> Section {
        let mut s = Section::new(title);
        s.state = Some(state.into());
        s.failing = state == "failure";
        s.lines = (0..n).map(|i| format!("{i:<99}")).collect();
        s
    }

    #[test]
    fn a_long_log_gives_room_to_failing_and_running_steps_and_leaves_every_step_its_end() {
        let shown = |sections: &[Section]| -> Vec<(usize, usize)> {
            sections
                .iter()
                .map(|s| (s.lines.len(), s.left_out))
                .collect()
        };
        let mut all = vec![step("clone", "success", 2), step("build", "success", 8)];
        share(&mut all, 1000);
        assert_eq!(shown(&all), [(2, 0), (8, 0)], "what fits is whole");

        // The case that hid the running step: an earlier, noisy one that passed.
        let mut noisy = vec![
            step("clone", "success", 2),
            step("build", "success", 100_000),
            step("test", "running", 40_000),
        ];
        share(&mut noisy, 5_000_000);
        assert_eq!(shown(&noisy)[0], (2, 0));
        assert_eq!(shown(&noisy)[2], (40_000, 0), "the running step is whole");
        assert_eq!(shown(&noisy)[1], (9_998, 90_002 * 100));
        assert!(
            noisy[1].lines.last().unwrap().starts_with("99999 "),
            "its end is kept"
        );

        let mut red = vec![
            step("build", "success", 50_000),
            step("lint", "running", 50_000),
            step("test", "failure", 50_000),
        ];
        share(&mut red, 5_000_000);
        let end = STEP_END / 100;
        assert_eq!(red[0].lines.len(), end);
        assert_eq!(red[1].lines.len(), end);
        assert!(red[2].lines.len() > 44_000, "the failing step goes first");
        assert!(red.iter().map(Section::cost).sum::<usize>() <= 5_000_000);

        let mut one = vec![step("a", "running", 1), step("b", "success", 1)];
        one[0].lines = vec!["і".repeat(500)];
        share(&mut one, 201);
        assert_eq!(
            one[0].lines[0],
            "і".repeat(50),
            "a line too long keeps its end"
        );
        assert_eq!(one[0].left_out, 900);
        assert_eq!(one[1].lines.len(), 1);

        let mut short = vec![Section::new("dots")];
        short[0].lines = vec![".".into(); 10];
        share(&mut short, 5 * LINE_COST);
        assert_eq!(shown(&short), [(5, 10)], "a short line counts as more");
    }

    #[test]
    fn keeps_a_logs_end_and_names_what_it_cannot_read() {
        let text = "a".repeat(10) + "\n" + &"b".repeat(30) + "\n" + &"c".repeat(30) + "\n";
        let (kept, left) = read_tail(text.as_bytes(), 40).unwrap();
        assert_eq!(String::from_utf8(kept).unwrap(), "c".repeat(30) + "\n");
        assert_eq!(left, 42, "from the start of a whole line");
        let (kept, left) = read_tail(text.as_bytes(), 1000).unwrap();
        assert_eq!((kept.len(), left), (text.len(), 0));

        let logs = logs(github("http://127.0.0.1:9"), Memory::default());
        let elsewhere = check(
            "deploy/preview",
            CiState::Failure,
            "https://vercel.com/x/y",
            None,
        );
        assert_eq!(logs.describe(&elsewhere.check), LogSource::default());
        assert!(
            logs.read(&elsewhere, false)
                .unwrap_err()
                .message
                .contains("open it in the browser")
        );
        assert_eq!(
            source_of(
                &check(
                    "t",
                    CiState::Failure,
                    "https://github.com/o/r/runs/77",
                    None
                )
                .check
            ),
            Ok(Some(Source::Actions {
                owner: "o".into(),
                name: "r".into(),
                job: 77
            }))
        );
        assert_eq!(
            plain("\u{1b}]0;title\u{7}ok\u{1b}[1;31m!\u{1b}[0m\ttab"),
            "ok!\ttab"
        );
    }
}
