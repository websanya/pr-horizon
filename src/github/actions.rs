//! Read-only GitHub Actions REST calls. Runner host names are never deserialized.

use chrono::{DateTime, Utc};
use reqwest::header::{self, HeaderMap};
use reqwest::{StatusCode, Url};
use serde::Deserialize;
use zeroize::Zeroizing;

use super::{
    GitHubClient, GitHubError, check_status, empty_budget, endpoint, merge_budget, next_link,
    parse_json, read_bounded, rest_budget, sanitize_external_url, sso_partial,
};
use crate::ci_timings::{CiJobInput, CiStepRecord, normalize_runner_profile};
use crate::domain::RateBudgetView;

const MAX_JOB_PAGES: usize = 5;
const JOBS_PER_PAGE: usize = 100;
/// Most older runs read per workflow to build a duration baseline.
pub const BASELINE_RUNS_PER_WORKFLOW: usize = 5;
const HISTORY_PER_PAGE: usize = 10;
const MERGE_GROUP_PER_PAGE: usize = 20;

fn positive_id(raw: &str) -> Option<i64> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<i64>().ok().filter(|id| *id > 0)
}

/// Returns the run ID and optional job ID of an Actions URL of the expected repository.
#[must_use]
pub fn parse_actions_run_url(
    details_url: &str,
    expected_owner: &str,
    expected_repo: &str,
) -> Option<(i64, Option<i64>)> {
    if details_url
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    let prefix = details_url.get(..8)?;
    if !prefix.eq_ignore_ascii_case("https://") {
        return None;
    }
    let authority = details_url.get(8..)?.split(['/', '?', '#']).next()?;
    if authority.contains('@') {
        return None;
    }
    let url = Url::parse(details_url).ok()?;
    if url.host_str() != Some("github.com") || url.port().is_some() {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.collect();
    let (owner, repo, run, job) = match segments.as_slice() {
        [owner, repo, "actions", "runs", run] => (owner, repo, run, None),
        [owner, repo, "actions", "runs", run, "job" | "jobs", job] => {
            (owner, repo, run, Some(*job))
        }
        _ => return None,
    };
    if !owner.eq_ignore_ascii_case(expected_owner) || !repo.eq_ignore_ascii_case(expected_repo) {
        return None;
    }
    let run_id = positive_id(run)?;
    match job {
        Some(raw) => Some((run_id, Some(positive_id(raw)?))),
        None => Some((run_id, None)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionsRunMeta {
    pub run_id: i64,
    pub attempt: i64,
    pub workflow_id: Option<i64>,
    pub workflow_name: String,
    pub head_sha: String,
    pub head_branch: Option<String>,
    pub event: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub html_url: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub run_started_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum ActionsRunFetch {
    NotModified {
        rate_budget: RateBudgetView,
    },
    Loaded {
        run: ActionsRunMeta,
        etag: Option<String>,
        rate_budget: RateBudgetView,
    },
}

#[derive(Debug)]
pub enum ActionsJobsFetch {
    NotModified {
        rate_budget: RateBudgetView,
    },
    Loaded {
        jobs: Vec<CiJobInput>,
        complete: bool,
        etag: Option<String>,
        rate_budget: RateBudgetView,
    },
}

#[derive(Debug)]
pub enum ActionsHistoryFetch {
    NotModified {
        rate_budget: RateBudgetView,
    },
    Loaded {
        runs: Vec<ActionsRunMeta>,
        complete: bool,
        etag: Option<String>,
        rate_budget: RateBudgetView,
    },
}

#[derive(Deserialize)]
struct RawRun {
    id: i64,
    run_attempt: Option<i64>,
    workflow_id: Option<i64>,
    name: Option<String>,
    head_sha: String,
    head_branch: Option<String>,
    event: String,
    status: Option<String>,
    conclusion: Option<String>,
    html_url: Option<String>,
    created_at: Option<DateTime<Utc>>,
    run_started_at: Option<DateTime<Utc>>,
    updated_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct RawRuns {
    workflow_runs: Vec<RawRun>,
}

#[derive(Deserialize)]
struct RawJobs {
    total_count: Option<usize>,
    jobs: Vec<RawJob>,
}

#[derive(Deserialize)]
struct RawJob {
    id: i64,
    name: String,
    status: String,
    conclusion: Option<String>,
    html_url: Option<String>,
    created_at: Option<DateTime<Utc>>,
    started_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    steps: Vec<RawStep>,
}

#[derive(Deserialize)]
struct RawStep {
    name: String,
    number: i64,
    status: String,
    conclusion: Option<String>,
    started_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
}

fn lowercase(value: Option<&str>) -> Option<String> {
    value.map(str::to_ascii_lowercase)
}

fn map_run(raw: RawRun) -> ActionsRunMeta {
    ActionsRunMeta {
        run_id: raw.id,
        attempt: raw.run_attempt.unwrap_or(1),
        workflow_id: raw.workflow_id,
        workflow_name: raw.name.unwrap_or_else(|| "workflow".to_owned()),
        head_sha: raw.head_sha,
        head_branch: raw.head_branch,
        event: raw.event,
        status: lowercase(raw.status.as_deref()).unwrap_or_else(|| "unknown".to_owned()),
        conclusion: lowercase(raw.conclusion.as_deref()),
        html_url: sanitize_external_url(raw.html_url.as_deref()),
        created_at: raw.created_at,
        run_started_at: raw.run_started_at,
        updated_at: raw.updated_at,
    }
}

fn map_step(raw: RawStep) -> CiStepRecord {
    CiStepRecord {
        name: raw.name,
        number: raw.number,
        status: raw.status.to_ascii_lowercase(),
        conclusion: lowercase(raw.conclusion.as_deref()),
        started_at: raw.started_at,
        completed_at: raw.completed_at,
    }
}

fn map_job(raw: RawJob, run: &ActionsRunMeta, observed_at: DateTime<Utc>) -> CiJobInput {
    let status = raw.status.to_ascii_lowercase();
    // GitHub sometimes reports a start time for jobs that have not started.
    let pending = matches!(
        status.as_str(),
        "queued" | "waiting" | "requested" | "pending"
    );
    CiJobInput {
        job_id: raw.id,
        workflow_id: run.workflow_id,
        event: run.event.clone(),
        name: raw.name,
        status,
        conclusion: lowercase(raw.conclusion.as_deref()),
        runner_profile: normalize_runner_profile(&raw.labels),
        html_url: sanitize_external_url(raw.html_url.as_deref()),
        created_at: raw.created_at,
        queued_at: None,
        first_observed_at: observed_at,
        started_at: raw.started_at.filter(|_| !pending),
        completed_at: raw.completed_at,
        steps: raw.steps.into_iter().map(map_step).collect(),
    }
}

fn valid_run_identity(raw: &RawRun) -> bool {
    raw.run_attempt.is_some_and(|attempt| attempt >= 1)
        && (7..=64).contains(&raw.head_sha.len())
        && raw.head_sha.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_history_run(raw: &RawRun) -> bool {
    raw.status.as_deref() == Some("completed") && valid_run_identity(raw)
}

/// Unlike history runs, merge queue runs are kept while still in progress.
fn valid_merge_group_run(raw: &RawRun, branch_prefix: &str) -> bool {
    raw.id > 0
        && valid_run_identity(raw)
        && raw
            .head_branch
            .as_deref()
            .is_some_and(|branch| branch.starts_with(branch_prefix))
}

fn etag_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

enum ActionsReply {
    NotModified,
    Body {
        headers: HeaderMap,
        bytes: Zeroizing<Vec<u8>>,
    },
}

impl GitHubClient {
    async fn actions_get(
        &self,
        token: &str,
        url: Url,
        etag: Option<&str>,
        budget: &mut RateBudgetView,
    ) -> Result<ActionsReply, GitHubError> {
        let mut request = self.authorized(self.http.get(url), token)?;
        if let Some(tag) = etag {
            request = request.header(header::IF_NONE_MATCH, tag);
        }
        let response = request.send().await?;
        let status = response.status();
        let headers = response.headers().clone();
        merge_budget(budget, &rest_budget(&headers));
        if etag.is_some() && status == StatusCode::NOT_MODIFIED {
            return Ok(ActionsReply::NotModified);
        }
        check_status(status, &headers)?;
        if status != StatusCode::OK {
            return Err(GitHubError::Status(status.as_u16()));
        }
        let bytes = read_bounded(response).await?;
        Ok(ActionsReply::Body { headers, bytes })
    }

    pub async fn fetch_workflow_run(
        &self,
        token: &str,
        owner: &str,
        repo: &str,
        run_id: i64,
        etag: Option<&str>,
    ) -> Result<ActionsRunFetch, GitHubError> {
        let id = run_id.to_string();
        let url = endpoint(
            &self.config.api_base_url,
            &["repos", owner, repo, "actions", "runs", &id],
        )?;
        let mut rate_budget = empty_budget();
        match self.actions_get(token, url, etag, &mut rate_budget).await? {
            ActionsReply::NotModified => Ok(ActionsRunFetch::NotModified { rate_budget }),
            ActionsReply::Body { headers, bytes } => {
                if sso_partial(&headers) {
                    return Err(GitHubError::Forbidden);
                }
                let run = map_run(parse_json(&bytes)?);
                if run.run_id != run_id || run.attempt < 1 {
                    return Err(GitHubError::Schema);
                }
                Ok(ActionsRunFetch::Loaded {
                    run,
                    etag: etag_of(&headers),
                    rate_budget,
                })
            }
        }
    }

    /// Stops after the first page once the REST budget falls below `rest_reserve`.
    #[allow(clippy::too_many_arguments)]
    pub async fn fetch_workflow_attempt_jobs(
        &self,
        token: &str,
        owner: &str,
        repo: &str,
        run: &ActionsRunMeta,
        attempt: i64,
        etag: Option<&str>,
        observed_at: DateTime<Utc>,
        rest_reserve: Option<i64>,
    ) -> Result<ActionsJobsFetch, GitHubError> {
        let (id, attempt) = (run.run_id.to_string(), attempt.to_string());
        let mut url = endpoint(
            &self.config.api_base_url,
            &[
                "repos", owner, repo, "actions", "runs", &id, "attempts", &attempt, "jobs",
            ],
        )?;
        url.query_pairs_mut()
            .append_pair("per_page", &JOBS_PER_PAGE.to_string());
        let origin = url.origin();
        let mut next = Some(url);
        let mut rate_budget = empty_budget();
        let mut jobs = Vec::new();
        let mut new_etag = None;
        let mut complete = true;
        let mut total = None;
        let mut pages = 0;
        while let Some(url) = next.take() {
            let low_budget = rest_reserve.is_some_and(|reserve| {
                rate_budget
                    .rest_remaining
                    .is_some_and(|remaining| remaining < reserve)
            });
            if pages >= MAX_JOB_PAGES || (pages > 0 && low_budget) {
                complete = false;
                break;
            }
            let tag = etag.filter(|_| pages == 0);
            let reply = self.actions_get(token, url, tag, &mut rate_budget).await?;
            let ActionsReply::Body { headers, bytes } = reply else {
                return Ok(ActionsJobsFetch::NotModified { rate_budget });
            };
            complete &= !sso_partial(&headers);
            let page: RawJobs = parse_json(&bytes)?;
            total = page.total_count.or(total);
            jobs.extend(
                page.jobs
                    .into_iter()
                    .map(|raw| map_job(raw, run, observed_at)),
            );
            if pages == 0 {
                new_etag = etag_of(&headers);
            }
            pages += 1;
            match next_link(&headers) {
                Ok(Some(link)) => {
                    let link = Url::parse(&link).map_err(|_| GitHubError::BadUrl)?;
                    if link.origin() != origin {
                        return Err(GitHubError::ForeignLink);
                    }
                    next = Some(link);
                }
                Ok(None) => {}
                Err(()) => complete = false,
            }
        }
        complete &= total.is_none_or(|total| jobs.len() >= total);
        Ok(ActionsJobsFetch::Loaded {
            jobs,
            complete,
            etag: new_etag.filter(|_| complete && pages == 1),
            rate_budget,
        })
    }

    pub async fn fetch_completed_workflow_runs(
        &self,
        token: &str,
        owner: &str,
        repo: &str,
        workflow_id: i64,
        event: &str,
        etag: Option<&str>,
    ) -> Result<ActionsHistoryFetch, GitHubError> {
        let id = workflow_id.to_string();
        let mut url = endpoint(
            &self.config.api_base_url,
            &["repos", owner, repo, "actions", "workflows", &id, "runs"],
        )?;
        url.query_pairs_mut()
            .append_pair("status", "completed")
            .append_pair("event", event)
            .append_pair("per_page", &HISTORY_PER_PAGE.to_string());
        let mut rate_budget = empty_budget();
        let reply = self.actions_get(token, url, etag, &mut rate_budget).await?;
        let ActionsReply::Body { headers, bytes } = reply else {
            return Ok(ActionsHistoryFetch::NotModified { rate_budget });
        };
        let page: RawRuns = parse_json(&bytes)?;
        let complete = !sso_partial(&headers) && matches!(next_link(&headers), Ok(None));
        let runs = page
            .workflow_runs
            .into_iter()
            .filter(valid_history_run)
            .map(map_run)
            .collect();
        Ok(ActionsHistoryFetch::Loaded {
            runs,
            complete,
            etag: etag_of(&headers).filter(|_| complete),
            rate_budget,
        })
    }

    /// Merge queue runs of one pull request among the newest `merge_group` runs.
    pub async fn fetch_merge_group_runs(
        &self,
        token: &str,
        owner: &str,
        repo: &str,
        base_ref: &str,
        pr_number: i64,
        etag: Option<&str>,
    ) -> Result<ActionsHistoryFetch, GitHubError> {
        let mut url = endpoint(
            &self.config.api_base_url,
            &["repos", owner, repo, "actions", "runs"],
        )?;
        url.query_pairs_mut()
            .append_pair("event", "merge_group")
            .append_pair("per_page", &MERGE_GROUP_PER_PAGE.to_string());
        let mut rate_budget = empty_budget();
        let reply = self.actions_get(token, url, etag, &mut rate_budget).await?;
        let ActionsReply::Body { headers, bytes } = reply else {
            return Ok(ActionsHistoryFetch::NotModified { rate_budget });
        };
        let page: RawRuns = parse_json(&bytes)?;
        let complete = !sso_partial(&headers) && matches!(next_link(&headers), Ok(None));
        let prefix = format!("gh-readonly-queue/{base_ref}/pr-{pr_number}-");
        let runs = page
            .workflow_runs
            .into_iter()
            .filter(|raw| valid_merge_group_run(raw, &prefix))
            .map(map_run)
            .collect();
        Ok(ActionsHistoryFetch::Loaded {
            runs,
            complete,
            etag: etag_of(&headers).filter(|_| complete),
            rate_budget,
        })
    }
}
