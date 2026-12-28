//! The CI tab (phase 55): a repo's pipelines, their workflows and steps, its cron jobs, and the
//! actions on them, through a provider. Woodpecker is the only provider so far; the words here
//! are refrail's, so GitHub Actions and Azure Pipelines can come in under them:
//!
//! | refrail             | Woodpecker          | GitHub Actions      | Azure Pipelines        |
//! |---------------------|---------------------|---------------------|------------------------|
//! | a run               | pipeline            | workflow run        | run                    |
//! | its parts           | workflows → steps   | jobs → steps        | stages → jobs → steps  |
//! | run on a branch     | manual event        | workflow_dispatch   | queue-time parameters  |
//! | wait for approval   | approve, decline    | environment reviewers | approvals and checks |
//!
//! These are refrail's first writes outside git (invariant 5): each action is planned first,
//! so its confirmation shows the exact request, and is sent only from the author's click on it.
//! The Console logs every one with the server's answer.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::git::git;
use crate::github::query::{Ci, CiState};
use crate::store::Store;
use crate::woodpecker::{Pipeline, Run, Server, Woodpecker, WoodpeckerError};

/// The repo preference that holds a repo's CI, as JSON (see [`Setting`]).
pub const PREF: &str = "ci";

/// Pipelines a page of the list holds.
pub const PAGE: u32 = 50;

/// Where a repo's pipelines are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoCi {
    /// "woodpecker".
    pub provider: String,
    /// `https://ci.example.org`.
    pub base: String,
    /// The server's host: the key of its token.
    pub host: String,
    /// The repo's id on the server.
    pub repo: u64,
    /// The repo's name there (`owner/name`), when known.
    #[serde(default)]
    pub name: Option<String>,
}

impl RepoCi {
    pub fn server(&self) -> Result<Server, String> {
        Server::parse(&self.base)
    }

    /// How the CI tab's head names it: "Woodpecker at ci.example.org · repo 7".
    pub fn label(&self) -> String {
        let what = self
            .name
            .clone()
            .unwrap_or_else(|| format!("repo {}", self.repo));
        format!("Woodpecker at {} · {what}", self.host)
    }
}

/// What the author chose for a repo, kept in the store; no entry means "detect it".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Setting {
    /// The repo has no CI refrail should show.
    Off,
    /// Set by hand.
    Set(RepoCi),
}

pub fn setting(store: &Store, id: &str) -> Option<Setting> {
    let all = store.prefs(PREF).ok()?;
    serde_json::from_str(all.get(id)?).ok()
}

pub fn save_setting(store: &Store, id: &str, setting: Option<&Setting>) -> Result<(), String> {
    let stored = match setting {
        Some(s) => store.save_pref(
            id,
            PREF,
            &serde_json::to_string(s).map_err(|e| e.to_string())?,
        ),
        None => store.delete_pref(id, PREF),
    };
    stored.map_err(|e| format!("Could not store the repo's CI: {e}"))
}

/// A repo's Woodpecker, found in the CI refrail has cached for its commits (phase 7): a check
/// whose page is a Woodpecker pipeline names the server and the repo's id there.
///
/// One repo can report to several Woodpecker servers under the same status name, and GitHub
/// keeps only the newest status of a name, so a commit may show another deployment's server.
/// Each commit votes once for every server it names; the server named by the most commits wins,
/// and a tie goes to the one seen first (`cached` is newest first).
pub fn detect(cached: &[String]) -> Option<RepoCi> {
    // ((base, repo id), votes, host), in the order first seen
    let mut votes: Vec<((String, u64), usize, String)> = Vec::new();
    for ci in cached
        .iter()
        .filter_map(|json| serde_json::from_str::<Ci>(json).ok())
    {
        let mut named: Vec<(String, u64)> = Vec::new();
        for t in ci
            .checks
            .into_iter()
            .filter_map(|c| c.url)
            .filter_map(|url| crate::woodpecker::target(&url)?.ok())
        {
            let key = (t.base(), t.repo);
            if named.contains(&key) {
                continue;
            }
            match votes.iter_mut().find(|(k, ..)| *k == key) {
                Some((_, n, _)) => *n += 1,
                None => votes.push((key.clone(), 1, t.host.clone())),
            }
            named.push(key);
        }
    }
    // max_by_key keeps the last of equals, so walk from the end to let the first seen win a tie.
    votes
        .into_iter()
        .rev()
        .max_by_key(|(_, n, _)| *n)
        .map(|((base, repo), _, host)| RepoCi {
            provider: "woodpecker".into(),
            base,
            host,
            repo,
            name: None,
        })
}

/// What the CI tab knows of a repo before reading anything from its server.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CiInfo {
    /// None: no CI is known (or the author turned it off).
    pub ci: Option<RepoCi>,
    /// The label of `ci` for the tab's head.
    pub label: Option<String>,
    /// "detected", "set" (by hand), "off", or "none" (nothing found).
    pub how: &'static str,
    /// Whether a token is saved for the server.
    pub token: bool,
    /// The repo's GitHub name, for a setting by hand.
    pub github: Option<String>,
}

pub fn info(store: &Store, woodpecker: &Woodpecker, id: &str, github: Option<String>) -> CiInfo {
    let (ci, how) = match setting(store, id) {
        Some(Setting::Off) => (None, "off"),
        Some(Setting::Set(ci)) => (Some(ci), "set"),
        None => {
            let cached = github
                .as_deref()
                .map(|key| store.recent_ci(key, 200).unwrap_or_default())
                .unwrap_or_default();
            match detect(&cached) {
                Some(ci) => (Some(ci), "detected"),
                None => (None, "none"),
            }
        }
    };
    CiInfo {
        token: ci.as_ref().is_some_and(|c| woodpecker.has_token(&c.host)),
        label: ci.as_ref().map(RepoCi::label),
        ci,
        how,
        github,
    }
}

/// Points a repo at a Woodpecker server by hand: the repo is looked up there by its name.
pub fn set_by_hand(woodpecker: &Woodpecker, base: &str, name: &str) -> Result<RepoCi, String> {
    let server = Server::parse(base)?;
    let name = name.trim().trim_matches('/');
    if name.split('/').count() != 2 || name.split('/').any(str::is_empty) {
        return Err(format!(
            "{name} is not a repo's name: write it as owner/name."
        ));
    }
    let found = woodpecker
        .lookup(&server, name)
        .map_err(|e| words(&e, &server.host, None))?;
    Ok(RepoCi {
        provider: "woodpecker".into(),
        base: server.base(),
        host: server.host,
        repo: found.id,
        name: Some(found.full_name).filter(|n| !n.is_empty()),
    })
}

/// A Woodpecker error as the CI tab says it.
pub fn words(e: &WoodpeckerError, host: &str, repo: Option<&RepoCi>) -> String {
    let which = repo
        .and_then(|r| r.name.clone())
        .unwrap_or_else(|| "this repo".into());
    match e {
        WoodpeckerError::NoToken(_) => {
            format!("No Woodpecker token is saved for {host}; add one to use its CI here.")
        }
        WoodpeckerError::Rejected(_) => {
            format!("The token for {host} was refused: renew it.")
        }
        WoodpeckerError::Forbidden(_, said) if said.is_empty() => {
            format!("This token has no push rights on {which} at {host}.")
        }
        WoodpeckerError::Forbidden(_, said) => format!("{host} refused: {said}."),
        WoodpeckerError::Missing(_) => e.to_string(),
        WoodpeckerError::Other(m) => m.clone(),
    }
}

// ---------------------------------------------------------------------------------------------
// Reading

/// Which pipelines the list shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Filter {
    #[serde(default)]
    pub branch: Option<String>,
    /// Events, comma-separated ("push,manual").
    #[serde(default)]
    pub event: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    /// 1 for the newest.
    #[serde(default)]
    pub page: Option<u32>,
}

/// A query string's value, percent-encoded but for unreserved characters and the comma.
pub(crate) fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b',' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl Filter {
    pub fn query(&self) -> String {
        let mut q = vec![
            format!("page={}", self.page.unwrap_or(1).max(1)),
            format!("perPage={PAGE}"),
        ];
        for (key, value) in [
            ("branch", &self.branch),
            ("event", &self.event),
            ("status", &self.status),
        ] {
            if let Some(v) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                q.push(format!("{key}={}", encode(v)));
            }
        }
        q.join("&")
    }
}

/// A page of the list.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunPage {
    pub runs: Vec<Run>,
    /// Another page may follow.
    pub more: bool,
}

pub fn runs(woodpecker: &Woodpecker, ci: &RepoCi, filter: &Filter) -> Result<RunPage, String> {
    let server = ci.server()?;
    let runs = woodpecker
        .runs(&server, ci.repo, &filter.query())
        .map_err(|e| words(&e, &ci.host, Some(ci)))?;
    Ok(RunPage {
        more: runs.len() as u32 >= PAGE,
        runs,
    })
}

/// A pipeline as the tab shows it: what the list says, its workflows and steps, and its page.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunDetail {
    pub run: Run,
    pub workflows: Vec<crate::woodpecker::Workflow>,
    /// Its page on the server.
    pub url: String,
    /// The address of a workflow's page is this plus `/<pid>`; the log tab reads it (phase 33).
    pub live: bool,
}

pub fn detail(woodpecker: &Woodpecker, ci: &RepoCi, number: u64) -> Result<RunDetail, String> {
    let server = ci.server()?;
    let p: Pipeline = woodpecker
        .pipeline_of(&server, ci.repo, number)
        .map_err(|e| words(&e, &ci.host, Some(ci)))?;
    let live = p.running();
    Ok(RunDetail {
        url: format!("{}/repos/{}/pipeline/{}", ci.base, ci.repo, p.number),
        run: p.run,
        workflows: p.workflows,
        live,
    })
}

pub fn crons(woodpecker: &Woodpecker, ci: &RepoCi) -> Result<Vec<crate::woodpecker::Cron>, String> {
    let server = ci.server()?;
    woodpecker
        .crons(&server, ci.repo)
        .map_err(|e| words(&e, &ci.host, Some(ci)))
}

// ---------------------------------------------------------------------------------------------
// The marks of the Log and the board

/// Pipelines read for one answer at most; the others are read when the marks are asked again.
const MARKS_READ: usize = 30;

/// What a pipeline says of the check whose page names `pid`, one of its workflows. A held
/// pipeline waits whole; one that is over gives the workflow's own end, or its own when the
/// workflow never ran (it was declined, or cancelled while it was held).
fn state_now(p: &Pipeline, pid: Option<u64>) -> CiState {
    if p.waits_for_approval() {
        return CiState::Waiting;
    }
    let ended = |s: &str| match s {
        "success" => Some(CiState::Success),
        "failure" | "error" | "killed" | "declined" => Some(CiState::Failure),
        _ => None,
    };
    p.workflows
        .iter()
        .find(|w| Some(w.pid) == pid)
        .and_then(|w| ended(&w.state))
        .or_else(|| ended(&p.status))
        .unwrap_or(CiState::Pending)
}

/// Puts what Woodpecker says now over GitHub's checks that are still open.
///
/// GitHub knows a pipeline only from the statuses Woodpecker posts, and Woodpecker posts none
/// when a held pipeline is dropped: GitHub then says "pending approval" for good. So a check
/// that runs or waits is asked of its own server, when a token is saved for it; a server that
/// does not answer leaves GitHub's word.
pub fn refresh_marks(woodpecker: &Woodpecker, found: &mut HashMap<String, Option<Ci>>) {
    let mut budget = MARKS_READ;
    for ci in found.values_mut().flatten() {
        let mut changed = false;
        for check in &mut ci.checks {
            if !matches!(check.state, CiState::Pending | CiState::Waiting) {
                continue;
            }
            let Some(Ok(t)) = check.url.as_deref().and_then(crate::woodpecker::target) else {
                continue;
            };
            if let Some(p) = woodpecker.current(&t, &mut budget) {
                let state = state_now(&p, t.pid);
                changed |= state != check.state;
                check.state = state;
            }
        }
        if changed {
            ci.roll_up();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Actions

/// A pipeline variable: a name and its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Variable {
    pub name: String,
    pub value: String,
}

/// What the author can do to a repo's CI from refrail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Action {
    /// A manual pipeline at the head of a branch, with variables.
    Run {
        branch: String,
        #[serde(default)]
        variables: Vec<Variable>,
    },
    /// The pipeline again, as a new one.
    Restart { number: u64 },
    /// Stops a running or pending pipeline.
    Cancel { number: u64 },
    /// Lets a held pipeline run.
    Approve { number: u64 },
    /// Turns a held pipeline down.
    Decline { number: u64 },
    /// A cron job's pipeline now, outside its schedule.
    RunCron { id: u64, name: String },
}

/// The request an action sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub path: String,
    pub body: Option<Value>,
}

/// A branch name Woodpecker can be given: git's rules, roughly, and nothing that reads as an
/// option.
fn valid_branch(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.starts_with('/')
        && !name.ends_with('/')
        && !name.ends_with(".lock")
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.contains("//")
        && !name.contains("@{")
        && name.chars().all(|c| {
            !c.is_control()
                && !c.is_whitespace()
                && !matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        })
}

/// A variable's name: a letter or `_`, then letters, digits and `_`, as environment variables.
pub(crate) fn valid_variable(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl Action {
    /// Refuses an action that cannot be sent as it is.
    pub fn check(&self) -> Result<(), String> {
        match self {
            Action::Run { branch, variables } => {
                if !valid_branch(branch) {
                    return Err(format!("{branch:?} is not a branch name."));
                }
                for v in variables {
                    if !valid_variable(&v.name) {
                        return Err(format!(
                            "{:?} is not a variable name: a letter or _, then letters, digits and _.",
                            v.name
                        ));
                    }
                }
                Ok(())
            }
            Action::Restart { number }
            | Action::Cancel { number }
            | Action::Approve { number }
            | Action::Decline { number } => {
                if *number == 0 {
                    Err("No pipeline is named.".into())
                } else {
                    Ok(())
                }
            }
            Action::RunCron { id, .. } => {
                if *id == 0 {
                    Err("No cron job is named.".into())
                } else {
                    Ok(())
                }
            }
        }
    }

    /// The POST it sends to repo `repo` (checked in Woodpecker 3.18.1's `server/router/api.go`).
    pub fn request(&self, repo: u64) -> Request {
        let at = |tail: String| format!("/api/repos/{repo}/{tail}");
        match self {
            Action::Run { branch, variables } => {
                // Woodpecker reads them as a map: a name given twice keeps its last value.
                let mut vars = Map::new();
                for v in variables {
                    vars.insert(v.name.clone(), Value::String(v.value.clone()));
                }
                Request {
                    path: at("pipelines".into()),
                    body: Some(json!({ "branch": branch, "variables": vars })),
                }
            }
            Action::Restart { number } => Request {
                path: at(format!("pipelines/{number}")),
                body: None,
            },
            Action::Cancel { number } => Request {
                path: at(format!("pipelines/{number}/cancel")),
                body: None,
            },
            Action::Approve { number } => Request {
                path: at(format!("pipelines/{number}/approve")),
                body: None,
            },
            Action::Decline { number } => Request {
                path: at(format!("pipelines/{number}/decline")),
                body: None,
            },
            Action::RunCron { id, .. } => Request {
                path: at(format!("cron/{id}")),
                body: None,
            },
        }
    }

    /// What it does, for the confirmation's title and the Console.
    pub fn title(&self) -> String {
        match self {
            Action::Run { branch, .. } => format!("Run a build of {branch}"),
            Action::Restart { number } => format!("Restart pipeline {number}"),
            Action::Cancel { number } => format!("Cancel pipeline {number}"),
            Action::Approve { number } => format!("Approve pipeline {number}"),
            Action::Decline { number } => format!("Decline pipeline {number}"),
            Action::RunCron { name, .. } => format!("Run the cron job {name} now"),
        }
    }

    /// The confirmation's button.
    pub fn verb(&self) -> &'static str {
        match self {
            Action::Run { .. } => "Run",
            Action::Restart { .. } => "Restart",
            Action::Cancel { .. } => "Cancel the pipeline",
            Action::Approve { .. } => "Approve",
            Action::Decline { .. } => "Decline",
            Action::RunCron { .. } => "Run now",
        }
    }
}

/// An action as its confirmation shows it, before anything is sent.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub title: String,
    pub verb: &'static str,
    /// `POST https://ci.example.org/api/repos/7/pipelines/113/approve`.
    pub request: String,
    /// The request's JSON body, laid out.
    pub body: Option<String>,
    /// For a build: the branch's head on origin here, which Woodpecker should take too (it asks
    /// the forge for the branch's head itself, so an unfetched push would differ).
    pub commit: Option<String>,
    pub commit_subject: Option<String>,
    /// Said under the facts: what the action will and will not do.
    pub notes: Vec<String>,
}

pub fn preview(ci: &RepoCi, action: &Action, path: &Path) -> Result<Preview, String> {
    action.check()?;
    let req = action.request(ci.repo);
    let (commit, commit_subject) = match action {
        Action::Run { branch, .. } => {
            let rev = format!("refs/remotes/origin/{branch}^{{commit}}");
            let oid = git(["rev-parse", "--verify", "-q", rev.as_str()])
                .cwd(path)
                .text()
                .ok()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty());
            let subject = oid.as_ref().and_then(|o| {
                git(["log", "-1", "--format=%s", o.as_str()])
                    .cwd(path)
                    .text()
                    .ok()
                    .map(|t| t.trim().to_string())
            });
            (oid, subject)
        }
        _ => (None, None),
    };
    let mut notes = Vec::new();
    match action {
        Action::Run { branch, .. } => {
            if commit.is_none() {
                notes.push(format!(
                    "origin/{branch} is not here: fetch, or check the branch's name. Woodpecker asks GitHub for the branch's head itself."
                ));
            }
            notes.push(
                "Only the workflows that run on a manual event start; if none does, Woodpecker starts nothing."
                    .into(),
            );
        }
        Action::Restart { .. } => notes.push(
            "A new pipeline runs the same commit and event; the old one stays as it ended.".into(),
        ),
        Action::Cancel { .. } => {
            notes.push("Steps still running are stopped; finished ones keep their result.".into())
        }
        Action::Approve { .. } => {
            notes.push("The pipeline's steps run with the repo's secrets once approved.".into())
        }
        Action::Decline { .. } => notes.push("The pipeline ends without running.".into()),
        Action::RunCron { .. } => notes.push("The job's next scheduled run is unchanged.".into()),
    }
    Ok(Preview {
        title: action.title(),
        verb: action.verb(),
        request: format!("POST {}{}", ci.base, req.path),
        body: req
            .body
            .as_ref()
            .map(|b| serde_json::to_string_pretty(b).unwrap_or_default()),
        commit,
        commit_subject,
        notes,
    })
}

/// What an action did.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub message: String,
    /// The pipeline to show next: the one started, or the one acted on.
    pub number: Option<u64>,
}

/// Sends an action. The caller logs it to the Console with the request.
pub fn act(woodpecker: &Woodpecker, ci: &RepoCi, action: &Action) -> Result<Outcome, String> {
    action.check()?;
    let server = ci.server()?;
    let req = action.request(ci.repo);
    let answer = woodpecker
        .post(&server, &req.path, req.body.as_ref())
        .map_err(|e| words(&e, &ci.host, Some(ci)))?;
    let started = answer.as_ref().map(crate::woodpecker::parse_run);
    let number = started.as_ref().map(|r| r.number).filter(|n| *n > 0);
    let message = match (action, number) {
        (Action::Run { branch, .. }, Some(n)) => format!("Pipeline {n} started on {branch}."),
        (Action::Run { branch, .. }, None) => format!(
            "No workflow of this repo runs on a manual event on {branch}: Woodpecker started nothing."
        ),
        (Action::Restart { number: old }, Some(n)) => {
            format!("Pipeline {old} runs again as {n}.")
        }
        (Action::Restart { number: old }, None) => format!("Pipeline {old} was restarted."),
        (Action::Cancel { number }, _) => format!("Pipeline {number} was cancelled."),
        (Action::Approve { number }, _) => format!("Pipeline {number} is approved and runs."),
        (Action::Decline { number }, _) => format!("Pipeline {number} was declined."),
        (Action::RunCron { name, .. }, Some(n)) => {
            format!("The cron job {name} started pipeline {n}.")
        }
        (Action::RunCron { name, .. }, None) => format!("The cron job {name} was started."),
    };
    let number = match action {
        Action::Cancel { number } | Action::Approve { number } | Action::Decline { number } => {
            Some(*number)
        }
        _ => number,
    };
    Ok(Outcome { message, number })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::woodpecker::Memory;
    use crate::woodpecker::Tokens;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// One request as the fake server saw it.
    #[derive(Debug, Clone)]
    pub(crate) struct Seen {
        pub(crate) method: String,
        pub(crate) path: String,
        pub(crate) auth: Option<String>,
        pub(crate) body: String,
    }

    /// A Woodpecker on localhost: each (method, path) answers with a status and a body; any
    /// other request is a 404. Returns its address and what it was asked.
    pub(crate) fn fake(routes: Vec<(&str, &str, u16, &str)>) -> (String, Arc<Mutex<Vec<Seen>>>) {
        let routes: Vec<(String, String, u16, String)> = routes
            .into_iter()
            .map(|(m, p, s, b)| (m.to_string(), p.to_string(), s, b.to_string()))
            .collect();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let head_end = loop {
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break buf.len();
                    }
                    buf.extend_from_slice(&chunk[..n]);
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let length: usize = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse().ok())?
                    })
                    .unwrap_or(0);
                while buf.len() < head_end + length {
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let mut first = head.lines().next().unwrap_or("").split(' ');
                let method = first.next().unwrap_or("").to_string();
                let path = first.next().unwrap_or("").to_string();
                let auth = head.lines().find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("authorization")
                        .then(|| v.trim().to_string())
                });
                let body = String::from_utf8_lossy(&buf[head_end..]).to_string();
                log.lock().unwrap().push(Seen {
                    method: method.clone(),
                    path: path.clone(),
                    auth,
                    body,
                });
                let (status, body) = routes
                    .iter()
                    .find(|r| r.0 == method && r.1 == path)
                    .map(|r| (r.2, r.3.clone()))
                    .unwrap_or((404, String::new()));
                let out = format!(
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(out.as_bytes());
            }
        });
        (base, seen)
    }

    pub(crate) fn client(base: &str) -> Woodpecker {
        let tokens = Memory::default();
        let host = base.trim_start_matches("http://");
        tokens.set(host, "wp-token").unwrap();
        Woodpecker::new(Box::new(tokens))
    }

    pub(crate) fn repo_ci(base: &str) -> RepoCi {
        RepoCi {
            provider: "woodpecker".into(),
            base: base.into(),
            host: base.trim_start_matches("http://").into(),
            repo: 7,
            name: Some("team/back".into()),
        }
    }

    const RUN_113: &str = r#"{"number":113,"event":"push","status":"blocked","branch":"dev","ref":"refs/heads/dev","commit":"46423a91aa","message":"feat: one\n\nbody","author":"olga","created":10,"started":0,"finished":0,"errors":[],"variables":{"B":"2","A":"1"}}"#;

    #[test]
    fn marks_follow_woodpecker_where_github_was_not_told() {
        // 1: approved and running. 2: dropped while held, its workflow never ran. 3: still
        // held. 4: passed. 5: deleted there. 6: one workflow passed, the other failed.
        let (base, seen) = fake(vec![
            (
                "GET",
                "/api/repos/7/pipelines/1",
                200,
                r#"{"number":1,"status":"running","workflows":[{"pid":1,"name":"build","state":"running"}]}"#,
            ),
            (
                "GET",
                "/api/repos/7/pipelines/2",
                200,
                r#"{"number":2,"status":"killed","workflows":[{"pid":1,"name":"build","state":"skipped"}]}"#,
            ),
            (
                "GET",
                "/api/repos/7/pipelines/3",
                200,
                r#"{"number":3,"status":"blocked","workflows":[{"pid":1,"name":"build","state":"blocked"}]}"#,
            ),
            (
                "GET",
                "/api/repos/7/pipelines/4",
                200,
                r#"{"number":4,"status":"success","workflows":[{"pid":1,"name":"build","state":"success"}]}"#,
            ),
            (
                "GET",
                "/api/repos/7/pipelines/6",
                200,
                r#"{"number":6,"status":"failure","workflows":[{"pid":1,"name":"lint","state":"success"},{"pid":2,"name":"test","state":"failure"}]}"#,
            ),
        ]);
        let check = |url: String, state: &str| {
            format!(r#"{{"name":"w","state":"{state}","url":"{url}","since":5}}"#)
        };
        let commit = |checks: &[String], total: usize| -> Option<Ci> {
            let json = format!(
                r#"{{"state":"waiting","checks":[{}],"total":{total}}}"#,
                checks.join(",")
            );
            Some(serde_json::from_str(&json).unwrap())
        };
        let at = |n: u64, pid: u64| check(format!("{base}/repos/7/pipeline/{n}/{pid}"), "waiting");
        let passed = check(
            "https://github.com/o/r/actions/runs/1/job/2".into(),
            "success",
        );
        let elsewhere = check(
            "https://ci.no-token.org/repos/7/pipeline/2/1".into(),
            "waiting",
        );
        let github: HashMap<String, Option<Ci>> = [
            ("running", commit(&[passed.clone(), at(1, 1)], 2)),
            ("dropped", commit(&[passed.clone(), at(2, 1)], 2)),
            ("held", commit(&[at(3, 1)], 1)),
            ("passed", commit(&[passed.clone(), at(4, 1)], 2)),
            ("deleted", commit(&[at(5, 1)], 1)),
            ("no token", commit(&[elsewhere], 1)),
            ("two", commit(&[at(6, 1), at(6, 2)], 2)),
            ("partly listed", commit(&[at(4, 1)], 60)),
            ("none", None),
        ]
        .map(|(k, v)| (k.to_string(), v))
        .into();
        let woodpecker = client(&base);
        let mut found = github.clone();
        refresh_marks(&woodpecker, &mut found);
        let state = |k: &str| found[k].as_ref().unwrap().state;
        assert_eq!(state("running"), CiState::Pending);
        assert_eq!(state("dropped"), CiState::Failure);
        assert_eq!(state("held"), CiState::Waiting);
        assert_eq!(state("passed"), CiState::Success);
        assert_eq!(state("deleted"), CiState::Waiting, "GitHub's word is kept");
        assert_eq!(state("no token"), CiState::Waiting, "GitHub's word is kept");
        assert_eq!(state("two"), CiState::Failure);
        assert_eq!(
            found["two"].as_ref().unwrap().checks[0].state,
            CiState::Success,
            "each check follows its own workflow"
        );
        assert_eq!(
            state("partly listed"),
            CiState::Waiting,
            "the checks not listed may still wait"
        );
        assert_eq!(found["none"], None);

        // Asked again at once: every answer is still held, nothing is sent.
        let sent = seen.lock().unwrap().len();
        assert_eq!(sent, 6, "one read per pipeline");
        let mut again = github.clone();
        refresh_marks(&woodpecker, &mut again);
        assert_eq!(again, found);
        assert_eq!(seen.lock().unwrap().len(), sent);
    }

    #[test]
    fn a_server_that_fails_is_left_alone_and_githubs_marks_stay() {
        let (base, seen) = fake(vec![
            ("GET", "/api/repos/7/pipelines/1", 401, ""),
            ("GET", "/api/repos/7/pipelines/2", 401, ""),
            ("GET", "/api/repos/7/pipelines/3", 401, ""),
        ]);
        let mut found: HashMap<String, Option<Ci>> = (1..=3)
            .map(|n| {
                let json = format!(
                    r#"{{"state":"waiting","checks":[{{"name":"w","state":"waiting","url":"{base}/repos/7/pipeline/{n}/1"}}],"total":1}}"#
                );
                (n.to_string(), Some(serde_json::from_str(&json).unwrap()))
            })
            .collect();
        let before = found.clone();
        refresh_marks(&client(&base), &mut found);
        assert_eq!(found, before);
        assert_eq!(seen.lock().unwrap().len(), 1, "the others are not tried");
    }

    #[test]
    fn detects_woodpecker_from_cached_checks() {
        let actions = r#"{"state":"success","checks":[{"name":"build","state":"success","url":"https://github.com/o/r/actions/runs/1/job/2"}],"total":1}"#;
        let wp = r#"{"state":"pending","checks":[{"name":"ci/woodpecker/push/build","state":"pending","url":"https://CI.example.org/repos/7/pipeline/113/1"}],"total":1}"#;
        assert_eq!(detect(&[actions.into()]), None);
        let found = detect(&["not json".into(), actions.into(), wp.into()]).unwrap();
        assert_eq!(
            (found.host.as_str(), found.repo, found.base.as_str()),
            ("ci.example.org", 7, "https://ci.example.org")
        );
        assert_eq!(found.label(), "Woodpecker at ci.example.org · repo 7");
    }

    #[test]
    fn detection_picks_the_server_most_commits_name() {
        let check = |host: &str, repo: u64, n: u64| {
            format!(
                r#"{{"name":"ci/woodpecker/push/build","state":"success","url":"https://{host}/repos/{repo}/pipeline/{n}/1"}}"#
            )
        };
        let commit = |checks: &[String]| {
            format!(
                r#"{{"state":"success","checks":[{}],"total":1}}"#,
                checks.join(",")
            )
        };
        // The newest commit names another deployment's server; three older ones name ours,
        // and one of them names ours twice (a restart), which still counts once.
        let cached = [
            commit(&[check("ci.other.org", 2, 9)]),
            commit(&[check("ci.ours.org", 1, 3), check("ci.ours.org", 1, 4)]),
            commit(&[check("ci.ours.org", 1, 2)]),
            commit(&[check("ci.ours.org", 1, 1), check("ci.other.org", 2, 8)]),
        ];
        let found = detect(&cached).unwrap();
        assert_eq!((found.host.as_str(), found.repo), ("ci.ours.org", 1));
        // A tie goes to the server seen first, in the newest commit.
        let tie = [
            commit(&[check("ci.other.org", 2, 9)]),
            commit(&[check("ci.ours.org", 1, 1)]),
        ];
        assert_eq!(detect(&tie).unwrap().host, "ci.other.org");
    }

    #[test]
    fn a_setting_by_hand_or_off_wins_over_detection_and_can_be_cleared() {
        let store = Store::in_memory();
        let wp = r#"{"state":"pending","checks":[{"name":"w","state":"pending","url":"https://ci.example.org/repos/7/pipeline/1"}],"total":1}"#;
        store
            .save_ci_checks(
                "o/r",
                &[(
                    "a".repeat(40),
                    crate::store::CachedCi {
                        ci: Some(wp.into()),
                        settled: false,
                        fetched: 1,
                    },
                )],
            )
            .unwrap();
        let woodpecker = Woodpecker::new(Box::new(Memory::default()));
        let got = info(&store, &woodpecker, "repo-1", Some("o/r".into()));
        assert_eq!(
            (got.how, got.ci.as_ref().map(|c| c.repo)),
            ("detected", Some(7))
        );
        assert!(!got.token);
        save_setting(&store, "repo-1", Some(&Setting::Off)).unwrap();
        let got = info(&store, &woodpecker, "repo-1", Some("o/r".into()));
        assert_eq!((got.how, got.ci), ("off", None));
        let mut by_hand = repo_ci("https://ci.other.org");
        by_hand.host = "ci.other.org".into();
        save_setting(&store, "repo-1", Some(&Setting::Set(by_hand.clone()))).unwrap();
        let got = info(&store, &woodpecker, "repo-1", Some("o/r".into()));
        assert_eq!((got.how, got.ci), ("set", Some(by_hand)));
        save_setting(&store, "repo-1", None).unwrap();
        assert_eq!(
            info(&store, &woodpecker, "repo-1", Some("o/r".into())).how,
            "detected"
        );
        assert_eq!(info(&store, &woodpecker, "repo-2", None).how, "none");
    }

    #[test]
    fn each_action_names_its_exact_request_and_bad_ones_are_refused() {
        let run = Action::Run {
            branch: "feature/x".into(),
            variables: vec![
                Variable {
                    name: "SITE".into(),
                    value: "staff".into(),
                },
                Variable {
                    name: "SITE".into(),
                    value: "all".into(),
                },
            ],
        };
        let r = run.request(7);
        assert_eq!(r.path, "/api/repos/7/pipelines");
        assert_eq!(
            r.body.unwrap(),
            json!({ "branch": "feature/x", "variables": { "SITE": "all" } }),
            "a name given twice keeps its last value, as Woodpecker would"
        );
        for (action, path) in [
            (
                Action::Restart { number: 113 },
                "/api/repos/7/pipelines/113",
            ),
            (
                Action::Cancel { number: 113 },
                "/api/repos/7/pipelines/113/cancel",
            ),
            (
                Action::Approve { number: 113 },
                "/api/repos/7/pipelines/113/approve",
            ),
            (
                Action::Decline { number: 113 },
                "/api/repos/7/pipelines/113/decline",
            ),
            (
                Action::RunCron {
                    id: 3,
                    name: "nightly".into(),
                },
                "/api/repos/7/cron/3",
            ),
        ] {
            let r = action.request(7);
            assert_eq!((r.path.as_str(), r.body), (path, None), "{action:?}");
            assert!(action.check().is_ok());
        }
        for bad in ["", "-x", "a b", "a..b", "x.lock", "a:b", "a~1", "/a", "a/"] {
            let a = Action::Run {
                branch: bad.into(),
                variables: vec![],
            };
            assert!(a.check().is_err(), "{bad:?}");
        }
        for bad in ["", "1A", "A-B", "A B"] {
            let a = Action::Run {
                branch: "dev".into(),
                variables: vec![Variable {
                    name: bad.into(),
                    value: "v".into(),
                }],
            };
            assert!(a.check().is_err(), "{bad:?}");
        }
        assert!(Action::Approve { number: 0 }.check().is_err());
        let p = preview(
            &repo_ci("https://ci.example.org"),
            &Action::Approve { number: 113 },
            Path::new("."),
        )
        .unwrap();
        assert_eq!(
            p.request,
            "POST https://ci.example.org/api/repos/7/pipelines/113/approve"
        );
        assert_eq!((p.body, p.verb), (None, "Approve"));
    }

    #[test]
    fn reads_the_list_with_its_filter_and_a_pipeline_and_its_crons() {
        let list = format!("[{RUN_113}]");
        let one = r#"{"number":113,"status":"failure","event":"push","commit":"46423a91aa","branch":"dev","message":"feat: one","workflows":[{"pid":1,"name":"build","state":"failure","started":11,"finished":20,"children":[{"id":9,"pid":2,"name":"test","state":"failure","exit_code":1,"started":12,"finished":19}]}]}"#;
        let (base, seen) = fake(vec![
            (
                "GET",
                "/api/repos/7/pipelines?page=2&perPage=50&branch=feature/x%20y&event=push,manual",
                200,
                list.as_str(),
            ),
            ("GET", "/api/repos/7/pipelines/113", 200, one),
            (
                "GET",
                "/api/repos/7/cron",
                200,
                r#"[{"id":3,"name":"nightly","branch":"dev","schedule":"@daily","next_exec":99,"enabled":true}]"#,
            ),
        ]);
        let wp = client(&base);
        let ci = repo_ci(&base);
        let filter = Filter {
            branch: Some("feature/x y".into()),
            event: Some("push,manual".into()),
            status: Some(" ".into()),
            page: Some(2),
        };
        let page = runs(&wp, &ci, &filter).unwrap();
        assert!(!page.more);
        let r = &page.runs[0];
        assert_eq!(
            (r.number, r.status.as_str(), r.subject.as_str()),
            (113, "blocked", "feat: one")
        );
        assert!(r.live());
        assert_eq!(
            r.variables,
            vec![("A".into(), "1".into()), ("B".into(), "2".into())]
        );
        let d = detail(&wp, &ci, 113).unwrap();
        assert!(!d.live);
        assert_eq!(d.url, format!("{base}/repos/7/pipeline/113"));
        let w = &d.workflows[0];
        assert_eq!(
            (w.began, w.ended, w.steps[0].began, w.steps[0].ended),
            (11, 20, 12, 19)
        );
        let c = crons(&wp, &ci).unwrap();
        assert_eq!((c[0].id, c[0].name.as_str(), c[0].next), (3, "nightly", 99));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert!(
            seen.iter()
                .all(|s| s.method == "GET" && s.auth.as_deref() == Some("Bearer wp-token"))
        );
    }

    #[test]
    fn sends_each_action_with_its_token_and_says_what_happened() {
        let started = RUN_113.replace("113", "120").replace("blocked", "pending");
        let (base, seen) = fake(vec![
            ("POST", "/api/repos/7/pipelines", 200, started.as_str()),
            ("POST", "/api/repos/7/pipelines/113", 200, started.as_str()),
            ("POST", "/api/repos/7/pipelines/113/cancel", 204, ""),
            ("POST", "/api/repos/7/pipelines/113/approve", 200, RUN_113),
            ("POST", "/api/repos/7/pipelines/113/decline", 200, RUN_113),
            ("POST", "/api/repos/7/cron/3", 200, started.as_str()),
        ]);
        let wp = client(&base);
        let ci = repo_ci(&base);
        let run = Action::Run {
            branch: "dev".into(),
            variables: vec![Variable {
                name: "SITE".into(),
                value: "staff".into(),
            }],
        };
        let out = act(&wp, &ci, &run).unwrap();
        assert_eq!(
            (out.message.as_str(), out.number),
            ("Pipeline 120 started on dev.", Some(120))
        );
        let out = act(&wp, &ci, &Action::Restart { number: 113 }).unwrap();
        assert_eq!(out.message, "Pipeline 113 runs again as 120.");
        let out = act(&wp, &ci, &Action::Cancel { number: 113 }).unwrap();
        assert_eq!(
            (out.message.as_str(), out.number),
            ("Pipeline 113 was cancelled.", Some(113))
        );
        assert!(
            act(&wp, &ci, &Action::Approve { number: 113 })
                .unwrap()
                .message
                .contains("approved")
        );
        assert!(
            act(&wp, &ci, &Action::Decline { number: 113 })
                .unwrap()
                .message
                .contains("declined")
        );
        let out = act(
            &wp,
            &ci,
            &Action::RunCron {
                id: 3,
                name: "nightly".into(),
            },
        )
        .unwrap();
        assert_eq!(out.message, "The cron job nightly started pipeline 120.");
        let seen = seen.lock().unwrap();
        assert_eq!(
            seen.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(),
            [
                "/api/repos/7/pipelines",
                "/api/repos/7/pipelines/113",
                "/api/repos/7/pipelines/113/cancel",
                "/api/repos/7/pipelines/113/approve",
                "/api/repos/7/pipelines/113/decline",
                "/api/repos/7/cron/3",
            ]
        );
        assert!(
            seen.iter()
                .all(|s| s.method == "POST" && s.auth.as_deref() == Some("Bearer wp-token"))
        );
        let body: Value = serde_json::from_str(&seen[0].body).unwrap();
        assert_eq!(
            body,
            json!({ "branch": "dev", "variables": { "SITE": "staff" } })
        );
        assert!(
            seen[1..].iter().all(|s| s.body.is_empty()),
            "no body but the build's"
        );
    }

    #[test]
    fn says_refusals_in_words_and_sends_nothing_without_a_token() {
        let (base, seen) = fake(vec![
            ("POST", "/api/repos/7/pipelines/1/approve", 401, ""),
            ("POST", "/api/repos/7/pipelines/2/approve", 403, ""),
            (
                "POST",
                "/api/repos/7/pipelines/3/approve",
                403,
                "repo does not allow deployments",
            ),
            ("POST", "/api/repos/7/pipelines", 204, ""),
            ("POST", "/api/repos/7/pipelines/4/approve", 302, ""),
        ]);
        let wp = client(&base);
        let ci = repo_ci(&base);
        let host = base.trim_start_matches("http://");
        let approve = |n| act(&wp, &ci, &Action::Approve { number: n }).unwrap_err();
        assert_eq!(
            approve(1),
            format!("The token for {host} was refused: renew it.")
        );
        assert_eq!(
            approve(2),
            format!("This token has no push rights on team/back at {host}.")
        );
        assert_eq!(
            approve(3),
            format!("{host} refused: repo does not allow deployments.")
        );
        assert!(approve(4).contains("redirect"));
        let none = act(
            &wp,
            &ci,
            &Action::Run {
                branch: "dev".into(),
                variables: vec![],
            },
        )
        .unwrap();
        assert!(none.message.contains("started nothing"), "{}", none.message);
        assert_eq!(none.number, None);
        let count = seen.lock().unwrap().len();
        let other = Woodpecker::new(Box::new(Memory::default()));
        let err = act(&other, &ci, &Action::Approve { number: 1 }).unwrap_err();
        assert!(err.starts_with("No Woodpecker token is saved"), "{err}");
        assert_eq!(
            seen.lock().unwrap().len(),
            count,
            "nothing sent without a token"
        );
        let bad = act(
            &wp,
            &ci,
            &Action::Run {
                branch: "-x".into(),
                variables: vec![],
            },
        );
        assert!(bad.is_err());
        assert_eq!(
            seen.lock().unwrap().len(),
            count,
            "nothing sent for a refused action"
        );
    }
}
