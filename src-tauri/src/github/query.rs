//! The GraphQL refrail sends to GitHub and how it reads the answers. Pure functions, so the
//! parsing is tested on canned answers.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Commits asked about per query.
pub const CHECKS_PER_QUERY: usize = 50;
/// Checks listed per commit.
const CONTEXTS: u32 = 50;

pub const VIEWER: &str = "query { viewer { login } }";

pub const PULL_REQUESTS: &str = "query($owner: String!, $name: String!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequests(states: OPEN, first: 100, after: $cursor, orderBy: {field: UPDATED_AT, direction: DESC}) {
      nodes {
        number title url isDraft reviewDecision isCrossRepository
        headRefName headRefOid baseRefName
        author { login }
      }
      pageInfo { hasNextPage endCursor }
    }
  }
}";

/// A pull request's review threads, 100 a page, each with its first 50 comments.
pub const REVIEW_THREADS: &str =
    "query($owner: String!, $name: String!, $number: Int!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      headRefOid
      reviewThreads(first: 100, after: $cursor) {
        nodes {
          path line startLine originalLine originalStartLine diffSide isResolved isOutdated
          comments(first: 50) {
            totalCount
            nodes { author { login } body createdAt url }
          }
        }
        pageInfo { hasNextPage endCursor }
      }
    }
  }
}";

/// A commit's CI as one state: what the log's check column and the board show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CiState {
    Success,
    Failure,
    Pending,
    /// Not started until someone approves it: a Woodpecker pipeline "pending approval", a
    /// GitHub Actions run waiting for its reviewers or for a maintainer's approval.
    Waiting,
}

/// One check run or commit status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub name: String,
    pub state: CiState,
    pub url: Option<String>,
    /// A check run's id (`databaseId`): a GitHub Actions job's id, for its log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    /// When a commit status took its state, seconds since the epoch: how long one has waited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
}

/// A commit's checks, rolled up as GitHub rolls them up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ci {
    pub state: CiState,
    pub checks: Vec<Check>,
    /// All the checks, when there are more than were listed.
    pub total: u32,
}

impl Ci {
    /// Nothing about it can change any more (until someone re-runs a check). A check waiting
    /// for approval is not settled: once approved, it runs.
    pub fn settled(&self) -> bool {
        let open = |s: CiState| matches!(s, CiState::Pending | CiState::Waiting);
        !open(self.state) && self.checks.iter().all(|c| !open(c.state))
    }

    /// Works the state out again after one of the checks changed: failed, else running, else
    /// waiting, else passed. With checks that were not listed only a failure is certain, so
    /// anything else keeps the state.
    pub fn roll_up(&mut self) {
        let state = [CiState::Failure, CiState::Pending, CiState::Waiting]
            .into_iter()
            .find(|s| self.checks.iter().any(|c| c.state == *s))
            .unwrap_or(CiState::Success);
        if state == CiState::Failure || self.checks.len() as u32 >= self.total {
            self.state = state;
        }
    }

    /// The names of the checks in `state`.
    pub fn named(&self, state: CiState) -> Vec<&str> {
        self.checks
            .iter()
            .filter(|c| c.state == state)
            .map(|c| c.name.as_str())
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub number: u32,
    pub title: String,
    pub url: String,
    pub draft: bool,
    /// APPROVED, CHANGES_REQUESTED or REVIEW_REQUIRED, when reviews are required.
    pub review: Option<String>,
    /// The branch it merges, and that branch's tip.
    pub head: String,
    pub head_oid: String,
    pub base: String,
    pub author: Option<String>,
}

/// A pull request's review thread: comments on a line, or a range of lines, of one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewThread {
    pub path: String,
    /// "left": the base's lines (a removed one), "right": the head's.
    pub side: &'static str,
    /// Its line in the pull request's diff now, and the first one of a range; None once the
    /// lines changed under it (outdated).
    pub line: Option<u32>,
    pub start_line: Option<u32>,
    /// Where it was written, in the diff of that time.
    pub original_line: Option<u32>,
    pub original_start_line: Option<u32>,
    pub resolved: bool,
    pub outdated: bool,
    pub comments: Vec<ReviewComment>,
    /// All its comments, when there are more than were read.
    pub total: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewComment {
    pub author: Option<String>,
    /// As written (Markdown), for showing as plain text.
    pub body: String,
    /// Seconds since the epoch.
    pub created: i64,
    pub url: String,
}

/// What GitHub answered about one commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitCi {
    pub oid: String,
    /// When it was committed, seconds since the epoch (0 when unknown).
    pub committed: i64,
    pub ci: Option<Ci>,
}

/// The query for these commits' checks. Each id must be a full hex commit id: they are written
/// into the query text, so anything else is left out.
pub fn checks_query(oids: &[String]) -> String {
    let mut q = String::from(
        "query($owner: String!, $name: String!) {\n  repository(owner: $owner, name: $name) {\n",
    );
    for (i, oid) in oids.iter().enumerate() {
        if is_oid(oid) {
            q.push_str(&format!("    c{i}: object(oid: \"{oid}\") {{ ...C }}\n"));
        }
    }
    q.push_str(&format!(
        "  }}\n}}\nfragment C on Commit {{
  oid committedDate
  statusCheckRollup {{
    state
    contexts(first: {CONTEXTS}) {{
      totalCount
      nodes {{
        __typename
        ... on CheckRun {{ name status conclusion detailsUrl databaseId }}
        ... on StatusContext {{ context state targetUrl description createdAt }}
      }}
    }}
  }}
}}"
    ));
    q
}

pub fn is_oid(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn variables(owner: &str, name: &str) -> Value {
    json!({ "owner": owner, "name": name })
}

/// The commits of a [`checks_query`] answer (`data`), in no particular order. A commit GitHub
/// does not know is left out.
pub fn parse_checks(data: &Value) -> Vec<CommitCi> {
    let Some(repo) = data.get("repository").and_then(Value::as_object) else {
        return Vec::new();
    };
    repo.values()
        .filter_map(|commit| {
            let oid = commit.get("oid")?.as_str()?.to_string();
            let committed = commit
                .get("committedDate")
                .and_then(Value::as_str)
                .and_then(parse_time)
                .unwrap_or(0);
            let ci = commit
                .get("statusCheckRollup")
                .filter(|r| !r.is_null())
                .map(parse_rollup);
            Some(CommitCi { oid, committed, ci })
        })
        .collect()
}

fn parse_rollup(rollup: &Value) -> Ci {
    let state = rollup
        .get("state")
        .and_then(Value::as_str)
        .map_or(CiState::Pending, status_state);
    let contexts = rollup.get("contexts");
    let checks: Vec<Check> = contexts
        .and_then(|c| c.get("nodes"))
        .and_then(Value::as_array)
        .map(|nodes| nodes.iter().filter_map(parse_context).collect())
        .unwrap_or_default();
    let total = contexts
        .and_then(|c| c.get("totalCount"))
        .and_then(Value::as_u64)
        .map_or(checks.len() as u32, |n| n as u32);
    // GitHub rolls a check waiting for approval up as pending (or, for a run waiting for a
    // maintainer, as failed). When every check was read and the only ones not passed are
    // waiting, nothing runs and nothing failed: the commit waits.
    let waits = checks.iter().any(|c| c.state == CiState::Waiting);
    let open = checks
        .iter()
        .any(|c| matches!(c.state, CiState::Pending | CiState::Failure));
    let state = if state != CiState::Success && waits && !open && checks.len() as u32 == total {
        CiState::Waiting
    } else {
        state
    };
    Ci {
        state,
        checks,
        total,
    }
}

fn parse_context(node: &Value) -> Option<Check> {
    let text = |key: &str| node.get(key).and_then(Value::as_str);
    match text("__typename")? {
        "CheckRun" => {
            let state = match (text("status"), text("conclusion").unwrap_or("")) {
                // A job waiting for its environment's reviewers.
                (Some("WAITING"), _) => CiState::Waiting,
                (Some("COMPLETED"), "SUCCESS" | "NEUTRAL" | "SKIPPED") => CiState::Success,
                // A run from a first-time contributor, waiting for a maintainer's approval.
                (Some("COMPLETED"), "ACTION_REQUIRED") => CiState::Waiting,
                (Some("COMPLETED"), _) => CiState::Failure,
                _ => CiState::Pending,
            };
            Some(Check {
                name: text("name")?.to_string(),
                state,
                url: text("detailsUrl").map(str::to_string),
                id: node.get("databaseId").and_then(Value::as_u64),
                since: None,
            })
        }
        "StatusContext" => {
            let mut state = status_state(text("state").unwrap_or("PENDING"));
            // Woodpecker reports a pipeline nobody approved as pending, "Pipeline is pending
            // approval": it has not started.
            let approval =
                text("description").is_some_and(|d| d.to_ascii_lowercase().contains("approval"));
            if state == CiState::Pending && approval {
                state = CiState::Waiting;
            }
            Some(Check {
                name: text("context")?.to_string(),
                state,
                url: text("targetUrl").map(str::to_string),
                id: None,
                since: text("createdAt").and_then(parse_time),
            })
        }
        _ => None,
    }
}

/// GitHub's StatusState: SUCCESS, FAILURE, ERROR, PENDING, EXPECTED.
fn status_state(s: &str) -> CiState {
    match s {
        "SUCCESS" => CiState::Success,
        "FAILURE" | "ERROR" => CiState::Failure,
        _ => CiState::Pending,
    }
}

/// One page of open pull requests, and the cursor of the next one.
pub fn parse_pull_requests(data: &Value) -> (Vec<PullRequest>, Option<String>) {
    let prs = &data["repository"]["pullRequests"];
    let list = prs["nodes"]
        .as_array()
        .map(|nodes| {
            nodes
                .iter()
                .filter(|n| n["isCrossRepository"].as_bool() != Some(true))
                .filter_map(|n| {
                    Some(PullRequest {
                        number: n["number"].as_u64()? as u32,
                        title: n["title"].as_str()?.to_string(),
                        url: n["url"].as_str()?.to_string(),
                        draft: n["isDraft"].as_bool().unwrap_or(false),
                        review: n["reviewDecision"].as_str().map(str::to_string),
                        head: n["headRefName"].as_str()?.to_string(),
                        head_oid: n["headRefOid"].as_str()?.to_string(),
                        base: n["baseRefName"].as_str()?.to_string(),
                        author: n["author"]["login"].as_str().map(str::to_string),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let next = (prs["pageInfo"]["hasNextPage"].as_bool() == Some(true))
        .then(|| prs["pageInfo"]["endCursor"].as_str().map(str::to_string))
        .flatten();
    (list, next)
}

/// One page of a pull request's review threads: the pull request's head commit, the threads,
/// and the next page's cursor. A pull request GitHub does not know gives nothing.
pub fn parse_review_threads(data: &Value) -> (Option<String>, Vec<ReviewThread>, Option<String>) {
    let pr = &data["repository"]["pullRequest"];
    let head = pr["headRefOid"].as_str().map(str::to_string);
    let threads = &pr["reviewThreads"];
    let number = |v: &Value| v.as_u64().map(|n| n as u32);
    let list = threads["nodes"]
        .as_array()
        .map(|nodes| {
            nodes
                .iter()
                .filter_map(|n| {
                    let comments = &n["comments"];
                    let read: Vec<ReviewComment> = comments["nodes"]
                        .as_array()
                        .map(|cs| {
                            cs.iter()
                                .filter_map(|c| {
                                    Some(ReviewComment {
                                        author: c["author"]["login"].as_str().map(str::to_string),
                                        body: c["body"].as_str()?.to_string(),
                                        created: c["createdAt"]
                                            .as_str()
                                            .and_then(parse_time)
                                            .unwrap_or(0),
                                        url: c["url"].as_str().unwrap_or_default().to_string(),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    Some(ReviewThread {
                        path: n["path"].as_str()?.to_string(),
                        side: if n["diffSide"].as_str() == Some("LEFT") {
                            "left"
                        } else {
                            "right"
                        },
                        line: number(&n["line"]),
                        start_line: number(&n["startLine"]),
                        original_line: number(&n["originalLine"]),
                        original_start_line: number(&n["originalStartLine"]),
                        resolved: n["isResolved"].as_bool().unwrap_or(false),
                        outdated: n["isOutdated"].as_bool().unwrap_or(false),
                        total: comments["totalCount"]
                            .as_u64()
                            .map_or(read.len() as u32, |t| t as u32),
                        comments: read,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let next = (threads["pageInfo"]["hasNextPage"].as_bool() == Some(true))
        .then(|| {
            threads["pageInfo"]["endCursor"]
                .as_str()
                .map(str::to_string)
        })
        .flatten();
    (head, list, next)
}

/// `2026-11-30T09:12:44Z` → seconds since the epoch. GitHub writes UTC with a Z.
fn parse_time(s: &str) -> Option<i64> {
    let s = s.strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time
        .split(':')
        .map(|p| p.split('.').next()?.parse::<i64>().ok());
    let (h, min, sec) = (t.next()??, t.next()??, t.next()??);
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + min * 60 + sec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_only_full_commit_ids_into_the_query() {
        let good = "a".repeat(40);
        let q = checks_query(&[good.clone(), "HEAD\") { x }".into(), "abc".into()]);
        assert!(q.contains(&format!("c0: object(oid: \"{good}\")")));
        assert_eq!(q.matches("object(oid:").count(), 1);
    }

    #[test]
    fn a_check_waiting_for_approval_waits_and_does_not_run() {
        let oid = |c: char| c.to_string().repeat(40);
        let data = json!({ "repository": {
            // Woodpecker: the pipeline nobody approved, beside a check that passed.
            "c0": { "oid": oid('a'), "committedDate": "2026-12-03T19:53:57Z", "statusCheckRollup": {
                "state": "PENDING",
                "contexts": { "totalCount": 2, "nodes": [
                    { "__typename": "CheckRun", "name": "check", "status": "COMPLETED", "conclusion": "SUCCESS", "detailsUrl": null },
                    { "__typename": "StatusContext", "context": "ci/woodpecker/push/build", "state": "PENDING",
                      "description": "Pipeline is pending approval", "createdAt": "2026-12-03T19:53:57Z",
                      "targetUrl": "https://ci.example/repos/1/pipeline/1635/1" }
                ]}
            }},
            // A pipeline that started is running, not waiting.
            "c1": { "oid": oid('b'), "committedDate": "2026-12-03T19:53:57Z", "statusCheckRollup": {
                "state": "PENDING",
                "contexts": { "totalCount": 1, "nodes": [
                    { "__typename": "StatusContext", "context": "ci/woodpecker/push/build", "state": "PENDING",
                      "description": "Pipeline is running", "createdAt": "2026-12-03T19:53:57Z", "targetUrl": null }
                ]}
            }},
            // GitHub Actions: a job waiting for its reviewers, and one still running.
            "c2": { "oid": oid('c'), "committedDate": "2026-12-03T19:53:57Z", "statusCheckRollup": {
                "state": "PENDING",
                "contexts": { "totalCount": 2, "nodes": [
                    { "__typename": "CheckRun", "name": "deploy", "status": "WAITING", "conclusion": null, "detailsUrl": null },
                    { "__typename": "CheckRun", "name": "tests", "status": "IN_PROGRESS", "conclusion": null, "detailsUrl": null }
                ]}
            }},
            // A first-time contributor's run, waiting for a maintainer: GitHub rolls it up as failed.
            "c3": { "oid": oid('d'), "committedDate": "2026-12-03T19:53:57Z", "statusCheckRollup": {
                "state": "FAILURE",
                "contexts": { "totalCount": 1, "nodes": [
                    { "__typename": "CheckRun", "name": "ci", "status": "COMPLETED", "conclusion": "ACTION_REQUIRED", "detailsUrl": null }
                ]}
            }},
            // More checks than were read: the unread ones may be running, so pending stays.
            "c4": { "oid": oid('e'), "committedDate": "2026-12-03T19:53:57Z", "statusCheckRollup": {
                "state": "PENDING",
                "contexts": { "totalCount": 60, "nodes": [
                    { "__typename": "StatusContext", "context": "build", "state": "PENDING",
                      "description": "Pipeline is pending approval", "targetUrl": null }
                ]}
            }}
        }});
        let mut found = parse_checks(&data);
        found.sort_by(|x, y| x.oid.cmp(&y.oid));
        let ci: Vec<Ci> = found.into_iter().map(|c| c.ci.unwrap()).collect();

        assert_eq!(ci[0].state, CiState::Waiting);
        assert_eq!(ci[0].checks[1].state, CiState::Waiting);
        assert_eq!(
            ci[0].checks[1].since,
            Some(1_796_327_637),
            "when it began to wait"
        );
        assert_eq!(ci[0].checks[0].since, None);
        assert!(!ci[0].settled(), "approved, it runs");

        assert_eq!(ci[1].state, CiState::Pending);
        assert_eq!(ci[1].checks[0].state, CiState::Pending);

        assert_eq!(ci[2].state, CiState::Pending, "one job is running");
        assert_eq!(ci[2].named(CiState::Waiting), vec!["deploy"]);

        assert_eq!(ci[3].state, CiState::Waiting);
        assert_eq!(ci[3].checks[0].state, CiState::Waiting);

        assert_eq!(ci[4].state, CiState::Pending);
        assert_eq!(ci[4].checks[0].state, CiState::Waiting);
    }

    #[test]
    fn reads_check_runs_and_statuses() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let c = "c".repeat(40);
        let data = json!({ "repository": {
            "c0": { "oid": a, "committedDate": "2026-11-30T09:12:44Z", "statusCheckRollup": {
                "state": "FAILURE",
                "contexts": { "totalCount": 3, "nodes": [
                    { "__typename": "CheckRun", "name": "tests", "status": "COMPLETED", "conclusion": "FAILURE", "detailsUrl": "https://x/1", "databaseId": 4242 },
                    { "__typename": "CheckRun", "name": "lint", "status": "IN_PROGRESS", "conclusion": null, "detailsUrl": null },
                    { "__typename": "StatusContext", "context": "deploy/preview", "state": "SUCCESS", "targetUrl": "https://x/2" }
                ]}
            }},
            "c1": { "oid": b, "committedDate": "2020-01-01T00:00:00Z", "statusCheckRollup": null },
            "c2": { "oid": c, "committedDate": "2026-11-30T09:12:44Z", "statusCheckRollup": {
                "state": "SUCCESS",
                "contexts": { "totalCount": 1, "nodes": [
                    { "__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "SKIPPED", "detailsUrl": null }
                ]}
            }},
            "c3": null
        }});
        let mut found = parse_checks(&data);
        found.sort_by(|x, y| x.oid.cmp(&y.oid));
        assert_eq!(found.len(), 3, "a commit GitHub does not know is left out");
        let failing = found[0].ci.as_ref().unwrap();
        assert_eq!(failing.state, CiState::Failure);
        assert_eq!(failing.named(CiState::Failure), vec!["tests"]);
        assert_eq!(failing.named(CiState::Pending), vec!["lint"]);
        assert_eq!(failing.checks[2].url.as_deref(), Some("https://x/2"));
        assert_eq!(failing.checks[0].id, Some(4242), "a check run's id");
        assert_eq!(failing.checks[2].id, None, "a commit status has none");
        assert!(!failing.settled(), "a check is still running");
        assert_eq!(found[0].committed, 1_796_029_964);
        assert_eq!(found[1].ci, None);
        assert_eq!(found[1].committed, 1_577_836_800);
        let passing = found[2].ci.as_ref().unwrap();
        assert!(passing.settled());
        assert_eq!(
            passing.checks[0].state,
            CiState::Success,
            "skipped counts as passing"
        );
    }

    #[test]
    fn reads_review_threads_on_each_side_resolved_outdated_and_ranges() {
        let comment = |who: &str, body: &str| {
            json!({ "author": { "login": who }, "body": body, "createdAt": "2026-12-01T10:00:00Z",
                    "url": format!("https://github.com/o/r/pull/7#discussion_{who}") })
        };
        let thread = |path: &str,
                      side: &str,
                      line: Value,
                      start: Value,
                      original: u32,
                      resolved: bool,
                      outdated: bool,
                      total: u32,
                      comments: Vec<Value>| {
            json!({ "path": path, "diffSide": side, "line": line, "startLine": start,
                    "originalLine": original, "originalStartLine": start, "isResolved": resolved,
                    "isOutdated": outdated, "comments": { "totalCount": total, "nodes": comments } })
        };
        let data = json!({ "repository": { "pullRequest": {
            "headRefOid": "a".repeat(40),
            "reviewThreads": {
                "nodes": [
                    thread("marks.py", "RIGHT", json!(12), Value::Null, 12, false, false, 1, vec![comment("olga", "Why three tries?\n<b>not bold</b>")]),
                    thread("marks.py", "LEFT", json!(4), Value::Null, 4, false, false, 1, vec![comment("ivan", "This went away")]),
                    thread("rules.md", "RIGHT", json!(9), json!(6), 9, true, false, 60, vec![comment("maria", "Settled"), comment("olga", "Yes")]),
                    thread("marks.py", "RIGHT", Value::Null, Value::Null, 3, false, true, 1, vec![comment("petro", "Stale now")]),
                    json!({ "path": null })
                ],
                "pageInfo": { "hasNextPage": true, "endCursor": "Y3Vy" }
            }
        }}});
        let (head, threads, next) = parse_review_threads(&data);
        assert_eq!(head.as_deref(), Some("a".repeat(40).as_str()));
        assert_eq!(next.as_deref(), Some("Y3Vy"));
        assert_eq!(threads.len(), 4, "a thread without a path is left out");
        assert_eq!((threads[0].side, threads[0].line), ("right", Some(12)));
        assert_eq!(
            threads[0].comments[0].body,
            "Why three tries?\n<b>not bold</b>"
        );
        assert_eq!(threads[0].comments[0].author.as_deref(), Some("olga"));
        assert_eq!(threads[0].comments[0].created, 1_796_119_200);
        assert_eq!((threads[1].side, threads[1].line), ("left", Some(4)));
        assert!(threads[2].resolved);
        assert_eq!((threads[2].start_line, threads[2].line), (Some(6), Some(9)));
        assert_eq!((threads[2].comments.len(), threads[2].total), (2, 60));
        assert!(threads[3].outdated);
        assert_eq!((threads[3].line, threads[3].original_line), (None, Some(3)));
        let (head, threads, next) =
            parse_review_threads(&json!({ "repository": { "pullRequest": null } }));
        assert_eq!((head, threads.len(), next), (None, 0, None));
    }

    #[test]
    fn reads_open_pull_requests_of_this_repo() {
        let data = json!({ "repository": { "pullRequests": {
            "nodes": [
                { "number": 12, "title": "Ready", "url": "https://github.com/o/r/pull/12", "isDraft": false,
                  "reviewDecision": "APPROVED", "isCrossRepository": false, "headRefName": "feature-ready",
                  "headRefOid": "a".repeat(40), "baseRefName": "dev", "author": { "login": "olga" } },
                { "number": 13, "title": "From a fork", "url": "u", "isDraft": false, "reviewDecision": null,
                  "isCrossRepository": true, "headRefName": "feature-ready", "headRefOid": "b".repeat(40),
                  "baseRefName": "dev", "author": null }
            ],
            "pageInfo": { "hasNextPage": true, "endCursor": "Y3Vyc29y" }
        }}});
        let (prs, next) = parse_pull_requests(&data);
        assert_eq!(
            prs.len(),
            1,
            "a fork's branch of the same name is not this branch"
        );
        assert_eq!(prs[0].number, 12);
        assert_eq!(prs[0].review.as_deref(), Some("APPROVED"));
        assert_eq!(prs[0].author.as_deref(), Some("olga"));
        assert_eq!(next.as_deref(), Some("Y3Vyc29y"));
    }
}
