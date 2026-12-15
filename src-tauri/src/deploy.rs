//! Deploys from refrail (phase 56): a repo's deploy targets, where each one is now, what a deploy
//! would move, and the deploy itself.
//!
//! A Woodpecker deployment runs a passed build pipeline again with the `deployment` event and a
//! target (`POST /api/repos/<id>/pipelines/<build>?event=deployment&deploy_to=<target>`). The
//! targets a repo knows are read from its deploy pipelines (a `case` on
//! `CI_PIPELINE_DEPLOY_TARGET`), from its past deployments, and from the author's own list.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::ci::{self, Outcome, RepoCi, Variable, encode, valid_variable};
use crate::git::git;
use crate::store::Store;
use crate::woodpecker::{Run, Woodpecker, parse_run};

/// The store's key for a repo's deploy settings.
pub const PREF: &str = "deploy";
/// Pages of deployments read to find where each target is (50 each).
const HISTORY_PAGES: u32 = 10;
/// Pages of passed builds searched for a commit's build.
const BUILD_PAGES: u32 = 10;
/// Commits a move lists on each side.
const LISTED: usize = 50;
/// Where Woodpecker looks for pipelines when a repo names no config path.
const DEFAULT_CONFIG: [&str; 3] = [".woodpecker", ".woodpecker.yaml", ".woodpecker.yml"];

// ---------------------------------------------------------------------------------------------
// What the pipeline files say

/// Text without a trailing `# comment` (one outside quotes, roughly: after whitespace).
fn uncommented(line: &str) -> &str {
    let mut quote = None;
    let bytes = line.as_bytes();
    for (i, c) in line.char_indices() {
        match (quote, c) {
            (None, '\'' | '"') => quote = Some(c),
            (Some(q), _) if c == q => quote = None,
            (None, '#') if i == 0 || bytes[i - 1].is_ascii_whitespace() => return &line[..i],
            _ => {}
        }
    }
    line
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// Whether a pipeline file runs on deployments: an `event` in its `when` that names
/// `deployment`, as `event: deployment`, `event: [push, deployment]` or a list under `event:`.
pub fn runs_on_deployment(text: &str) -> bool {
    let mut list_under: Option<usize> = None;
    for raw in text.lines() {
        let line = uncommented(raw);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(at) = list_under {
            if indent(line) > at && trimmed.starts_with('-') {
                if trimmed
                    .trim_start_matches('-')
                    .trim()
                    .trim_matches(['"', '\''])
                    == "deployment"
                {
                    return true;
                }
                continue;
            }
            list_under = None;
        }
        let key = trimmed.trim_start_matches('-').trim_start();
        if let Some(value) = key.strip_prefix("event:") {
            let value = value.trim();
            if value.is_empty() {
                list_under = Some(indent(line));
            } else if value
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .any(|w| w == "deployment")
            {
                return true;
            }
        }
    }
    false
}

/// A target's name as a `case` arm or a deploy dialog may give it.
fn valid_target(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// The targets named by the arms of a `case` on `CI_PIPELINE_DEPLOY_TARGET`, in order:
/// `prod)`, `prod|staging|dev)`. A `*)` arm and the arms of other, nested `case`s are left out.
pub fn case_targets(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut depth = 0usize;
    for raw in text.lines() {
        let trimmed = uncommented(raw).trim();
        let opens = trimmed.starts_with("case ") && trimmed.ends_with(" in");
        if depth == 0 {
            if opens && trimmed.contains("CI_PIPELINE_DEPLOY_TARGET") {
                depth = 1;
            }
            continue;
        }
        if opens {
            depth += 1;
            continue;
        }
        if trimmed == "esac" || trimmed.starts_with("esac ") || trimmed.starts_with("esac;") {
            depth -= 1;
            continue;
        }
        if depth != 1 {
            continue;
        }
        let Some(close) = trimmed.find(')') else {
            continue;
        };
        let pattern = trimmed[..close].trim_start_matches('(');
        if pattern.is_empty() || pattern.contains(char::is_whitespace) {
            continue;
        }
        for alt in pattern.split('|') {
            let name = alt.trim().trim_matches(['"', '\'']);
            if valid_target(name) && !found.iter().any(|f| f == name) {
                found.push(name.to_string());
            }
        }
    }
    found
}

/// A variable a deploy pipeline chooses by, and the values it knows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Choice {
    pub name: String,
    pub values: Vec<String>,
    /// The pipeline files that test it.
    pub files: Vec<String>,
}

/// The values `evaluate:` lines compare a variable with: `SITE in ["staff", "all"]`, also
/// inside `not (…)`. Values merge across lines, in the order first seen.
pub fn evaluate_choices(text: &str) -> Vec<Choice> {
    let mut out: Vec<Choice> = Vec::new();
    for raw in text.lines() {
        let line = uncommented(raw);
        let Some(at) = line.find("evaluate:") else {
            continue;
        };
        let expr = &line[at + "evaluate:".len()..];
        let mut rest = expr;
        while let Some(i) = rest.find(" in [") {
            let before = &rest[..i];
            let name: String = before
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let after = &rest[i + " in [".len()..];
            let Some(end) = after.find(']') else {
                break;
            };
            let values: Vec<String> = after[..end]
                .split(',')
                .map(|v| v.trim().trim_matches(['"', '\'']).to_string())
                .filter(|v| !v.is_empty())
                .collect();
            if valid_variable(&name) && !values.is_empty() {
                let slot = match out.iter().position(|c| c.name == name) {
                    Some(p) => &mut out[p],
                    None => {
                        out.push(Choice {
                            name: name.clone(),
                            values: Vec::new(),
                            files: Vec::new(),
                        });
                        out.last_mut().unwrap()
                    }
                };
                for v in values {
                    if !slot.values.contains(&v) {
                        slot.values.push(v);
                    }
                }
            }
            rest = &after[end..];
        }
    }
    out
}

/// What a commit's deploy pipelines say: the targets their `case` names and the variables
/// they choose by.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PipelineFacts {
    pub targets: Vec<String>,
    pub variables: Vec<Choice>,
    /// The deploy pipelines read.
    pub files: Vec<String>,
}

/// Reads the pipelines under `config` (the repo's config path on the server, a folder or a
/// file; Woodpecker's defaults when empty) at `commit`, with `git ls-tree` and `git show`.
pub fn read_pipelines(path: &Path, commit: &str, config: &str) -> Result<PipelineFacts, String> {
    let config = config.trim().trim_end_matches('/');
    let mut args: Vec<String> = vec![
        "ls-tree".into(),
        "-r".into(),
        "--name-only".into(),
        commit.into(),
        "--".into(),
    ];
    if config.is_empty() {
        args.extend(DEFAULT_CONFIG.iter().map(|c| c.to_string()));
    } else {
        args.push(config.to_string());
    }
    let listed = git(&args).cwd(path).text().map_err(|e| e.to_string())?;
    let mut facts = PipelineFacts::default();
    for file in listed
        .lines()
        .filter(|f| f.ends_with(".yml") || f.ends_with(".yaml"))
    {
        let text = git(["show", &format!("{commit}:{file}")])
            .cwd(path)
            .text()
            .map_err(|e| e.to_string())?;
        if !runs_on_deployment(&text) {
            continue;
        }
        facts.files.push(file.to_string());
        for t in case_targets(&text) {
            if !facts.targets.contains(&t) {
                facts.targets.push(t);
            }
        }
        for mut c in evaluate_choices(&text) {
            match facts.variables.iter_mut().find(|v| v.name == c.name) {
                Some(v) => {
                    for value in c.values {
                        if !v.values.contains(&value) {
                            v.values.push(value);
                        }
                    }
                    v.files.push(file.to_string());
                }
                None => {
                    c.files.push(file.to_string());
                    facts.variables.push(c);
                }
            }
        }
    }
    Ok(facts)
}

// ---------------------------------------------------------------------------------------------
// The author's settings

/// What the author set for a repo's deploys, kept in the store.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// The usual target; prod when the repo knows one and none is set.
    #[serde(default)]
    pub default: Option<String>,
    /// Targets not offered.
    #[serde(default)]
    pub hidden: Vec<String>,
    /// Targets the pipelines and the history do not name.
    #[serde(default)]
    pub added: Vec<String>,
    /// The variables last deployed with, per target.
    #[serde(default)]
    pub values: BTreeMap<String, Vec<Variable>>,
}

pub fn settings(store: &Store, id: &str) -> Settings {
    store
        .prefs(PREF)
        .ok()
        .and_then(|all| serde_json::from_str(all.get(id)?).ok())
        .unwrap_or_default()
}

pub fn save_settings(store: &Store, id: &str, settings: &Settings) -> Result<(), String> {
    let mut s = settings.clone();
    s.hidden.retain(|t| valid_target(t));
    s.added.retain(|t| valid_target(t));
    s.default = s.default.filter(|t| valid_target(t));
    let stored = if s == Settings::default() {
        store.delete_pref(id, PREF)
    } else {
        store.save_pref(
            id,
            PREF,
            &serde_json::to_string(&s).map_err(|e| e.to_string())?,
        )
    };
    stored.map_err(|e| format!("Could not store the repo's deploy settings: {e}"))
}

/// A target as the dialog offers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    pub name: String,
    /// Named by the deploy pipelines' `case`.
    pub in_pipelines: bool,
    /// Deployed to before.
    pub in_history: bool,
    /// Added by the author.
    pub added: bool,
    pub hidden: bool,
    pub default: bool,
}

/// The repo's usual target: the one set, else prod when any source names it, else the first.
pub fn default_target(pipelines: &[String], history: &[String], s: &Settings) -> Option<String> {
    let all = || pipelines.iter().chain(history).chain(&s.added);
    s.default
        .clone()
        .or_else(|| all().find(|t| *t == "prod").cloned())
        .or_else(|| all().find(|t| !s.hidden.contains(t)).cloned())
}

/// The targets of the three sources merged: the default first, then the pipelines' order, the
/// history's (newest first) and the author's own; hidden ones last.
pub fn merge(pipelines: &[String], history: &[String], s: &Settings) -> Vec<Target> {
    let default = default_target(pipelines, history, s);
    let mut names: Vec<String> = Vec::new();
    for name in default
        .iter()
        .chain(pipelines)
        .chain(history)
        .chain(&s.added)
    {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    let mut out: Vec<Target> = names
        .into_iter()
        .map(|name| Target {
            in_pipelines: pipelines.contains(&name),
            in_history: history.contains(&name),
            added: s.added.contains(&name),
            hidden: s.hidden.contains(&name),
            default: default.as_ref() == Some(&name),
            name,
        })
        .collect();
    out.sort_by_key(|t| t.hidden);
    out
}

// ---------------------------------------------------------------------------------------------
// Where each target is

/// A deployment: where it went, which commit, by whom and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Deployed {
    pub target: String,
    pub commit: String,
    pub number: u64,
    pub author: String,
    /// When it finished, or started, or was created (seconds).
    pub when: i64,
    pub status: String,
}

impl Deployed {
    fn of(r: &Run) -> Deployed {
        Deployed {
            target: r.deploy_to.clone(),
            commit: r.commit.clone(),
            number: r.number,
            author: r.author.clone(),
            when: [r.finished, r.started, r.created]
                .into_iter()
                .find(|t| *t > 0)
                .unwrap_or(0),
            status: r.status.clone(),
        }
    }
}

/// Where each target is: its newest successful deployment, and the deployments running now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Environments {
    pub deployed: Vec<Deployed>,
    pub running: Vec<Deployed>,
    /// Every target deployed to in the pages read, newest first.
    pub history: Vec<String>,
}

fn live(status: &str) -> bool {
    matches!(status, "pending" | "running" | "created" | "blocked")
}

/// Reads the repo's deployments, newest first, until every target in `known` has a successful
/// one, or for `pages` pages (ten at most). A failed deployment does not move a target.
pub fn environments(
    wp: &Woodpecker,
    ci: &RepoCi,
    known: &[String],
    pages: u32,
) -> Result<Environments, String> {
    let server = ci.server()?;
    let mut env = Environments::default();
    let mut found: HashSet<String> = HashSet::new();
    let mut seen_running: HashSet<u64> = HashSet::new();
    for page in 1..=pages.clamp(1, HISTORY_PAGES) {
        let runs = wp
            .runs(
                &server,
                ci.repo,
                &format!("page={page}&perPage={}&event=deployment", ci::PAGE),
            )
            .map_err(|e| ci::words(&e, &ci.host, Some(ci)))?;
        for r in &runs {
            if r.event != "deployment" || r.deploy_to.is_empty() {
                continue;
            }
            if !env.history.contains(&r.deploy_to) {
                env.history.push(r.deploy_to.clone());
            }
            if live(&r.status) && seen_running.insert(r.number) {
                env.running.push(Deployed::of(r));
            }
            if r.status == "success" && found.insert(r.deploy_to.clone()) {
                env.deployed.push(Deployed::of(r));
            }
        }
        let all_known = !known.is_empty() && known.iter().all(|k| found.contains(k));
        if (runs.len() as u32) < ci::PAGE || all_known {
            break;
        }
    }
    Ok(env)
}

/// The commit's newest passed build (a `push` or `manual` pipeline): the one a deployment runs
/// again. Searched among the newest passed builds.
pub fn build_of(wp: &Woodpecker, ci: &RepoCi, commit: &str) -> Result<Option<Run>, String> {
    let server = ci.server()?;
    for page in 1..=BUILD_PAGES {
        let runs = wp
            .runs(
                &server,
                ci.repo,
                &format!(
                    "page={page}&perPage={}&event=push,manual&status=success",
                    ci::PAGE
                ),
            )
            .map_err(|e| ci::words(&e, &ci.host, Some(ci)))?;
        if let Some(r) = runs.iter().find(|r| {
            r.commit.eq_ignore_ascii_case(commit)
                && r.status == "success"
                && matches!(r.event.as_str(), "push" | "manual")
        }) {
            return Ok(Some(r.clone()));
        }
        if (runs.len() as u32) < ci::PAGE {
            break;
        }
    }
    Ok(None)
}

// ---------------------------------------------------------------------------------------------
// What a deploy moves

/// A commit a move lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Line {
    pub oid: String,
    pub subject: String,
    pub author: String,
}

/// How a target would move from the commit it is at to the one deployed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Move {
    /// "same", "forward", "back", "diverged", or "unknown" (the target's commit is not here).
    pub kind: String,
    /// Commits the deploy brings that the target does not have.
    pub ahead: u32,
    /// Commits the target has that the deploy drops.
    pub behind: u32,
    pub adds: Vec<Line>,
    pub drops: Vec<Line>,
    /// origin was fetched to find the target's commit.
    pub fetched: bool,
}

fn has_commit(path: &Path, oid: &str) -> bool {
    !oid.is_empty()
        && oid.chars().all(|c| c.is_ascii_hexdigit())
        && git(["cat-file", "-e", &format!("{oid}^{{commit}}")])
            .cwd(path)
            .run()
            .is_ok()
}

fn count(path: &Path, range: &str) -> Result<u32, String> {
    git(["rev-list", "--count", range])
        .cwd(path)
        .text()
        .map_err(|e| e.to_string())?
        .trim()
        .parse()
        .map_err(|_| "git rev-list did not give a count".to_string())
}

fn lines(path: &Path, range: &str) -> Result<Vec<Line>, String> {
    let text = git([
        "log",
        "--format=%H%x1f%s%x1f%an",
        &format!("-n{LISTED}"),
        range,
        "--",
    ])
    .cwd(path)
    .text()
    .map_err(|e| e.to_string())?;
    Ok(text
        .lines()
        .filter_map(|l| {
            let mut parts = l.split('\x1f');
            Some(Line {
                oid: parts.next()?.to_string(),
                subject: parts.next().unwrap_or("").to_string(),
                author: parts.next().unwrap_or("").to_string(),
            })
        })
        .collect())
}

/// What deploying `to` moves a target at `from`. When `from` is not in the repo, `fetch` runs
/// once (the caller's `git fetch`), and the move is "unknown" if it is still missing.
pub fn movement(
    path: &Path,
    from: &str,
    to: &str,
    fetch: impl FnOnce() -> Result<(), String>,
) -> Result<Move, String> {
    let mut fetched = false;
    if !has_commit(path, from) {
        fetch()?;
        fetched = true;
    }
    if !has_commit(path, from) || !has_commit(path, to) {
        return Ok(Move {
            kind: "unknown".into(),
            ahead: 0,
            behind: 0,
            adds: Vec::new(),
            drops: Vec::new(),
            fetched,
        });
    }
    let ahead = count(path, &format!("{from}..{to}"))?;
    let behind = count(path, &format!("{to}..{from}"))?;
    let kind = match (ahead, behind) {
        (0, 0) => "same",
        (_, 0) => "forward",
        (0, _) => "back",
        _ => "diverged",
    };
    Ok(Move {
        kind: kind.into(),
        ahead,
        behind,
        adds: lines(path, &format!("{from}..{to}"))?,
        drops: lines(path, &format!("{to}..{from}"))?,
        fetched,
    })
}

// ---------------------------------------------------------------------------------------------
// The deploy

/// A deploy as the dialog asks for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Deploy {
    /// The passed build pipeline run again as the deployment.
    pub build: u64,
    /// Its commit, for the words.
    pub commit: String,
    pub target: String,
    #[serde(default)]
    pub variables: Vec<Variable>,
    /// Woodpecker's deployment task; empty for none.
    #[serde(default)]
    pub task: String,
}

/// Query names the deploy request uses for itself, so no variable may take them.
const RESERVED: [&str; 3] = ["event", "deploy_to", "deploy_task"];

impl Deploy {
    pub fn check(&self) -> Result<(), String> {
        if self.build == 0 {
            return Err(format!(
                "No passed build of {}: its image does not exist.",
                short(&self.commit)
            ));
        }
        if !valid_target(&self.target) {
            return Err(format!("{:?} is not a target name.", self.target));
        }
        if self.task.len() > 200 || self.task.chars().any(char::is_control) {
            return Err("The deployment task is not one line of text.".into());
        }
        for v in &self.variables {
            if !valid_variable(&v.name) {
                return Err(format!(
                    "{:?} is not a variable name: a letter or _, then letters, digits and _.",
                    v.name
                ));
            }
            if RESERVED.contains(&v.name.as_str()) {
                return Err(format!(
                    "{} is the deploy request's own; name the variable otherwise.",
                    v.name
                ));
            }
        }
        Ok(())
    }

    /// The variables sent: each name once, its last value, in name order.
    fn variables(&self) -> BTreeMap<&str, &str> {
        self.variables
            .iter()
            .map(|v| (v.name.as_str(), v.value.as_str()))
            .collect()
    }

    /// The request's path and query, as sent.
    pub fn path(&self, repo: u64) -> String {
        let mut q = format!(
            "/api/repos/{repo}/pipelines/{}?event=deployment&deploy_to={}",
            self.build,
            encode(&self.target)
        );
        if !self.task.trim().is_empty() {
            q.push_str(&format!("&deploy_task={}", encode(self.task.trim())));
        }
        for (name, value) in self.variables() {
            q.push_str(&format!("&{name}={}", encode(value)));
        }
        q
    }

    pub fn title(&self) -> String {
        format!("Deploy {} to {}", short(&self.commit), self.target)
    }
}

fn short(oid: &str) -> &str {
    &oid[..8.min(oid.len())]
}

/// Sends a deploy; the caller logs it to the Console with its request.
pub fn deploy(wp: &Woodpecker, ci: &RepoCi, d: &Deploy) -> Result<Outcome, String> {
    d.check()?;
    let server = ci.server()?;
    let answer = wp
        .post(&server, &d.path(ci.repo), None)
        .map_err(|e| ci::words(&e, &ci.host, Some(ci)))?;
    let started = answer.as_ref().map(parse_run).filter(|r| r.number > 0);
    Ok(match started {
        Some(r) => Outcome {
            message: format!(
                "Pipeline {} deploys {} to {}.",
                r.number,
                short(&d.commit),
                d.target
            ),
            number: Some(r.number),
        },
        None => Outcome {
            message: format!(
                "No workflow of this repo runs on a deployment to {}: Woodpecker started nothing.",
                d.target
            ),
            number: None,
        },
    })
}

/// Keeps the variables of a deploy that went out, for the next deploy to the same target.
pub fn remember(store: &Store, id: &str, d: &Deploy) -> Result<(), String> {
    let mut s = settings(store, id);
    let vars: Vec<Variable> = d
        .variables()
        .into_iter()
        .map(|(name, value)| Variable {
            name: name.into(),
            value: value.into(),
        })
        .collect();
    if vars.is_empty() {
        s.values.remove(&d.target);
    } else {
        s.values.insert(d.target.clone(), vars);
    }
    save_settings(store, id, &s)
}

// ---------------------------------------------------------------------------------------------
// What the dialog and the Log read

/// Everything the deploy dialog needs for a commit.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub commit: String,
    pub subject: String,
    pub targets: Vec<Target>,
    pub variables: Vec<Choice>,
    pub remembered: BTreeMap<String, Vec<Variable>>,
    /// The passed build to run again, if the commit has one.
    pub build: Option<Run>,
    pub environments: Environments,
    pub allow_deploy: bool,
    /// The deploy pipelines read at the commit.
    pub files: Vec<String>,
}

pub fn plan(
    store: &Store,
    wp: &Woodpecker,
    ci: &RepoCi,
    id: &str,
    path: &Path,
    commit: &str,
) -> Result<Plan, String> {
    let server = ci.server()?;
    let remote = wp
        .repo_by_id(&server, ci.repo)
        .map_err(|e| ci::words(&e, &ci.host, Some(ci)))?;
    let facts = read_pipelines(path, commit, &remote.config_file)?;
    let s = settings(store, id);
    let mut known = facts.targets.clone();
    known.extend(s.added.iter().cloned());
    let environments = environments(wp, ci, &known, HISTORY_PAGES)?;
    let subject = git(["log", "-1", "--format=%s", commit])
        .cwd(path)
        .text()
        .map(|t| t.trim().to_string())
        .unwrap_or_default();
    Ok(Plan {
        commit: commit.to_string(),
        subject,
        targets: merge(&facts.targets, &environments.history, &s),
        variables: facts.variables,
        remembered: s.values.clone(),
        build: build_of(wp, ci, commit)?,
        environments,
        allow_deploy: remote.allow_deploy,
        files: facts.files,
    })
}

/// What the Log needs to label environments: the usual target, the known ones, and where each
/// one is.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Labels {
    pub default: Option<String>,
    pub known: Vec<String>,
    pub environments: Environments,
}

/// Reads the environments for the Log. With `known` (from an earlier read) it skips the repo and
/// its pipelines and reads only the newest page, for the re-reads while a deployment runs: the
/// caller keeps what it had for the targets that page does not name.
pub fn labels(
    store: &Store,
    wp: &Woodpecker,
    ci: &RepoCi,
    id: &str,
    path: &Path,
    known: Option<Vec<String>>,
) -> Result<Labels, String> {
    let s = settings(store, id);
    let pages = if known.is_some() { 1 } else { HISTORY_PAGES };
    let known = match known {
        Some(k) => k,
        None => {
            let server = ci.server()?;
            let remote = wp
                .repo_by_id(&server, ci.repo)
                .map_err(|e| ci::words(&e, &ci.host, Some(ci)))?;
            let trunk = crate::ops::plans::trunk(path)
                .map_err(|e| e.to_string())?
                .map(|(_, oid)| oid);
            let mut k = match trunk {
                Some(oid) => read_pipelines(path, &oid, &remote.config_file)?.targets,
                None => Vec::new(),
            };
            for a in &s.added {
                if !k.contains(a) {
                    k.push(a.clone());
                }
            }
            k
        }
    };
    let environments = environments(wp, ci, &known, pages)?;
    let default = default_target(&known, &environments.history, &s);
    Ok(Labels {
        default,
        known,
        environments,
    })
}

#[cfg(test)]
mod tests;
