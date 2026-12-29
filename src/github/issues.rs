use super::{
    CoverageReport, DateTime, GitHubClient, GitHubError, HashSet, MAX_OPEN_PAGES, NODE_CHUNK,
    RateBudgetView, RepoNode, Utc, Value, empty_budget, error_node_index, graphql_budget_low, json,
    merge_budget, repo_input,
};
use crate::issues::{IssueComment, IssueInput, IssueRecord};

const ISSUE_FIELDS: &str = "fragment IssueFields on Issue { id number title state stateReason author { login ... on User { id } } body createdAt updatedAt closedAt locked repository { id name nameWithOwner visibility isArchived isFork owner { __typename login } } labels(first: 100) { nodes { name } pageInfo { hasNextPage } } assignees(first: 100) { nodes { login } pageInfo { hasNextPage } } milestone { title } comments(last: 30) { totalCount nodes { id author { login } body createdAt } } }";
const REPO_QUERY: &str = "query($owner: String!, $name: String!, $states: [IssueState!], $cursor: String, $first: Int!) { repository(owner: $owner, name: $name) { id issues(first: $first, states: $states, orderBy: {field: UPDATED_AT, direction: DESC}, after: $cursor) { totalCount pageInfo { hasNextPage endCursor } nodes { ...IssueFields } } } rateLimit { cost remaining limit resetAt } } ";
const USER_QUERY: &str = "query($states: [IssueState!], $cursor: String, $first: Int!) { viewer { issues(first: $first, states: $states, orderBy: {field: UPDATED_AT, direction: DESC}, after: $cursor) { totalCount pageInfo { hasNextPage endCursor } nodes { ...IssueFields } } } rateLimit { cost remaining limit resetAt } } ";
const NODES_QUERY: &str = "query($ids: [ID!]!) { nodes(ids: $ids) { ... on Issue { ...IssueFields } } rateLimit { cost remaining limit resetAt } } ";

pub(crate) struct IssueSyncResult {
    pub items: Vec<IssueInput>,
    pub removed: Vec<String>,
    pub hidden: Vec<String>,
    pub report: CoverageReport,
    pub rate_budget: RateBudgetView,
}

fn map_issue(node: &Value, viewer: &str) -> Option<IssueInput> {
    let repo: RepoNode = serde_json::from_value(node.get("repository")?.clone()).ok()?;
    let text = |key: &str| node.get(key)?.as_str().map(str::to_owned);
    let date = |key: &str| {
        DateTime::parse_from_rfc3339(node.get(key)?.as_str()?)
            .ok()
            .map(|d| d.with_timezone(&Utc))
    };
    let list = |key: &str, field: &str| -> Option<Vec<String>> {
        let conn = node.get(key)?;
        if conn.pointer("/pageInfo/hasNextPage")?.as_bool()? {
            return None;
        }
        conn.get("nodes")?
            .as_array()?
            .iter()
            .map(|v| v.get(field)?.as_str().map(str::to_owned))
            .collect()
    };
    let comments = node
        .pointer("/comments/nodes")?
        .as_array()?
        .iter()
        .map(|v| {
            Some(IssueComment {
                id: v.get("id")?.as_str()?.to_owned(),
                author: v
                    .pointer("/author/login")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                text: v.get("body")?.as_str()?.to_owned(),
                created_at: DateTime::parse_from_rfc3339(v.get("createdAt")?.as_str()?)
                    .ok()?
                    .with_timezone(&Utc),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let state = text("state")?.to_ascii_lowercase();
    if state != "open" && state != "closed" {
        return None;
    }
    let author = node
        .pointer("/author/login")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let issue = IssueRecord {
        id: text("id")?,
        number: node.get("number")?.as_i64()?,
        title: text("title")?,
        state,
        reason: node
            .get("stateReason")
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase),
        authored: node.pointer("/author/id").and_then(Value::as_str) == Some(viewer),
        author,
        labels: list("labels", "name")?,
        assignees: list("assignees", "login")?,
        milestone: node
            .pointer("/milestone/title")
            .and_then(Value::as_str)
            .map(str::to_owned),
        created_at: date("createdAt")?,
        updated_at: date("updatedAt")?,
        closed_at: date("closedAt"),
        comments_count: node.pointer("/comments/totalCount")?.as_i64()?,
        description: text("body")?,
        comments,
        locked: node.get("locked")?.as_bool()?,
    };
    if node.get("closedAt")?.is_string() && issue.closed_at.is_none()
        || issue.comments_count.min(30) != i64::try_from(issue.comments.len()).ok()?
    {
        return None;
    }
    let mut repo = repo_input(&repo);
    "GraphQL: issue".clone_into(&mut repo.permission_evidence);
    let item = IssueInput { repo, issue };
    item.validate().ok().map(|()| item)
}

impl GitHubClient {
    #[allow(clippy::too_many_lines)]
    pub(crate) async fn scan_issues(
        &self,
        token: &str,
        viewer: &str,
        repo: Option<(&str, &str, &str)>,
        include_history: bool,
    ) -> Result<IssueSyncResult, GitHubError> {
        let mut result = IssueSyncResult {
            items: Vec::new(),
            removed: Vec::new(),
            hidden: Vec::new(),
            report: CoverageReport::default(),
            rate_budget: empty_budget(),
        };
        let stage = if repo.is_some() {
            "Repository issues"
        } else {
            "My Issues"
        };
        let name = repo.map(|(_, owner, name)| format!("{owner}/{name}"));
        let query = format!(
            "{}{}",
            if repo.is_some() {
                REPO_QUERY
            } else {
                USER_QUERY
            },
            ISSUE_FIELDS
        );
        for state in ["OPEN", "CLOSED"] {
            if state == "CLOSED" && !include_history {
                continue;
            }
            let mut cursor: Option<String> = None;
            let mut cursors = HashSet::new();
            let mut size = 0;
            let mut expected = None;
            let mut received = HashSet::new();
            for page in 0..MAX_OPEN_PAGES {
                if graphql_budget_low(&result.rate_budget) {
                    result.report.add(
                        stage,
                        name.as_deref(),
                        None,
                        None,
                        "GraphQL budget reserve reached.",
                    );
                    break;
                }
                let mut variables = json!({"states": [state], "cursor": cursor});
                if let Some((_, owner, name)) = repo {
                    variables["owner"] = json!(owner);
                    variables["name"] = json!(name);
                }
                let request = self.graphql_page(token, &query, &mut variables, &mut size);
                let reply = match if state == "CLOSED" {
                    crate::sync::schedule::history(request).await
                } else {
                    request.await
                } {
                    Ok(reply) => reply,
                    Err(error) if super::is_fatal(&error) => return Err(error),
                    Err(error) => {
                        result.report.add(
                            stage,
                            name.as_deref(),
                            None,
                            None,
                            error.coverage_reason(),
                        );
                        break;
                    }
                };
                merge_budget(&mut result.rate_budget, &reply.budget);
                if !reply.errors.is_empty() {
                    reply.record_errors(&mut result.report, stage, name.as_deref());
                    break;
                }
                if let Some((id, _, _)) = repo
                    && reply.data.pointer("/repository/id").and_then(Value::as_str) != Some(id)
                {
                    result.report.add(
                        stage,
                        name.as_deref(),
                        None,
                        None,
                        "GitHub returned an unexpected repository.",
                    );
                    break;
                }
                let connection = reply.data.pointer(if repo.is_some() {
                    "/repository/issues"
                } else {
                    "/viewer/issues"
                });
                let Some(connection) = connection else {
                    result.report.add(
                        stage,
                        name.as_deref(),
                        None,
                        None,
                        "Missing issue connection.",
                    );
                    break;
                };
                let Some(nodes) = connection.get("nodes").and_then(Value::as_array) else {
                    result
                        .report
                        .add(stage, name.as_deref(), None, None, "Missing issue list.");
                    break;
                };
                let total = connection.get("totalCount").and_then(Value::as_u64);
                if page == 0 {
                    expected = total;
                }
                if total.is_none() || total != expected {
                    result.report.add(
                        stage,
                        name.as_deref(),
                        None,
                        Some("totalCount"),
                        "Issue count is unavailable or changed during pagination.",
                    );
                }
                for node in nodes {
                    if !node
                        .get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| received.insert(id.to_owned()))
                    {
                        result.report.add(
                            stage,
                            name.as_deref(),
                            None,
                            Some("id"),
                            "Missing or duplicate issue ID.",
                        );
                        continue;
                    }
                    if node.get("state").and_then(Value::as_str) != Some(state) {
                        result.report.add(
                            stage,
                            name.as_deref(),
                            None,
                            Some("state"),
                            "Issue state changed during pagination.",
                        );
                        continue;
                    }
                    match map_issue(node, viewer) {
                        Some(item) if repo.is_some_and(|(id, _, _)| id != item.repo.id) => {
                            result.report.add(
                                stage,
                                name.as_deref(),
                                None,
                                None,
                                "Issue belongs to a different repository.",
                            );
                        }
                        Some(item) if repo.is_some() || item.issue.authored => {
                            result.items.push(item);
                        }
                        Some(_) => {}
                        None => result.report.add(
                            stage,
                            name.as_deref(),
                            None,
                            None,
                            "Incomplete issue data.",
                        ),
                    }
                }
                match connection
                    .pointer("/pageInfo/hasNextPage")
                    .and_then(Value::as_bool)
                {
                    Some(false) => {
                        if expected != u64::try_from(received.len()).ok() {
                            result.report.add(
                                stage,
                                name.as_deref(),
                                None,
                                Some("totalCount"),
                                "Issue count does not match the returned nodes.",
                            );
                        }
                        break;
                    }
                    Some(true) => {
                        let next = connection
                            .pointer("/pageInfo/endCursor")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty());
                        if let Some(next) = next.filter(|s| cursors.insert((*s).to_owned()))
                            && page + 1 < MAX_OPEN_PAGES
                        {
                            cursor = Some(next.to_owned());
                        } else {
                            result.report.add(
                                stage,
                                name.as_deref(),
                                None,
                                None,
                                "Issue pagination is incomplete.",
                            );
                            break;
                        }
                    }
                    None => {
                        result.report.add(
                            stage,
                            name.as_deref(),
                            None,
                            None,
                            "Missing issue page information.",
                        );
                        break;
                    }
                }
            }
        }
        Ok(result)
    }

    pub(crate) async fn reconcile_issues(
        &self,
        token: &str,
        viewer: &str,
        ids: &[String],
    ) -> Result<IssueSyncResult, GitHubError> {
        let mut result = IssueSyncResult {
            items: Vec::new(),
            removed: Vec::new(),
            hidden: Vec::new(),
            report: CoverageReport::default(),
            rate_budget: empty_budget(),
        };
        let query = format!("{NODES_QUERY}{ISSUE_FIELDS}");
        debug_assert!(ids.len() <= NODE_CHUNK);
        let reply = self.graphql(token, &query, &json!({"ids": ids})).await?;
        merge_budget(&mut result.rate_budget, &reply.budget);
        let Some(nodes) = reply
            .data
            .get("nodes")
            .and_then(Value::as_array)
            .filter(|nodes| nodes.len() == ids.len())
        else {
            result.report.add(
                "Issue reconciliation",
                None,
                None,
                None,
                "Missing issue nodes.",
            );
            return Ok(result);
        };
        let unambiguous = reply.errors.iter().all(|e| {
            matches!(e.kind.as_deref(), Some("NOT_FOUND" | "FORBIDDEN"))
                && error_node_index(e).is_some_and(|i| nodes.get(i).is_some_and(Value::is_null))
        });
        for (index, (id, node)) in ids.iter().zip(nodes).enumerate() {
            if node.is_null() {
                let not_found = reply.errors.iter().any(|e| {
                    e.kind.as_deref() == Some("NOT_FOUND") && error_node_index(e) == Some(index)
                });
                let forbidden = reply.errors.iter().any(|e| {
                    e.kind.as_deref() == Some("FORBIDDEN") && error_node_index(e) == Some(index)
                });
                if forbidden || (not_found && !unambiguous) {
                    result.hidden.push(id.clone());
                }
                if unambiguous && not_found && !forbidden {
                    result.removed.push(id.clone());
                } else {
                    result.report.add(
                        "Issue reconciliation",
                        None,
                        None,
                        None,
                        "Issue is inaccessible or its removal is unconfirmed.",
                    );
                }
            } else if reply.errors.iter().all(|e| {
                e.path.as_ref().is_some_and(|path| {
                    path.first().and_then(Value::as_str) == Some("nodes")
                        && path.get(1).and_then(Value::as_u64).is_some_and(|i| {
                            usize::try_from(i).is_ok_and(|j| j != index && j < nodes.len())
                        })
                })
            }) {
                match map_issue(node, viewer) {
                    Some(item) if item.issue.id == *id => result.items.push(item),
                    _ => result.report.add(
                        "Issue reconciliation",
                        None,
                        None,
                        None,
                        "Incomplete or unexpected issue node.",
                    ),
                }
            } else {
                result.report.add(
                    "Issue reconciliation",
                    None,
                    None,
                    None,
                    "GitHub returned a partial response.",
                );
            }
        }
        Ok(result)
    }
}
