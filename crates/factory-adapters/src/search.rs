//! GitHub's issue search through `gh api graphql`, for the Docket (#265): every issue and PR a
//! search finds, with its repo's archived and fork flags, its labels, a PR's draft flag and head
//! branch, and when it opened and closed. Titles, bodies and authors are never asked for.

use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use factory_core::docket::{Found, FoundPull};
use factory_core::timestamp::Timestamp;
use serde_json::Value;

use crate::gh::{GhError, HOST, failed};
use crate::process;

/// How long one page of a search may take.
const TIMEOUT: Duration = Duration::from_secs(60);
/// The most pages a search reads: GitHub's search finds at most 1000.
const PAGES: usize = 10;
/// One page of a search, 100 at a time, with only what the Docket counts by.
const QUERY: &str = "query($q: String!, $after: String) { search(query: $q, type: ISSUE, \
first: 100, after: $after) { pageInfo { hasNextPage endCursor } nodes { ... on Issue { number \
createdAt closedAt labels(first: 50) { nodes { name } } repository { nameWithOwner isArchived \
isFork } } ... on PullRequest { number createdAt closedAt isDraft headRefName labels(first: 50) \
{ nodes { name } } repository { nameWithOwner isArchived isFork } } } } }";

/// What the Docket searches GitHub for.
pub trait Search: Send + Sync + 'static {
    /// Every issue and PR GitHub's issue search finds for `query`, page after page.
    fn search(&self, query: &str) -> Result<Vec<Found>, GhError>;
}

/// The search through `gh` on PATH.
#[derive(Default)]
pub struct GhSearch;

impl Search for GhSearch {
    fn search(&self, query: &str) -> Result<Vec<Found>, GhError> {
        let mut found = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..PAGES {
            let page = page(query, after.as_deref())?;
            let search = &page["data"]["search"];
            found.extend(
                search["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(found_in),
            );
            after = search["pageInfo"]["endCursor"]
                .as_str()
                .filter(|_| search["pageInfo"]["hasNextPage"] == true)
                .map(str::to_owned);
            if after.is_none() {
                break;
            }
        }
        Ok(found)
    }
}

/// One page of the search `query`, after the cursor `after`: GitHub's answer, or why not.
fn page(query: &str, after: Option<&str>) -> Result<Value, GhError> {
    let mut cmd = Command::new("gh");
    cmd.args(["api", "graphql", "--hostname", HOST])
        .arg("-f")
        .arg(format!("query={QUERY}"))
        .arg("-f")
        .arg(format!("q={query}"));
    if let Some(after) = after {
        cmd.arg("-f").arg(format!("after={after}"));
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = process::run(cmd, TIMEOUT).map_err(|e| GhError(e.to_string()))?;
    if !output.status.success() {
        return Err(failed(&output.stderr));
    }
    let answer: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| GhError(format!("GitHub's search answer is no JSON: {e}")))?;
    answered(answer)
}

/// GitHub's GraphQL answer, or the first error it gave.
fn answered(answer: Value) -> Result<Value, GhError> {
    if let Some(error) = answer["errors"]
        .as_array()
        .and_then(|errors| errors.first())
    {
        let message = error["message"]
            .as_str()
            .unwrap_or("an error with no message");
        return Err(GhError(format!("GitHub's search failed: {message}")));
    }
    if !answer["data"]["search"].is_object() {
        return Err(GhError("GitHub's search answered no search".to_owned()));
    }
    Ok(answer)
}

/// One node of a search's answer as the Docket counts it; none for a node that is no issue or
/// PR, or that lacks what it is counted by.
pub fn found_in(node: &Value) -> Option<Found> {
    let repo = &node["repository"];
    let moment = |key: &str| Timestamp::parse(node[key].as_str()?).map(Timestamp::unix_millis);
    let pull = node["headRefName"].as_str().map(|head| FoundPull {
        draft: node["isDraft"] == true,
        head: head.to_owned(),
    });
    Some(Found {
        repo: repo["nameWithOwner"].as_str()?.to_owned(),
        number: node["number"].as_u64()?,
        archived: repo["isArchived"] == true,
        fork: repo["isFork"] == true,
        pull,
        labels: node["labels"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|label| label["name"].as_str().map(str::to_owned))
            .collect(),
        created: moment("createdAt")?,
        closed: moment("closedAt"),
    })
}

/// A query and the answer a [`FakeSearch`] gives it.
pub type Answer = (String, Result<Vec<Found>, GhError>);

/// A search held in memory, for tests of code that searches: each query's answer, the same every
/// time (none for a query it does not know), and every query asked.
#[derive(Default)]
pub struct FakeSearch {
    pub answers: Mutex<Vec<Answer>>,
    pub asked: Mutex<Vec<String>>,
}

impl Search for FakeSearch {
    fn search(&self, query: &str) -> Result<Vec<Found>, GhError> {
        self.asked
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(query.to_owned());
        self.answers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .find(|(asked, _)| asked == query)
            .map_or_else(|| Ok(Vec::new()), |(_, answer)| answer.clone())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_node_reads_as_its_repo_number_labels_times_and_a_prs_head() {
        let issue = json!({
            "number": 12,
            "createdAt": "2026-12-08T01:02:03Z",
            "closedAt": null,
            "labels": {"nodes": [{"name": "ready-for-agent"}]},
            "repository": {"nameWithOwner": "CPT-Dawn/shop", "isArchived": false, "isFork": true}
        });
        let pull = json!({
            "number": 13,
            "createdAt": "2026-12-08T01:02:03Z",
            "closedAt": "2026-12-08T02:00:00Z",
            "isDraft": true,
            "headRefName": "factory/cart",
            "labels": {"nodes": []},
            "repository": {"nameWithOwner": "CPT-Dawn/shop", "isArchived": true, "isFork": false}
        });

        let issue = found_in(&issue).unwrap();
        let pull = found_in(&pull).unwrap();

        assert_eq!(
            (
                issue.number,
                issue.fork,
                issue.archived,
                issue.pull,
                issue.closed
            ),
            (12, true, false, None, None)
        );
        assert_eq!(issue.labels, ["ready-for-agent"]);
        assert_eq!(issue.created, 1_796_691_723_000);
        assert_eq!(
            pull.pull,
            Some(FoundPull {
                draft: true,
                head: "factory/cart".to_owned()
            })
        );
        assert!(pull.archived);
        assert_eq!(pull.closed, Some(1_796_695_200_000));
    }

    #[test]
    fn a_node_that_is_no_issue_or_pr_is_left_out() {
        assert_eq!(found_in(&json!({})), None);
    }

    #[test]
    fn graphql_errors_are_a_failed_search() {
        let answer = json!({"errors": [{"message": "API rate limit exceeded"}]});
        assert_eq!(
            answered(answer),
            Err(GhError(
                "GitHub's search failed: API rate limit exceeded".to_owned()
            ))
        );
    }
}
