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

/// A commit's CI as one state: what the log's check column and the board show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CiState {
    Success,
    Failure,
    Pending,
}

/// One check run or commit status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub name: String,
    pub state: CiState,
    pub url: Option<String>,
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
    /// Nothing about it can change any more (until someone re-runs a check).
    pub fn settled(&self) -> bool {
        self.state != CiState::Pending && self.checks.iter().all(|c| c.state != CiState::Pending)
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
        ... on CheckRun {{ name status conclusion detailsUrl }}
        ... on StatusContext {{ context state targetUrl }}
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
            let state = if text("status") != Some("COMPLETED") {
                CiState::Pending
            } else {
                match text("conclusion").unwrap_or("") {
                    "SUCCESS" | "NEUTRAL" | "SKIPPED" => CiState::Success,
                    _ => CiState::Failure,
                }
            };
            Some(Check {
                name: text("name")?.to_string(),
                state,
                url: text("detailsUrl").map(str::to_string),
            })
        }
        "StatusContext" => Some(Check {
            name: text("context")?.to_string(),
            state: status_state(text("state").unwrap_or("PENDING")),
            url: text("targetUrl").map(str::to_string),
        }),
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
    fn reads_check_runs_and_statuses() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let c = "c".repeat(40);
        let data = json!({ "repository": {
            "c0": { "oid": a, "committedDate": "2026-11-30T09:12:44Z", "statusCheckRollup": {
                "state": "FAILURE",
                "contexts": { "totalCount": 3, "nodes": [
                    { "__typename": "CheckRun", "name": "tests", "status": "COMPLETED", "conclusion": "FAILURE", "detailsUrl": "https://x/1" },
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
