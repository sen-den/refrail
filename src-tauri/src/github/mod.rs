//! GitHub: the open pull requests of a repo and the CI checks of its commits, for repos whose
//! origin is on github.com. Read only: refrail never writes to GitHub.
//!
//! The token comes from, in order: `GH_TOKEN` or `GITHUB_TOKEN`; a token saved in refrail
//! (the OS keychain: Windows Credential Manager, macOS Keychain, Secret Service); `gh auth
//! token`. Requests go to GitHub's GraphQL API, two at a time. A commit's checks are cached in
//! the store once they cannot change any more; the finalize gate always asks again, since a
//! failed check can be re-run. A GitHub Actions job's log comes from the REST API (see
//! `Github::actions_log`), and the token goes nowhere but GitHub's API host.

pub mod query;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Value, json};

pub use query::{Check, Ci, CiState, PullRequest, ReviewThread};

use crate::git::{self, Limiter, git};
use crate::store::{CachedCi, Store};

const API: &str = "https://api.github.com/graphql";
const REST: &str = "https://api.github.com";
const KEYCHAIN_SERVICE: &str = "refrail";
const KEYCHAIN_USER: &str = "github.com";
/// Checks still running, or waiting for an approval that can come any moment, are asked again
/// after this long.
const PENDING_TTL_MS: i64 = 60_000;
/// A commit whose CI failed, or that has no checks, is asked again after this long: a failed
/// check may be re-run... (A commit GitHub does not know yet is asked again after
/// [`PENDING_TTL_MS`]: it may be pushed any moment.)
const QUIET_TTL_MS: i64 = 10 * 60_000;
/// ...until it is this old; then it will not get any, and a check still running is stuck.
const QUIET_AFTER_SECS: i64 = 86_400;
/// Open pull requests are read again after this long.
const PRS_TTL: Duration = Duration::from_secs(60);
/// Pages of 100 open pull requests read at most.
const PR_PAGES: usize = 3;
const TIMEOUT: Duration = Duration::from_secs(20);
/// A job's log may be large and its storage host slow.
const LOG_TIMEOUT: Duration = Duration::from_secs(90);

/// GitHub requests at once, across the app.
static LIMITER: Limiter = Limiter::new(2);

/// A repo's open pull requests and when they were read.
type PrsRead = (Instant, Arc<Vec<PullRequest>>);
/// When a pull request's review threads were read, the head commit they were read at, and them.
type ThreadsRead = (Instant, String, Arc<Vec<ReviewThread>>);
/// Pages of 100 review threads read for one pull request, at most.
const THREAD_PAGES: usize = 5;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

// ---------------------------------------------------------------------------------------------
// Which repo

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoId {
    pub owner: String,
    pub name: String,
}

impl RepoId {
    /// `owner/name`: the CI cache's key, shared by every clone of the repo.
    pub fn key(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    pub fn url(&self) -> String {
        format!("https://github.com/{}/{}", self.owner, self.name)
    }
}

/// `owner/name` from a remote URL on github.com (HTTPS or SSH), or None.
pub fn parse_remote(url: &str) -> Option<RepoId> {
    let url = url.trim();
    let path = if let Some(rest) = url.strip_prefix("git@github.com:") {
        rest
    } else {
        let rest = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
            .or_else(|| url.strip_prefix("ssh://"))
            .or_else(|| url.strip_prefix("git://"))?;
        // Drop a user (`user@` or `git@`) and a port.
        let rest = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
        let (host, path) = rest.split_once('/')?;
        let host = host.split(':').next()?;
        if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("www.github.com")
        {
            return None;
        }
        path
    };
    owner_name(path.trim_end_matches('/').trim_end_matches(".git"))
}

fn owner_name(path: &str) -> Option<RepoId> {
    let (owner, name) = path.split_once('/')?;
    let ok = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    };
    (ok(owner) && ok(name)).then(|| RepoId {
        owner: owner.to_string(),
        name: name.to_string(),
    })
}

/// The GitHub repo behind a checkout: `git config refrail.github` (`owner/name`, for a mirror
/// or a test sandbox) when set, else origin's URL when it is on github.com.
pub fn repo_of(path: &Path) -> Option<RepoId> {
    if let Ok(text) = git(["config", "--get", "refrail.github"]).cwd(path).text() {
        return owner_name(text.trim());
    }
    let url = git(["remote", "get-url", "origin"]).cwd(path).text().ok()?;
    parse_remote(&url)
}

// ---------------------------------------------------------------------------------------------
// Token

#[derive(Debug, Clone)]
struct Token {
    value: String,
    /// Where it came from, as the status bar says it.
    source: &'static str,
    login: Option<String>,
}

fn keychain() -> keyring::Result<keyring::Entry> {
    keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_USER)
}

fn saved_token() -> Option<String> {
    keychain()
        .ok()?
        .get_password()
        .ok()
        .filter(|t| !t.trim().is_empty())
}

fn discover() -> Option<Token> {
    let token = |value: String, source| Token {
        value: value.trim().to_string(),
        source,
        login: None,
    };
    for var in ["GH_TOKEN", "GITHUB_TOKEN"] {
        if let Ok(v) = std::env::var(var)
            && !v.trim().is_empty()
        {
            return Some(token(
                v,
                if var == "GH_TOKEN" {
                    "GH_TOKEN"
                } else {
                    "GITHUB_TOKEN"
                },
            ));
        }
    }
    if let Some(v) = saved_token() {
        return Some(token(v, "refrail"));
    }
    let gh = git::gh(["auth", "token", "--hostname", "github.com"])
        .timeout(Duration::from_secs(10))
        .text()
        .ok()
        .filter(|t| !t.trim().is_empty())?;
    Some(token(gh, "gh"))
}

/// What the status bar and the GitHub dialog show.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubStatus {
    pub connected: bool,
    /// "gh", "refrail" (saved in the keychain), "GH_TOKEN" or "GITHUB_TOKEN".
    pub source: Option<String>,
    pub login: Option<String>,
    pub error: Option<String>,
    /// A token is saved in refrail's keychain entry.
    pub saved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GithubError {
    NotConnected,
    /// GitHub turned the token down (401).
    Rejected,
    RateLimited {
        minutes: i64,
    },
    Network(String),
    Api(String),
}

impl std::fmt::Display for GithubError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GithubError::NotConnected => write!(f, "GitHub is not connected"),
            GithubError::Rejected => write!(f, "GitHub turned the token down"),
            GithubError::RateLimited { minutes } => {
                write!(f, "GitHub's rate limit is spent for {minutes} more min")
            }
            GithubError::Network(e) => write!(f, "GitHub could not be reached: {e}"),
            GithubError::Api(e) => write!(f, "GitHub answered: {e}"),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The client

pub struct Github {
    store: Arc<Store>,
    agent: ureq::Agent,
    /// Follows no redirects: a job's log is fetched from where GitHub points, without the token.
    plain: ureq::Agent,
    api: String,
    /// The REST API's base: `https://api.github.com`.
    rest: String,
    /// None until looked for; then the token, or None when there is none.
    token: Mutex<Option<Option<Token>>>,
    last_error: Mutex<Option<String>>,
    repos: Mutex<HashMap<PathBuf, Option<RepoId>>>,
    prs: Mutex<HashMap<String, PrsRead>>,
    /// By repo key and pull request number.
    threads: Mutex<HashMap<(String, u32), ThreadsRead>>,
}

impl Github {
    /// `REFRAIL_GITHUB_API` points it at another GraphQL endpoint (a test server), and
    /// `REFRAIL_GITHUB_REST` at another REST base.
    pub fn new(store: Arc<Store>) -> Github {
        let api = std::env::var("REFRAIL_GITHUB_API")
            .ok()
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| API.to_string());
        let rest = std::env::var("REFRAIL_GITHUB_REST")
            .ok()
            .filter(|a| !a.is_empty())
            .unwrap_or_else(|| REST.to_string())
            .trim_end_matches('/')
            .to_string();
        let plain = ureq::Agent::config_builder()
            .timeout_global(Some(LOG_TIMEOUT))
            .http_status_as_error(false)
            .max_redirects(0)
            .user_agent("refrail")
            .proxy(ureq::Proxy::try_from_env())
            .build()
            .into();
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .user_agent("refrail")
            .proxy(ureq::Proxy::try_from_env())
            .build()
            .into();
        Github {
            store,
            agent,
            plain,
            api,
            rest,
            token: Mutex::new(None),
            last_error: Mutex::new(None),
            repos: Mutex::new(HashMap::new()),
            prs: Mutex::new(HashMap::new()),
            threads: Mutex::new(HashMap::new()),
        }
    }

    /// A client of `api` with a fixed token, for tests: it never looks for a real one.
    #[cfg(test)]
    pub(crate) fn for_test(store: Arc<Store>, api: String, token: &str) -> Github {
        let g = Github::new(store);
        let g = Github { api, ..g };
        *lock(&g.token) = Some(Some(Token {
            value: token.to_string(),
            source: "test",
            login: Some("tester".into()),
        }));
        g
    }

    /// The same client with REST calls going to `rest`, for tests.
    #[cfg(test)]
    pub(crate) fn with_rest(self, rest: String) -> Github {
        Github { rest, ..self }
    }

    /// The GitHub repo behind a checkout, remembered per path.
    pub fn repo(&self, path: &Path) -> Option<RepoId> {
        if let Some(r) = lock(&self.repos).get(path) {
            return r.clone();
        }
        let r = repo_of(path);
        lock(&self.repos).insert(path.to_path_buf(), r.clone());
        r
    }

    fn token(&self) -> Option<Token> {
        let mut t = lock(&self.token);
        if t.is_none() {
            *t = Some(discover());
        }
        t.clone().flatten()
    }

    /// Who the token belongs to, asked once per token.
    pub fn status(&self) -> GithubStatus {
        let saved = saved_token().is_some();
        let Some(token) = self.token() else {
            return GithubStatus {
                saved,
                error: lock(&self.last_error).clone(),
                ..Default::default()
            };
        };
        let login = match token.login.clone() {
            Some(l) => Ok(l),
            None => self.viewer(&token.value),
        };
        match login {
            Ok(login) => {
                if let Some(Some(t)) = lock(&self.token).as_mut()
                    && t.value == token.value
                {
                    t.login = Some(login.clone());
                }
                *lock(&self.last_error) = None;
                GithubStatus {
                    connected: true,
                    source: Some(token.source.to_string()),
                    login: Some(login),
                    error: None,
                    saved,
                }
            }
            Err(e) => GithubStatus {
                connected: false,
                source: Some(token.source.to_string()),
                login: None,
                error: Some(e.to_string()),
                saved,
            },
        }
    }

    fn viewer(&self, token: &str) -> Result<String, GithubError> {
        let data = self.post(token, &json!({ "query": query::VIEWER }))?;
        data["viewer"]["login"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| GithubError::Api("no viewer login".into()))
    }

    /// Checks a personal access token with GitHub and saves it in the OS keychain.
    pub fn save_token(&self, value: &str) -> Result<GithubStatus, String> {
        let value = value.trim();
        if value.is_empty() {
            return Err("The token is empty.".into());
        }
        let login = self.viewer(value).map_err(|e| e.to_string())?;
        keychain()
            .and_then(|e| e.set_password(value))
            .map_err(|e| format!("The keychain did not take the token: {e}"))?;
        *lock(&self.token) = None;
        let mut status = self.status();
        if status.login.is_none() {
            status.login = Some(login);
        }
        Ok(status)
    }

    /// Removes the token saved in refrail; `gh`'s, if any, is used again.
    pub fn forget_token(&self) -> GithubStatus {
        if let Ok(entry) = keychain() {
            let _ = entry.delete_credential();
        }
        *lock(&self.token) = None;
        self.status()
    }

    /// Looks for the token again (after `gh auth login`, say).
    pub fn rediscover(&self) -> GithubStatus {
        *lock(&self.token) = None;
        self.status()
    }

    fn post(&self, token: &str, body: &Value) -> Result<Value, GithubError> {
        let _permit = LIMITER.acquire();
        let mut resp = self
            .agent
            .post(&self.api)
            .header("Authorization", &format!("bearer {token}"))
            .content_type("application/json")
            .send(body.to_string())
            .map_err(|e| GithubError::Network(e.to_string()))?;
        let status = resp.status().as_u16();
        let header = |name: &str| {
            resp.headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        };
        let remaining = header("x-ratelimit-remaining");
        let reset = header("x-ratelimit-reset").and_then(|r| r.parse::<i64>().ok());
        let text = resp
            .body_mut()
            .read_to_string()
            .map_err(|e| GithubError::Network(e.to_string()))?;
        match status {
            401 => return Err(GithubError::Rejected),
            403 | 429 if remaining.as_deref() == Some("0") || text.contains("rate limit") => {
                let minutes = reset.map_or(60, |r| ((r * 1000 - now_ms()) / 60_000).max(1));
                return Err(GithubError::RateLimited { minutes });
            }
            200 => {}
            s => {
                return Err(GithubError::Api(format!(
                    "HTTP {s}: {}",
                    text.chars().take(200).collect::<String>()
                )));
            }
        }
        let value: Value =
            serde_json::from_str(&text).map_err(|e| GithubError::Api(e.to_string()))?;
        if value["data"].is_null() {
            let messages: Vec<&str> = value["errors"]
                .as_array()
                .map(|errs| errs.iter().filter_map(|e| e["message"].as_str()).collect())
                .unwrap_or_default();
            return Err(GithubError::Api(if messages.is_empty() {
                "no data".into()
            } else {
                messages.join("; ")
            }));
        }
        Ok(value["data"].clone())
    }

    /// A query with the current token; a token GitHub turns down is looked for again once
    /// (`gh` may have refreshed it).
    fn graphql(&self, query: &str, variables: Value) -> Result<Value, GithubError> {
        let body = json!({ "query": query, "variables": variables });
        let token = self.token().ok_or(GithubError::NotConnected)?;
        let result = match self.post(&token.value, &body) {
            Err(GithubError::Rejected) => {
                *lock(&self.token) = None;
                match self.token() {
                    Some(t) if t.value != token.value => self.post(&t.value, &body),
                    _ => Err(GithubError::Rejected),
                }
            }
            other => other,
        };
        if let Err(e) = &result {
            *lock(&self.last_error) = Some(e.to_string());
        }
        result
    }

    /// The repo's open pull requests (from its own branches), newest activity first.
    pub fn pull_requests(
        &self,
        repo: &RepoId,
        fresh: bool,
    ) -> Result<Arc<Vec<PullRequest>>, GithubError> {
        let key = repo.key();
        if !fresh
            && let Some((at, prs)) = lock(&self.prs).get(&key)
            && at.elapsed() < PRS_TTL
        {
            return Ok(Arc::clone(prs));
        }
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..PR_PAGES {
            let mut vars = query::variables(&repo.owner, &repo.name);
            vars["cursor"] = cursor.clone().map_or(Value::Null, Value::String);
            let data = self.graphql(query::PULL_REQUESTS, vars)?;
            let (page, next) = query::parse_pull_requests(&data);
            all.extend(page);
            cursor = next;
            if cursor.is_none() {
                break;
            }
        }
        let prs = Arc::new(all);
        lock(&self.prs).insert(key, (Instant::now(), Arc::clone(&prs)));
        Ok(prs)
    }

    /// A pull request's review threads, and the head commit their lines belong to. Kept as long
    /// as the pull request list is, and read again once the pull request's head moved.
    pub fn review_threads(
        &self,
        repo: &RepoId,
        pr: &PullRequest,
        fresh: bool,
    ) -> Result<(String, Arc<Vec<ReviewThread>>), GithubError> {
        let key = (repo.key(), pr.number);
        if !fresh
            && let Some((at, head, threads)) = lock(&self.threads).get(&key)
            && at.elapsed() < PRS_TTL
            && head == &pr.head_oid
        {
            return Ok((head.clone(), Arc::clone(threads)));
        }
        let mut all = Vec::new();
        let mut head = pr.head_oid.clone();
        let mut cursor: Option<String> = None;
        for _ in 0..THREAD_PAGES {
            let mut vars = query::variables(&repo.owner, &repo.name);
            vars["number"] = json!(pr.number);
            vars["cursor"] = cursor.clone().map_or(Value::Null, Value::String);
            let data = self.graphql(query::REVIEW_THREADS, vars)?;
            let (at, page, next) = query::parse_review_threads(&data);
            if let Some(at) = at {
                head = at;
            }
            all.extend(page);
            cursor = next;
            if cursor.is_none() {
                break;
            }
        }
        let threads = Arc::new(all);
        lock(&self.threads).insert(key, (Instant::now(), head.clone(), Arc::clone(&threads)));
        Ok((head, threads))
    }

    /// A GitHub Actions job's log, its last `max` bytes, and how many bytes before them were
    /// left out. GitHub answers with a redirect to a storage host; it is followed by hand,
    /// without the `Authorization` header, so the token never leaves GitHub's API host.
    pub fn actions_log(
        &self,
        owner: &str,
        name: &str,
        job: u64,
        max: usize,
    ) -> Result<(String, usize), GithubError> {
        let token = self.token().ok_or(GithubError::NotConnected)?;
        let url = format!("{}/repos/{owner}/{name}/actions/jobs/{job}/logs", self.rest);
        let location = {
            let _permit = LIMITER.acquire();
            let resp = self
                .plain
                .get(&url)
                .header("Authorization", &format!("Bearer {}", token.value))
                .header("Accept", "application/vnd.github+json")
                .call()
                .map_err(|e| GithubError::Network(e.to_string()))?;
            match resp.status().as_u16() {
                301 | 302 | 303 | 307 | 308 => resp
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string)
                    .ok_or_else(|| GithubError::Api("a redirect without a location".into()))?,
                401 => return Err(GithubError::Rejected),
                404 | 410 => {
                    return Err(GithubError::Api(format!(
                        "there is no log of job {job} (yet, or any more)"
                    )));
                }
                s => return Err(GithubError::Api(format!("HTTP {s} for job {job}'s log"))),
            }
        };
        let location = if location.starts_with('/') {
            let origin = self
                .rest
                .splitn(4, '/')
                .take(3)
                .collect::<Vec<_>>()
                .join("/");
            format!("{origin}{location}")
        } else {
            location
        };
        let local = ["http://127.0.0.1", "http://localhost", "http://[::1]"]
            .iter()
            .any(|p| location.starts_with(p));
        if !location.starts_with("https://") && !local {
            return Err(GithubError::Api(
                "GitHub pointed the log at a plain HTTP address; it is not followed".into(),
            ));
        }
        // No Authorization header here: the storage host's address carries its own signature.
        let mut resp = self
            .plain
            .get(&location)
            .call()
            .map_err(|e| GithubError::Network(e.to_string()))?;
        if resp.status().as_u16() != 200 {
            return Err(GithubError::Api(format!(
                "the log's storage answered HTTP {}",
                resp.status().as_u16()
            )));
        }
        let (bytes, left_out) = crate::cilog::read_tail(resp.body_mut().as_reader(), max)
            .map_err(|e| GithubError::Network(e.to_string()))?;
        Ok((String::from_utf8_lossy(&bytes).into_owned(), left_out))
    }

    /// The CI of each commit (None: it has no checks). Cached answers are used unless `fresh`;
    /// what may still change is asked again after a while.
    pub fn checks(
        &self,
        repo: &RepoId,
        oids: &[String],
        fresh: bool,
    ) -> Result<HashMap<String, Option<Ci>>, GithubError> {
        let key = repo.key();
        let oids: Vec<String> = oids.iter().filter(|o| query::is_oid(o)).cloned().collect();
        let now = now_ms();
        let cached = if fresh {
            HashMap::new()
        } else {
            self.store.ci_checks(&key, &oids).unwrap_or_default()
        };
        let mut out = HashMap::new();
        let mut ask = Vec::new();
        for oid in &oids {
            if let Some(c) = cached.get(oid) {
                let ci: Option<Ci> = c.ci.as_deref().and_then(|j| serde_json::from_str(j).ok());
                if c.settled || now - c.fetched < ttl(ci.as_ref()) {
                    out.insert(oid.clone(), ci);
                    continue;
                }
            }
            ask.push(oid.clone());
        }
        if ask.is_empty() {
            return Ok(out);
        }
        if self.token().is_none() {
            return Err(GithubError::NotConnected);
        }
        let mut save = Vec::new();
        for batch in ask.chunks(query::CHECKS_PER_QUERY) {
            let data = self.graphql(
                &query::checks_query(batch),
                query::variables(&repo.owner, &repo.name),
            )?;
            let mut answered: HashMap<String, query::CommitCi> = query::parse_checks(&data)
                .into_iter()
                .map(|c| (c.oid.clone(), c))
                .collect();
            for oid in batch {
                let (ci, settled, fetched) = match answered.remove(oid) {
                    Some(c) => {
                        // A day after the commit, what is still missing or running never
                        // comes (a CI that skipped it, a status nobody finishes). A check
                        // waiting for approval can be approved any day, so it is asked again.
                        let waiting = c.ci.as_ref().is_some_and(|ci| ci.state == CiState::Waiting);
                        let old = !waiting
                            && c.committed > 0
                            && now / 1000 - c.committed > QUIET_AFTER_SECS;
                        // Before that, only a pass is final: a failed check may be re-run.
                        let settled = old
                            || c.ci
                                .as_ref()
                                .is_some_and(|ci| ci.settled() && ci.state == CiState::Success);
                        (c.ci, settled, now)
                    }
                    // Not on GitHub (not pushed yet): kept only as long as a running check, as
                    // it may be pushed any moment.
                    None => (None, false, now - (QUIET_TTL_MS - PENDING_TTL_MS)),
                };
                save.push((
                    oid.clone(),
                    CachedCi {
                        ci: ci.as_ref().and_then(|c| serde_json::to_string(c).ok()),
                        settled,
                        fetched,
                    },
                ));
                out.insert(oid.clone(), ci);
            }
        }
        let _ = self.store.save_ci_checks(&key, &save);
        Ok(out)
    }
}

fn ttl(ci: Option<&Ci>) -> i64 {
    if ci.is_some_and(|c| matches!(c.state, CiState::Pending | CiState::Waiting)) {
        PENDING_TTL_MS
    } else {
        QUIET_TTL_MS
    }
}

// ---------------------------------------------------------------------------------------------
// For the finalize gate and the schedule

/// Where operations and the schedule learn a commit's CI.
pub trait CiSource: Send + Sync {
    /// The CI of each commit in the repo at `path`; None when the repo is not on GitHub, an
    /// error when it cannot be told (not connected, GitHub unreachable).
    fn ci(
        &self,
        path: &Path,
        oids: &[String],
        fresh: bool,
    ) -> Option<Result<HashMap<String, Option<Ci>>, String>>;

    /// The commit's page on GitHub, where all its checks are listed; None off GitHub.
    fn commit_url(&self, _path: &Path, _oid: &str) -> Option<String> {
        None
    }
}

impl CiSource for Github {
    fn ci(
        &self,
        path: &Path,
        oids: &[String],
        fresh: bool,
    ) -> Option<Result<HashMap<String, Option<Ci>>, String>> {
        let repo = self.repo(path)?;
        Some(self.checks(&repo, oids, fresh).map_err(|e| e.to_string()))
    }

    fn commit_url(&self, path: &Path, oid: &str) -> Option<String> {
        Some(format!("{}/commit/{oid}", self.repo(path)?.url()))
    }
}

/// No CI anywhere: tests, and builds without GitHub.
pub struct NoCi;

impl CiSource for NoCi {
    fn ci(
        &self,
        _: &Path,
        _: &[String],
        _: bool,
    ) -> Option<Result<HashMap<String, Option<Ci>>, String>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A GraphQL endpoint on localhost that answers every request with `status` and `answer`,
    /// and counts the requests.
    fn fake_github(status: u16, answer: Value) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/graphql", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&count);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                loop {
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf);
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text[..end]
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                counter.fetch_add(1, Ordering::SeqCst);
                let body = answer.to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (url, count)
    }

    #[test]
    fn asks_github_only_for_checks_that_may_still_change() {
        let [a, b, c, d, e, f] = ["a", "b", "c", "d", "e", "f"].map(|x| x.repeat(40));
        let rollup = |state: &str| {
            json!({ "state": state, "contexts": { "totalCount": 1, "nodes": [
                { "__typename": "StatusContext", "context": "ci", "state": state, "targetUrl": null }
            ]}})
        };
        // Dates far ahead never turn "a day old"; 2020 always is.
        let answer = json!({ "data": { "repository": {
            "c0": { "oid": a, "committedDate": "2999-01-01T00:00:00Z", "statusCheckRollup": rollup("SUCCESS") },
            "c1": { "oid": b, "committedDate": "2999-01-01T00:00:00Z", "statusCheckRollup": rollup("PENDING") },
            "c2": { "oid": c, "committedDate": "2020-01-01T00:00:00Z", "statusCheckRollup": null },
            "c3": { "oid": f, "committedDate": "2999-01-01T00:00:00Z", "statusCheckRollup": rollup("FAILURE") },
            // Waiting for approval since 2020: still asked again, as it can be approved any day.
            "c4": { "oid": e, "committedDate": "2020-01-01T00:00:00Z", "statusCheckRollup": { "state": "PENDING",
                "contexts": { "totalCount": 1, "nodes": [{ "__typename": "StatusContext", "context": "ci",
                    "state": "PENDING", "description": "Pipeline is pending approval", "targetUrl": null }] } } }
        }}});
        let (api, asked) = fake_github(200, answer);
        let store = Arc::new(Store::in_memory());
        let gh = Github::for_test(Arc::clone(&store), api, "t");
        let repo = RepoId {
            owner: "o".into(),
            name: "r".into(),
        };
        let all = vec![
            a.clone(),
            b.clone(),
            c.clone(),
            d.clone(),
            e.clone(),
            f.clone(),
            "HEAD".into(),
        ];
        let asked_now = || asked.load(Ordering::SeqCst);
        // Moves a cached answer `ms` into the past.
        let age = |oid: &String, ms: i64| {
            let mut cached = store.ci_checks("o/r", std::slice::from_ref(oid)).unwrap();
            let mut entry = cached.remove(oid).unwrap();
            entry.fetched -= ms;
            store
                .save_ci_checks("o/r", &[(oid.clone(), entry)])
                .unwrap();
        };

        let first = gh.checks(&repo, &all, false).unwrap();
        assert_eq!(asked_now(), 1);
        assert_eq!(first[&a].as_ref().unwrap().state, CiState::Success);
        assert_eq!(first[&b].as_ref().unwrap().state, CiState::Pending);
        assert_eq!(first[&f].as_ref().unwrap().state, CiState::Failure);
        assert_eq!(first[&c], None, "an old commit without checks");
        assert_eq!(first[&d], None, "a commit GitHub does not know");
        assert!(
            !first.contains_key("HEAD"),
            "only commit ids are asked about"
        );

        let again = gh.checks(&repo, &all, false).unwrap();
        assert_eq!(asked_now(), 1, "settled, or asked moments ago");
        assert_eq!(again, first);

        // Not on GitHub: asked again a minute later, as it may have been pushed by then.
        age(&d, 2 * 60_000);
        gh.checks(&repo, &all, false).unwrap();
        assert_eq!(
            asked_now(),
            2,
            "a commit GitHub did not know, a minute later"
        );
        age(&b, 2 * 60_000);
        gh.checks(&repo, &all, false).unwrap();
        assert_eq!(asked_now(), 3, "a running check, a minute later");
        age(&f, 11 * 60_000);
        gh.checks(&repo, &all, false).unwrap();
        assert_eq!(asked_now(), 4, "a failed check may have been re-run");
        age(&a, 24 * 60 * 60_000);
        gh.checks(&repo, &all, false).unwrap();
        assert_eq!(asked_now(), 4, "a pass is final");
        age(&e, 2 * 60_000);
        gh.checks(&repo, &all, false).unwrap();
        assert_eq!(
            asked_now(),
            5,
            "waiting for approval, however old, a minute later"
        );

        gh.checks(&repo, std::slice::from_ref(&a), true).unwrap();
        assert_eq!(asked_now(), 6, "the finalize gate always asks");
    }

    #[test]
    fn reads_a_pull_requests_review_threads_once_per_head() {
        let answer = json!({ "data": { "repository": { "pullRequest": {
            "headRefOid": "a".repeat(40),
            "reviewThreads": {
                "nodes": [{ "path": "marks.py", "line": 4, "startLine": null, "originalLine": 4,
                    "originalStartLine": null, "diffSide": "RIGHT", "isResolved": false, "isOutdated": false,
                    "comments": { "totalCount": 1, "nodes": [{ "author": { "login": "olga" }, "body": "Why 3?",
                        "createdAt": "2026-12-01T10:00:00Z", "url": "https://github.com/o/r/pull/7#discussion_r1" }] } }],
                "pageInfo": { "hasNextPage": false, "endCursor": null }
            }
        }}}});
        let (api, asked) = fake_github(200, answer);
        let gh = Github::for_test(Arc::new(Store::in_memory()), api, "t");
        let repo = RepoId {
            owner: "o".into(),
            name: "r".into(),
        };
        let pr = PullRequest {
            number: 7,
            title: "Retakes".into(),
            url: "https://github.com/o/r/pull/7".into(),
            draft: false,
            review: None,
            head: "feature/retakes".into(),
            head_oid: "a".repeat(40),
            base: "main".into(),
            author: None,
        };
        let (head, threads) = gh.review_threads(&repo, &pr, false).unwrap();
        assert_eq!(head, "a".repeat(40));
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].comments[0].body, "Why 3?");
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        gh.review_threads(&repo, &pr, false).unwrap();
        assert_eq!(
            asked.load(Ordering::SeqCst),
            1,
            "kept while the head is the same"
        );
        let moved = PullRequest {
            head_oid: "b".repeat(40),
            ..pr.clone()
        };
        gh.review_threads(&repo, &moved, false).unwrap();
        assert_eq!(
            asked.load(Ordering::SeqCst),
            2,
            "read again once the head moved"
        );
        gh.review_threads(&repo, &pr, true).unwrap();
        assert_eq!(asked.load(Ordering::SeqCst), 3, "fresh asks again");
    }

    #[test]
    fn says_when_github_turns_the_token_down() {
        let (api, _) = fake_github(401, json!({ "message": "Bad credentials" }));
        let gh = Github::for_test(Arc::new(Store::in_memory()), api, "t");
        assert_eq!(
            gh.post("t", &json!({ "query": "x" })),
            Err(GithubError::Rejected)
        );
        let (api, _) = fake_github(
            200,
            json!({ "data": null, "errors": [{ "message": "Could not resolve to a Repository" }] }),
        );
        let gh = Github::for_test(Arc::new(Store::in_memory()), api, "t");
        assert_eq!(
            gh.post("t", &json!({ "query": "x" })),
            Err(GithubError::Api("Could not resolve to a Repository".into()))
        );
    }

    #[test]
    fn reads_github_remotes_only() {
        let id = |o: &str, n: &str| {
            Some(RepoId {
                owner: o.into(),
                name: n.into(),
            })
        };
        for url in [
            "https://github.com/ksu-24/ksu24.back.git",
            "https://github.com/ksu-24/ksu24.back",
            "https://someone@github.com/ksu-24/ksu24.back.git",
            "git@github.com:ksu-24/ksu24.back.git",
            "ssh://git@github.com/ksu-24/ksu24.back.git",
            "ssh://git@github.com:22/ksu-24/ksu24.back/",
        ] {
            assert_eq!(parse_remote(url), id("ksu-24", "ksu24.back"), "{url}");
        }
        for url in [
            "https://dev.azure.com/org/project/_git/repo",
            "https://gitlab.com/a/b.git",
            "C:/sandbox/origin.git",
            "https://github.com/only-owner",
            "https://github.com/a/b c",
        ] {
            assert_eq!(parse_remote(url), None, "{url}");
        }
    }

    #[test]
    fn takes_the_repo_from_config_or_origin() {
        let sb = crate::testutil::Sandbox::new();
        let repo = sb.repo("r");
        assert_eq!(repo_of(&repo), None, "no origin");
        crate::testutil::git_ok(
            &repo,
            &["remote", "add", "origin", "git@github.com:o/r.git"],
        );
        assert_eq!(repo_of(&repo).unwrap().key(), "o/r");
        crate::testutil::git_ok(&repo, &["config", "refrail.github", "sandbox/team"]);
        assert_eq!(
            repo_of(&repo).unwrap().url(),
            "https://github.com/sandbox/team"
        );
    }
}
