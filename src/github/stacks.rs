//! Read-only GitHub native stacked pull requests (REST Stacks API).
//!
//! Optional enrichment: a repository without the stacks API, or any failing request, never
//! aborts the repository sync. Tokens, URLs and response bodies are never logged or reported.
use super::{
    ARTIFACT_API_VERSION, CoverageReport, GitHubClient, GitHubError, REST_BUDGET_RESERVE, ScalarId,
    check_status, endpoint, merge_budget, next_link, parse_json, read_bounded, rest_budget,
};
use crate::domain::RateBudgetView;
use reqwest::StatusCode;
use reqwest::header::{self, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};

/// Upper bound on optional native-stack pagination.
const MAX_STACK_PAGES: usize = 10;
const STACKS_PER_PAGE: usize = 100;
/// Longest accepted stack identifier (bytes); larger values are rejected.
const STACK_ID_LIMIT: usize = 256;

fn default_true() -> bool {
    true
}

/// One pull request of a native stack; `position` is the 1-based array order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeStackEntry {
    pub position: u32,
    pub pr_number: i64,
    pub state: String,
    pub draft: bool,
    pub head_ref: Option<String>,
    pub head_sha: Option<String>,
}

/// One native stack of a repository, with its pull requests in stack order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeStack {
    pub id: String,
    pub number: i64,
    pub trunk_ref: String,
    pub is_open: bool,
    pub entries: Vec<NativeStackEntry>,
}

/// Outcome of reading one repository's native stacks. Non-fatal failures surface as
/// [`RepoStacksFetch::Unavailable`] with a redacted coverage report so an optional source never
/// fails the whole repo sync; fatal errors (`401`, rate limits, revoked or invalid credentials)
/// return `Err` to abort the sync pass.
#[derive(Debug)]
pub enum RepoStacksFetch {
    NotModified {
        rate_budget: RateBudgetView,
    },
    Loaded {
        stacks: Vec<NativeStack>,
        etag: Option<String>,
        complete: bool,
        rate_budget: RateBudgetView,
    },
    NotFound {
        rate_budget: RateBudgetView,
    },
    Unavailable {
        rate_budget: RateBudgetView,
        report: CoverageReport,
    },
}

#[derive(Deserialize)]
struct StackBase {
    #[serde(rename = "ref")]
    base_ref: Option<String>,
}

#[derive(Deserialize)]
struct StackPrHead {
    #[serde(rename = "ref")]
    head_ref: Option<String>,
    sha: Option<String>,
}

#[derive(Deserialize)]
struct StackPr {
    number: i64,
    state: Option<String>,
    merged_at: Option<String>,
    #[serde(default)]
    draft: bool,
    head: Option<StackPrHead>,
}

/// Metadata only: unknown fields are discarded, no body is ever retained.
#[derive(Deserialize)]
struct RawStack {
    id: ScalarId,
    #[serde(default)]
    node_id: Option<String>,
    number: i64,
    #[serde(default = "default_true")]
    open: bool,
    base: StackBase,
    pull_requests: Vec<StackPr>,
}

/// Parses one page of the stacks list. A structurally invalid stack or pull request rejects the
/// whole page, so a partial page can never pass for a complete one.
pub(crate) fn parse_stacks_page(bytes: &[u8]) -> Result<Vec<NativeStack>, GitHubError> {
    let raw: Vec<RawStack> = parse_json(bytes)?;
    let mut stacks = Vec::with_capacity(raw.len());
    for stack in raw {
        let ScalarId(id) = stack.id;
        if id.is_empty() || id.len() > STACK_ID_LIMIT {
            return Err(GitHubError::Schema);
        }
        let trunk_ref = stack
            .base
            .base_ref
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .ok_or(GitHubError::Schema)?;
        let stack_id = stack
            .node_id
            .filter(|node_id| !node_id.is_empty())
            .unwrap_or_else(|| format!("stack:{id}"));
        let entries = stack
            .pull_requests
            .into_iter()
            .enumerate()
            .map(|(index, pr)| {
                // A non-null `merged_at` wins over the reported state; anything unrecognised
                // becomes `unknown` rather than an invented value.
                let state = match (pr.merged_at.is_some(), pr.state.as_deref()) {
                    (true, _) => "merged".to_owned(),
                    (false, Some(state)) => match state.to_ascii_lowercase().as_str() {
                        "open" | "closed" | "merged" => state.to_ascii_lowercase(),
                        _ => "unknown".to_owned(),
                    },
                    (false, None) => "unknown".to_owned(),
                };
                let head = pr.head;
                NativeStackEntry {
                    position: u32::try_from(index + 1).unwrap_or(u32::MAX),
                    pr_number: pr.number,
                    state,
                    draft: pr.draft,
                    head_ref: head
                        .as_ref()
                        .and_then(|h| h.head_ref.clone())
                        .filter(|r| !r.is_empty()),
                    head_sha: head
                        .as_ref()
                        .and_then(|h| h.sha.clone())
                        .filter(|s| !s.is_empty()),
                }
            })
            .collect();
        stacks.push(NativeStack {
            id: stack_id,
            number: stack.number,
            trunk_ref: trunk_ref.to_owned(),
            is_open: stack.open,
            entries,
        });
    }
    Ok(stacks)
}

impl GitHubClient {
    /// Reads the native stacks of one repository (optional REST enrichment).
    ///
    /// `budget` keeps the latest observed REST limits even when an error is returned. Any
    /// transport, schema, status or rate-limit problem becomes [`RepoStacksFetch::Unavailable`];
    /// a missing stacks API (404/410) surfaces as [`RepoStacksFetch::NotFound`], so the caller can
    /// keep the stacks it already stored instead of inventing an empty, complete result.
    #[allow(clippy::too_many_lines)]
    pub async fn fetch_repo_stacks(
        &self,
        token: &str,
        owner: &str,
        name: &str,
        etag: Option<&str>,
        budget: &mut RateBudgetView,
    ) -> Result<RepoStacksFetch, GitHubError> {
        let full_name = format!("{owner}/{name}");
        let mut report = CoverageReport::default();
        let mut stacks = Vec::new();
        let mut new_etag = None;
        let mut complete = true;
        let mut multi_page = false;

        for page in 1..=MAX_STACK_PAGES {
            // Keep enough REST requests for the rest of the repository sync.
            if page > 1
                && budget
                    .rest_remaining
                    .is_some_and(|r| r < REST_BUDGET_RESERVE)
            {
                complete = false;
                break;
            }
            let mut url = endpoint(&self.config.api_base_url, &["repos", owner, name, "stacks"])?;
            url.query_pairs_mut()
                .append_pair("per_page", &STACKS_PER_PAGE.to_string())
                .append_pair("page", &page.to_string());
            let mut version = HeaderMap::new();
            version.insert(
                "x-github-api-version",
                HeaderValue::from_static(ARTIFACT_API_VERSION),
            );
            let mut request = self.authorized(self.http.get(url), token)?.headers(version);
            if page == 1
                && let Some(tag) = etag
            {
                request = request.header(header::IF_NONE_MATCH, tag);
            }
            let response = match request.send().await {
                Ok(response) => response,
                Err(error) => {
                    report.add(
                        "Stacks",
                        Some(&full_name),
                        None,
                        None,
                        GitHubError::from(error).coverage_reason(),
                    );
                    return Ok(RepoStacksFetch::Unavailable {
                        rate_budget: budget.clone(),
                        report,
                    });
                }
            };
            let status = response.status();
            // The budget is tracked from the headers of every response, errors included.
            let headers = response.headers().clone();
            merge_budget(budget, &rest_budget(&headers));

            if page == 1 {
                if status == StatusCode::NOT_MODIFIED {
                    return Ok(RepoStacksFetch::NotModified {
                        rate_budget: budget.clone(),
                    });
                }
                // The stacks API is not enabled here: whether the repository really has no stacks
                // is the caller's decision, so no empty result is invented.
                if status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
                    return Ok(RepoStacksFetch::NotFound {
                        rate_budget: budget.clone(),
                    });
                }
            }
            if let Err(error) = check_status(status, &headers) {
                // A fatal status (auth, permissions, rate limit) must abort the sync instead of
                // hiding inside the optional-stacks report.
                if super::is_fatal(&error) {
                    return Err(error);
                }
                report.add(
                    "Stacks",
                    Some(&full_name),
                    None,
                    None,
                    error.coverage_reason(),
                );
                return Ok(RepoStacksFetch::Unavailable {
                    rate_budget: budget.clone(),
                    report,
                });
            }
            if status != StatusCode::OK {
                let error = GitHubError::Status(status.as_u16());
                report.add(
                    "Stacks",
                    Some(&full_name),
                    None,
                    None,
                    error.coverage_reason(),
                );
                return Ok(RepoStacksFetch::Unavailable {
                    rate_budget: budget.clone(),
                    report,
                });
            }
            let bytes = match read_bounded(response).await {
                Ok(bytes) => bytes,
                Err(error) => {
                    report.add(
                        "Stacks",
                        Some(&full_name),
                        None,
                        None,
                        error.coverage_reason(),
                    );
                    return Ok(RepoStacksFetch::Unavailable {
                        rate_budget: budget.clone(),
                        report,
                    });
                }
            };
            let page_stacks = match parse_stacks_page(&bytes) {
                Ok(page_stacks) => page_stacks,
                Err(error) => {
                    report.add(
                        "Stacks",
                        Some(&full_name),
                        None,
                        None,
                        error.coverage_reason(),
                    );
                    return Ok(RepoStacksFetch::Unavailable {
                        rate_budget: budget.clone(),
                        report,
                    });
                }
            };
            drop(bytes);
            if page == 1 {
                new_etag = headers
                    .get(header::ETAG)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned);
            }
            stacks.extend(page_stacks);
            let has_next = if let Ok(next) = next_link(&headers) {
                next.is_some()
            } else {
                // A malformed link hides whether further pages exist.
                complete = false;
                false
            };
            // `Loaded` reports truncation through `complete`; optional stack failures surface
            // in the pass coverage report. A short page never ends the walk: GitHub may still
            // advertise a next link, and stopping there would drop stacks.
            if page == MAX_STACK_PAGES && has_next {
                complete = false;
            }
            if !has_next {
                break;
            }
            multi_page = true;
        }
        // Cache the page-1 ETag only when the whole list was read from that single page and
        // nothing was truncated; a multi-page read must not freeze a one-page validator.
        let etag = if complete && !multi_page {
            new_etag
        } else {
            None
        };
        Ok(RepoStacksFetch::Loaded {
            stacks,
            etag,
            complete,
            rate_budget: budget.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{GitHubError, parse_stacks_page};

    #[test]
    fn parses_native_stacks_page() {
        let bytes = br#"[{
            "id": 12,
            "node_id": "LS_st_1",
            "number": 3,
            "open": true,
            "base": { "ref": "main" },
            "pull_requests": [
                { "number": 10, "state": "OPEN", "merged_at": "2026-01-01T00:00:00Z",
                  "draft": false, "head": { "ref": "feature-one", "sha": "abc123" } },
                { "number": 11, "state": "open", "merged_at": null, "draft": true,
                  "head": null },
                { "number": 12, "merged_at": null,
                  "head": { "ref": "feature-three", "sha": "def456" } }
            ]
        }]"#;
        let stacks = parse_stacks_page(bytes).expect("page");
        assert_eq!(stacks.len(), 1);
        let stack = &stacks[0];
        assert_eq!(stack.id, "LS_st_1");
        assert_eq!(stack.number, 3);
        assert_eq!(stack.trunk_ref, "main");
        assert!(stack.is_open);
        assert_eq!(stack.entries.len(), 3);
        assert_eq!(stack.entries[0].position, 1);
        assert_eq!(stack.entries[0].state, "merged");
        assert_eq!(stack.entries[0].head_ref.as_deref(), Some("feature-one"));
        assert_eq!(stack.entries[0].head_sha.as_deref(), Some("abc123"));
        assert_eq!(stack.entries[1].position, 2);
        assert_eq!(stack.entries[1].state, "open");
        assert!(stack.entries[1].draft);
        assert_eq!(stack.entries[1].head_ref, None);
        assert_eq!(stack.entries[2].position, 3);
        assert_eq!(stack.entries[2].state, "unknown");
        assert!(!stack.entries[2].draft);
    }

    #[test]
    fn falls_back_to_synthid_for_missing_node_id() {
        let bytes = br#"[{ "id": "LS_st_9", "node_id": "", "number": 1, "open": false,
            "base": { "ref": "develop" }, "pull_requests": [] }]"#;
        let stacks = parse_stacks_page(bytes).expect("page");
        assert_eq!(stacks[0].id, "stack:LS_st_9");
        assert!(!stacks[0].is_open);
        assert_eq!(stacks[0].entries, []);
    }

    #[test]
    fn open_defaults_to_true_and_empty_trunk_is_rejected() {
        let bytes =
            br#"[{ "id": 5, "number": 1, "base": { "ref": "main" }, "pull_requests": [] }]"#;
        assert!(parse_stacks_page(bytes).expect("page")[0].is_open);
        let bytes = br#"[{ "id": 5, "number": 1, "base": { "ref": "  " }, "pull_requests": [] }]"#;
        assert!(matches!(parse_stacks_page(bytes), Err(GitHubError::Schema)));
    }

    #[test]
    fn missing_pull_requests_is_a_schema_error() {
        // An omitted `pull_requests` must not pass for an empty stack.
        let bytes = br#"[{ "id": 5, "number": 1, "base": { "ref": "main" } }]"#;
        assert!(matches!(parse_stacks_page(bytes), Err(GitHubError::Schema)));
        let bytes = br#"[{ "id": 5, "number": 1, "base": { "ref": "main" },
            "pull_requests": [] }]"#;
        assert_eq!(parse_stacks_page(bytes).expect("page")[0].entries, []);
    }
}
