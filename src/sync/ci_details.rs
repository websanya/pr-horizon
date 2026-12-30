//! Lazy, coalesced refresh of the GitHub Actions details of one pull request.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use sqlx::Row;
use tokio::sync::Notify;
use tokio::time::Instant;
use zeroize::Zeroizing;

use super::{
    Inner, Pass, PassError, REST_BUDGET_RESERVE, SyncCoordinator, merge_budget,
    rest_reserve_reached, schedule, still_current,
};
use crate::ci_timings::{CiFetchState, CiJobInput, CiRunInput};
use crate::domain::{CoverageReport, RateBudgetView};
use crate::github::{
    ActionsHistoryFetch, ActionsJobsFetch, ActionsRunFetch, ActionsRunMeta,
    BASELINE_RUNS_PER_WORKFLOW, GitHubError, empty_budget, is_fatal, parse_actions_run_url,
};
use crate::storage;

const CI_ACTIVE_TTL_SECS: i64 = 15;
const CI_TERMINAL_TTL_SECS: i64 = 300;
const CI_RETRY_THROTTLE_SECS: i64 = 15;
const CI_FORCE_COOLDOWN_SECS: i64 = 5;
const CI_FETCH_TIMEOUT: Duration = Duration::from_secs(10);
/// Shorter than the HTTP request timeout, so the caller still gets the cached view.
const CI_PASS_DEADLINE: Duration = Duration::from_secs(12);
const CI_MAX_RUNS_PER_PR: usize = 8;
/// Run slots kept for merge queue and unfinished runs when there are any.
const CI_RESERVED_MERGE_SLOTS: usize = 2;
const CI_MAX_PRIOR_ATTEMPTS: usize = 2;
const CI_MAX_BASELINE_FETCHES: usize = 5;
const CI_FORBIDDEN_BACKOFF_SECS: i64 = 60;
const CI_MAX_ETAGS: usize = 1000;
const CI_BASELINE_COOLDOWN: Duration = Duration::from_secs(300);
const CI_MAX_BASELINE_CHECKS: usize = 512;
const CI_RETENTION_DAYS: i64 = 35;
const MIN_BASELINE_JOBS: u32 = 3;

const REASON_FORBIDDEN: &str = "forbidden";
const REASON_LIMITED: &str = "rate_limited";
const REASON_LOW_BUDGET: &str = "low_budget";
const REASON_NOT_FOUND: &str = "not_found";
const REASON_TIMEOUT: &str = "timeout";
const REASON_BUSY: &str = "busy";
const REASON_CREDENTIALS: &str = "credentials";
const REASON_PARTIAL: &str = "partial";
const REASON_NO_RUNS: &str = "no_actions_runs";
const REASON_TRUNCATED: &str = "truncated_runs";
const REASON_REQUEST_FAILED: &str = "request_failed";
const REASON_INTERNAL: &str = "internal";

struct CiTarget {
    repo_id: String,
    owner: String,
    name: String,
    head_sha: Option<String>,
    number: i64,
    base_ref: String,
    in_merge_queue: bool,
}

struct CiCheck {
    head_sha: String,
    status: String,
    details_url: Option<String>,
}

struct CiPr {
    pr_id: String,
    generation: i64,
    target: CiTarget,
    head_run_ids: Vec<i64>,
    older_run_ids: Vec<i64>,
    /// Stored runs whose latest attempt is not finished.
    unfinished_run_ids: Vec<i64>,
    /// The runs to refresh, in priority order.
    run_ids: Vec<i64>,
    truncated: bool,
    head_has_checks: bool,
}

impl CiPr {
    fn prioritize(&mut self, discovered: &[i64]) {
        let merge_ids: Vec<i64> = discovered
            .iter()
            .chain(&self.unfinished_run_ids)
            .copied()
            .collect();
        (self.run_ids, self.truncated) =
            prioritized_run_ids(&self.head_run_ids, &merge_ids, &self.older_run_ids);
    }
}

struct CiSession {
    pr: CiPr,
    pass: Pass,
    deadline: Instant,
    /// Kept only once every discovered run was stored.
    merge_etag: Option<(String, Option<String>)>,
}

#[derive(Default)]
struct CiTally {
    loaded: usize,
    partial: bool,
    low_budget: bool,
    failure: Option<CiError>,
    /// Latest stored runs, grouped by workflow and event.
    workflows: BTreeMap<(i64, String), Vec<(i64, i64)>>,
}

enum CiError {
    GitHub(GitHubError),
    Timeout,
    Cancelled,
    Internal,
}

impl From<GitHubError> for CiError {
    fn from(error: GitHubError) -> Self {
        Self::GitHub(error)
    }
}

impl From<anyhow::Error> for CiError {
    fn from(_error: anyhow::Error) -> Self {
        Self::Internal
    }
}

impl From<sqlx::Error> for CiError {
    fn from(_error: sqlx::Error) -> Self {
        Self::Internal
    }
}

impl From<PassError> for CiError {
    fn from(error: PassError) -> Self {
        match error {
            PassError::GitHub(error) => Self::GitHub(error),
            PassError::Cancelled => Self::Cancelled,
            PassError::Config(_) | PassError::Internal(_) => Self::Internal,
        }
    }
}

impl CiError {
    const fn reason(&self) -> &'static str {
        match self {
            Self::GitHub(GitHubError::Forbidden) => REASON_FORBIDDEN,
            Self::GitHub(GitHubError::RateLimited { .. }) => REASON_LIMITED,
            Self::GitHub(GitHubError::NotFound) => REASON_NOT_FOUND,
            Self::GitHub(_) => REASON_REQUEST_FAILED,
            Self::Timeout => REASON_TIMEOUT,
            Self::Cancelled | Self::Internal => REASON_INTERNAL,
        }
    }

    const fn state_without_cache(&self) -> CiFetchState {
        match self {
            Self::GitHub(
                GitHubError::Forbidden | GitHubError::NotFound | GitHubError::RateLimited { .. },
            ) => CiFetchState::Unavailable,
            _ => CiFetchState::Unknown,
        }
    }

    fn stops_pass(&self) -> bool {
        match self {
            Self::GitHub(error) => is_fatal(error),
            Self::Internal | Self::Cancelled => true,
            Self::Timeout => false,
        }
    }
}

/// Releases the per pull request flight, also on panic or cancellation.
struct FlightGuard {
    inner: Arc<Inner>,
    pr_id: String,
    notify: Arc<Notify>,
}

impl Drop for FlightGuard {
    fn drop(&mut self) {
        self.inner
            .in_flight_ci
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.pr_id);
        self.notify.notify_waiters();
    }
}

fn ci_pass(generation: i64, budget: RateBudgetView) -> Pass {
    Pass {
        started: Utc::now(),
        include_history: false,
        repo_ids: Vec::new(),
        prs_at: None,
        issues_complete: false,
        cost: schedule::Cost::default(),
        token: Zeroizing::new(String::new()),
        generation,
        mode: String::new(),
        budget,
        complete: true,
        report: CoverageReport::default(),
        processed: 0,
        total: None,
        backoff: None,
    }
}

/// The linked run IDs as `(HEAD runs, older commit runs)`, without duplicates.
fn linked_run_ids(checks: &[CiCheck], target: &CiTarget) -> (Vec<i64>, Vec<i64>) {
    let (head, older): (Vec<&CiCheck>, Vec<&CiCheck>) = checks
        .iter()
        .partition(|check| target.head_sha.as_deref() == Some(check.head_sha.as_str()));
    let mut seen = BTreeSet::new();
    let mut unique = |checks: Vec<&CiCheck>| -> Vec<i64> {
        checks
            .into_iter()
            .filter_map(|check| check.details_url.as_deref())
            .filter_map(|url| parse_actions_run_url(url, &target.owner, &target.name))
            .map(|(run_id, _)| run_id)
            .filter(|run_id| seen.insert(*run_id))
            .collect()
    };
    let head_ids = unique(head);
    let older_ids = unique(older);
    (head_ids, older_ids)
}

/// Orders the runs of one pass, and reports whether a HEAD or merge run was left out.
///
/// Leaving out runs of older commits is not a truncation.
fn prioritized_run_ids(head: &[i64], merge: &[i64], older: &[i64]) -> (Vec<i64>, bool) {
    let mut seen = BTreeSet::new();
    let head: Vec<i64> = head
        .iter()
        .copied()
        .filter(|run_id| seen.insert(*run_id))
        .collect();
    let merge: Vec<i64> = merge
        .iter()
        .copied()
        .filter(|run_id| seen.insert(*run_id))
        .collect();
    let truncated = seen.len() > CI_MAX_RUNS_PER_PR;
    let head_slots = CI_MAX_RUNS_PER_PR.saturating_sub(merge.len().min(CI_RESERVED_MERGE_SLOTS));
    let (first, rest) = head.split_at(head.len().min(head_slots));
    let mut ordered: Vec<i64> = first.iter().chain(&merge).chain(rest).copied().collect();
    ordered.extend(older.iter().copied().filter(|run_id| seen.insert(*run_id)));
    ordered.truncate(CI_MAX_RUNS_PER_PR);
    (ordered, truncated)
}

fn has_active_head_check(checks: &[CiCheck], head_sha: Option<&str>) -> bool {
    checks.iter().any(|check| {
        head_sha == Some(check.head_sha.as_str())
            && matches!(
                check.status.as_str(),
                "queued" | "waiting" | "in_progress" | "pending" | "requested"
            )
    })
}

fn within(at: Option<DateTime<Utc>>, seconds: i64) -> bool {
    at.is_some_and(|at| Utc::now() - at < TimeDelta::seconds(seconds))
}

fn run_input(run: &ActionsRunMeta, jobs_complete: bool) -> CiRunInput {
    CiRunInput {
        run_id: run.run_id,
        attempt: run.attempt,
        workflow_id: run.workflow_id,
        workflow_name: run.workflow_name.clone(),
        head_branch: run.head_branch.clone(),
        head_sha: run.head_sha.clone(),
        event: run.event.clone(),
        status: run.status.clone(),
        conclusion: run.conclusion.clone(),
        html_url: run.html_url.clone(),
        created_at: run.created_at,
        run_started_at: run.run_started_at,
        updated_at: run.updated_at,
        jobs_complete,
        fetched_at: Utc::now(),
    }
}

fn jobs_conclusion(jobs: &[CiJobInput]) -> Option<String> {
    let has = |wanted: &str| {
        jobs.iter()
            .any(|job| job.conclusion.as_deref() == Some(wanted))
    };
    let conclusion = if has("failure") || has("timed_out") {
        "failure"
    } else if has("cancelled") {
        "cancelled"
    } else if has("success") {
        "success"
    } else {
        return None;
    };
    Some(conclusion.to_owned())
}

/// The run metadata describes the latest attempt, so an older one is derived from its jobs.
/// Its queue and start times are unknown and are not invented.
fn attempt_input(
    run: &ActionsRunMeta,
    attempt: i64,
    jobs: &[CiJobInput],
    complete: bool,
) -> CiRunInput {
    let mut input = run_input(run, complete);
    if attempt != run.attempt {
        input.attempt = attempt;
        "completed".clone_into(&mut input.status);
        input.conclusion = jobs_conclusion(jobs);
        input.created_at = None;
        input.run_started_at = None;
        input.updated_at = jobs.iter().filter_map(|job| job.completed_at).max();
    }
    input
}

impl SyncCoordinator {
    /// Refreshes cached Actions details. Failures are recorded as fetch state, never returned.
    pub async fn refresh_pr_ci_details(&self, pr_id: &str, force_refresh: bool) {
        let guard = match self.claim_ci_flight(pr_id) {
            Ok(guard) => guard,
            Err(notify) => {
                self.follow_ci_flight(pr_id, &notify).await;
                return;
            }
        };
        let coordinator = self.clone();
        let id = pr_id.to_owned();
        // Detached from the request, so a rotated token is saved even if the client leaves.
        let task = tokio::spawn(async move {
            let _guard = guard;
            if let Err(error) = coordinator.run_ci_refresh(&id, force_refresh).await {
                tracing::warn!(reason = error.reason(), "CI detail refresh stopped");
            }
        });
        if task.await.is_err() {
            tracing::warn!("CI detail refresh task failed");
        }
    }

    fn claim_ci_flight(&self, pr_id: &str) -> Result<FlightGuard, Arc<Notify>> {
        let mut flights = self
            .inner
            .in_flight_ci
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(notify) = flights.get(pr_id) {
            return Err(Arc::clone(notify));
        }
        let notify = Arc::new(Notify::new());
        flights.insert(pr_id.to_owned(), Arc::clone(&notify));
        Ok(FlightGuard {
            inner: Arc::clone(&self.inner),
            pr_id: pr_id.to_owned(),
            notify,
        })
    }

    fn ci_flight_is(&self, pr_id: &str, notify: &Arc<Notify>) -> bool {
        self.inner
            .in_flight_ci
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(pr_id)
            .is_some_and(|current| Arc::ptr_eq(current, notify))
    }

    async fn follow_ci_flight(&self, pr_id: &str, notify: &Arc<Notify>) {
        // Created before the re-check, so a release in between cannot be missed.
        let notified = notify.notified();
        if self.ci_flight_is(pr_id, notify) {
            notified.await;
        }
    }

    async fn run_ci_refresh(&self, pr_id: &str, force_refresh: bool) -> Result<(), CiError> {
        let inner = &self.inner;
        let generation = storage::get_connection_generation(&inner.pool, &inner.account_id).await?;
        let Some(target) = self.ci_target(pr_id).await? else {
            return Ok(());
        };
        let checks = self.ci_checks(pr_id).await?;
        let (head_run_ids, older_run_ids) = linked_run_ids(&checks, &target);
        let head_has_checks = checks
            .iter()
            .any(|check| target.head_sha.as_deref() == Some(check.head_sha.as_str()));
        let mut pr = CiPr {
            pr_id: pr_id.to_owned(),
            generation,
            target,
            head_run_ids,
            older_run_ids,
            unfinished_run_ids: Vec::new(),
            run_ids: Vec::new(),
            truncated: false,
            head_has_checks,
        };
        if self.ci_cache_current(&pr, &checks, force_refresh).await? {
            return Ok(());
        }
        pr.unfinished_run_ids = self
            .stored_ci_runs(&pr)
            .await?
            .into_iter()
            .filter_map(|(run_id, unfinished)| unfinished.then_some(run_id))
            .collect();
        pr.prioritize(&[]);
        if pr.run_ids.is_empty() && !pr.target.in_merge_queue {
            return self.record_no_runs(&pr).await;
        }
        let budget = storage::get_rate_budget(&inner.pool, &inner.account_id)
            .await?
            .unwrap_or_else(empty_budget);
        if let Some(reason) = self.ci_blocked(&budget).await {
            return self
                .degrade_ci(&pr, CiFetchState::Unavailable, reason)
                .await;
        }
        let Some(pass) = self.ci_authorize(&mut pr, budget).await? else {
            return Ok(());
        };
        let session = CiSession {
            pr,
            pass,
            deadline: Instant::now() + CI_PASS_DEADLINE,
            merge_etag: None,
        };
        self.drive_ci(session).await
    }

    /// `None` means no token was obtained. The selection lock is released on return.
    async fn ci_authorize(
        &self,
        pr: &mut CiPr,
        budget: RateBudgetView,
    ) -> Result<Option<Pass>, CiError> {
        // Taken before the credentials are read; all writes are generation guarded.
        let Ok(_selection) = self.inner.selection.try_lock() else {
            self.degrade_ci(pr, CiFetchState::Unavailable, REASON_BUSY)
                .await?;
            return Ok(None);
        };
        let Some(record) =
            storage::load_encrypted_credentials(&self.inner.pool, &self.inner.account_id).await?
        else {
            return Ok(None);
        };
        pr.generation = record.generation;
        let mut pass = ci_pass(record.generation, budget);
        match self.access_token(&record, &mut pass).await {
            Ok(()) => {}
            Err(PassError::Cancelled) => return Ok(None),
            Err(_) => {
                self.degrade_ci(pr, CiFetchState::Unknown, REASON_CREDENTIALS)
                    .await?;
                return Ok(None);
            }
        }
        self.ensure_current(&pass).await?;
        Ok(Some(pass))
    }

    async fn drive_ci(&self, mut session: CiSession) -> Result<(), CiError> {
        let mut tally = CiTally::default();
        match self.discover_merge_group_runs(&mut session).await {
            Ok(()) => {}
            Err(CiError::Cancelled) => return Ok(()),
            Err(error) => tally.failure = Some(error),
        }
        let stopped = tally.failure.as_ref().is_some_and(CiError::stops_pass);
        if !stopped && !self.refresh_ci_runs(&mut session, &mut tally).await? {
            return Ok(());
        }
        if session.pr.run_ids.is_empty() && tally.failure.is_none() {
            self.keep_merge_etag(&mut session);
            return self.record_no_runs(&session.pr).await;
        }
        self.record_ci_outcome(&session.pr, &tally).await?;
        if tally.failure.is_some() || tally.low_budget {
            return Ok(());
        }
        self.keep_merge_etag(&mut session);
        for ((workflow_id, event), runs) in tally.workflows {
            self.backfill_ci_baseline(&mut session, workflow_id, &event, &runs)
                .await?;
        }
        Ok(())
    }

    /// Returns `false` when the pass was cancelled.
    async fn refresh_ci_runs(
        &self,
        session: &mut CiSession,
        tally: &mut CiTally,
    ) -> Result<bool, CiError> {
        for run_id in session.pr.run_ids.clone() {
            if rest_reserve_reached(&session.pass) {
                tally.low_budget = true;
                break;
            }
            match self.refresh_ci_run(session, run_id).await {
                Ok((run, complete)) => {
                    tally.loaded += 1;
                    tally.partial |= !complete;
                    if let Some(workflow_id) = run.workflow_id {
                        tally
                            .workflows
                            .entry((workflow_id, run.event))
                            .or_default()
                            .push((run.run_id, run.attempt));
                    }
                }
                Err(CiError::Cancelled) => return Ok(false),
                Err(error) => {
                    let stop = error.stops_pass();
                    tally.failure = Some(error);
                    if stop {
                        break;
                    }
                }
            }
        }
        Ok(true)
    }

    fn keep_merge_etag(&self, session: &mut CiSession) {
        if let Some((key, etag)) = session.merge_etag.take() {
            self.set_ci_etag(session.pr.generation, key, etag);
        }
    }

    async fn record_ci_outcome(&self, pr: &CiPr, tally: &CiTally) -> Result<(), CiError> {
        let loaded = tally.loaded > 0;
        match &tally.failure {
            Some(error) if !loaded => {
                self.degrade_ci(pr, error.state_without_cache(), error.reason())
                    .await
            }
            Some(error) => {
                self.save_ci_state(pr, CiFetchState::Partial, Some(error.reason()))
                    .await
            }
            None if tally.low_budget && !loaded => {
                self.degrade_ci(pr, CiFetchState::Unavailable, REASON_LOW_BUDGET)
                    .await
            }
            None if tally.low_budget => {
                self.save_ci_state(pr, CiFetchState::Partial, Some(REASON_LOW_BUDGET))
                    .await
            }
            None if pr.truncated => {
                self.save_ci_state(pr, CiFetchState::Partial, Some(REASON_TRUNCATED))
                    .await
            }
            None if tally.partial => {
                self.save_ci_state(pr, CiFetchState::Partial, Some(REASON_PARTIAL))
                    .await
            }
            None => self.save_ci_state(pr, CiFetchState::Fresh, None).await,
        }
    }

    /// Nothing was fetched, so the result is never `Fresh`. A cached snapshot is kept as
    /// `Stale`, and the recorded attempt throttles the next request.
    async fn record_no_runs(&self, pr: &CiPr) -> Result<(), CiError> {
        if self.has_cached_ci(pr).await? {
            return self
                .save_ci_state(pr, CiFetchState::Stale, Some(REASON_NO_RUNS))
                .await;
        }
        if pr.head_has_checks {
            self.save_ci_state(pr, CiFetchState::Unavailable, Some(REASON_NO_RUNS))
                .await
        } else {
            self.save_ci_state(pr, CiFetchState::Unknown, None).await
        }
    }

    async fn ci_target(&self, pr_id: &str) -> Result<Option<CiTarget>, CiError> {
        let row = sqlx::query(
            "SELECT p.base_repo_id, r.owner, r.name, p.head_sha, p.number, p.base_ref,
               p.in_merge_queue
             FROM pull_requests p
             JOIN repositories r ON r.account_id = p.account_id AND r.id = p.base_repo_id
             WHERE p.account_id = ?1 AND p.id = ?2",
        )
        .bind(&self.inner.account_id)
        .bind(pr_id)
        .fetch_optional(&self.inner.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(CiTarget {
            repo_id: row.try_get("base_repo_id")?,
            owner: row.try_get("owner")?,
            name: row.try_get("name")?,
            head_sha: row.try_get("head_sha")?,
            number: row.try_get("number")?,
            base_ref: row.try_get("base_ref")?,
            in_merge_queue: row.try_get("in_merge_queue")?,
        }))
    }

    async fn ci_checks(&self, pr_id: &str) -> Result<Vec<CiCheck>, CiError> {
        let rows = sqlx::query(
            "SELECT head_sha, status, details_url FROM check_runs
             WHERE account_id = ?1 AND pr_id = ?2 ORDER BY id",
        )
        .bind(&self.inner.account_id)
        .bind(pr_id)
        .fetch_all(&self.inner.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(CiCheck {
                    head_sha: row.try_get("head_sha")?,
                    status: row.try_get("status")?,
                    details_url: row.try_get("details_url")?,
                })
            })
            .collect()
    }

    /// `(run_id, is_unfinished)` of every stored run of this pull request.
    async fn stored_ci_runs(&self, pr: &CiPr) -> Result<Vec<(i64, bool)>, CiError> {
        let linked: Vec<i64> = pr
            .head_run_ids
            .iter()
            .chain(&pr.older_run_ids)
            .copied()
            .collect();
        let runs = storage::stored_pr_ci_runs(
            &self.inner.pool,
            &self.inner.account_id,
            &pr.target.repo_id,
            pr.target.head_sha.as_deref(),
            &linked,
            &pr.target.base_ref,
            pr.target.number,
        )
        .await?;
        Ok(runs)
    }

    async fn has_cached_ci(&self, pr: &CiPr) -> Result<bool, CiError> {
        Ok(!self.stored_ci_runs(pr).await?.is_empty())
    }

    async fn ci_cache_current(
        &self,
        pr: &CiPr,
        checks: &[CiCheck],
        force_refresh: bool,
    ) -> Result<bool, CiError> {
        let row = sqlx::query(
            "SELECT head_sha, state, reason, last_fetched_at, last_attempted_at
             FROM pr_ci_fetch_state WHERE account_id = ?1 AND pr_id = ?2",
        )
        .bind(&self.inner.account_id)
        .bind(&pr.pr_id)
        .fetch_optional(&self.inner.pool)
        .await?;
        let Some(row) = row else {
            return Ok(false);
        };
        let head: Option<String> = row.try_get("head_sha")?;
        if head != pr.target.head_sha {
            return Ok(false);
        }
        let state: String = row.try_get("state")?;
        let state = CiFetchState::from_wire(&state);
        let reason: Option<String> = row.try_get("reason")?;
        let reason = reason.as_deref();
        let fetched: Option<DateTime<Utc>> = row.try_get("last_fetched_at")?;
        let attempted: Option<DateTime<Utc>> = row.try_get("last_attempted_at")?;
        let refused = within(attempted, CI_FORBIDDEN_BACKOFF_SECS);
        if force_refresh {
            return Ok((reason == Some(REASON_FORBIDDEN) && refused)
                || within(attempted, CI_FORCE_COOLDOWN_SECS));
        }
        if matches!(reason, Some(REASON_FORBIDDEN | REASON_NOT_FOUND)) && refused {
            return Ok(true);
        }
        if state != CiFetchState::Fresh {
            let retryable = matches!(
                reason,
                Some(
                    REASON_PARTIAL
                        | REASON_TIMEOUT
                        | REASON_REQUEST_FAILED
                        | REASON_NO_RUNS
                        | REASON_TRUNCATED
                )
            ) || (state == CiFetchState::Unknown && reason.is_none());
            return Ok(retryable && within(attempted, CI_RETRY_THROTTLE_SECS));
        }
        let active = has_active_head_check(checks, head.as_deref())
            || self
                .stored_ci_runs(pr)
                .await?
                .iter()
                .any(|(_, unfinished)| *unfinished);
        let ttl = if active {
            CI_ACTIVE_TTL_SECS
        } else {
            CI_TERMINAL_TTL_SECS
        };
        Ok(within(fetched, ttl))
    }

    async fn ci_blocked(&self, budget: &RateBudgetView) -> Option<&'static str> {
        let now = Utc::now();
        let paused = budget.backoff_until.is_some_and(|until| until > now)
            || self
                .inner
                .ci_backoff_until
                .lock()
                .await
                .is_some_and(|until| until > now);
        if paused {
            return Some(REASON_LIMITED);
        }
        let low = budget
            .rest_remaining
            .is_some_and(|remaining| remaining < REST_BUDGET_RESERVE)
            && budget.rest_reset_at.is_none_or(|reset| reset > now);
        low.then_some(REASON_LOW_BUDGET)
    }

    /// Persists only the REST columns, so the core sync budget is not overwritten.
    async fn record_rest_budget(
        &self,
        pass: &mut Pass,
        newer: &RateBudgetView,
    ) -> Result<(), CiError> {
        merge_budget(&mut pass.budget, newer);
        let written = storage::update_rest_rate_budget_guarded(
            &self.inner.pool,
            &self.inner.account_id,
            pass.generation,
            newer,
        )
        .await?;
        still_current(written)?;
        Ok(())
    }

    async fn save_ci_state(
        &self,
        pr: &CiPr,
        state: CiFetchState,
        reason: Option<&str>,
    ) -> Result<(), CiError> {
        let now = Utc::now();
        let fetched = matches!(state, CiFetchState::Fresh | CiFetchState::Partial).then_some(now);
        storage::upsert_pr_ci_fetch_state_guarded(
            &self.inner.pool,
            &self.inner.account_id,
            pr.generation,
            &pr.pr_id,
            pr.target.head_sha.as_deref(),
            state,
            reason,
            fetched,
            now,
        )
        .await?;
        Ok(())
    }

    async fn degrade_ci(
        &self,
        pr: &CiPr,
        without_cache: CiFetchState,
        reason: &str,
    ) -> Result<(), CiError> {
        let state = if self.has_cached_ci(pr).await? {
            CiFetchState::Stale
        } else {
            without_cache
        };
        self.save_ci_state(pr, state, Some(reason)).await
    }

    /// Applies the per request timeout and remembers rate limits.
    async fn ci_bounded<T>(
        &self,
        deadline: Instant,
        request: impl Future<Output = Result<T, GitHubError>>,
    ) -> Result<T, CiError> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(CiError::Timeout);
        }
        match tokio::time::timeout(CI_FETCH_TIMEOUT.min(left), request).await {
            Err(_) => Err(CiError::Timeout),
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => {
                if let GitHubError::RateLimited { retry_after_secs } = &error {
                    let secs = retry_after_secs
                        .and_then(|secs| i64::try_from(secs).ok())
                        .unwrap_or(CI_FORBIDDEN_BACKOFF_SECS)
                        .clamp(1, 86_400);
                    *self.inner.ci_backoff_until.lock().await =
                        Some(Utc::now() + TimeDelta::seconds(secs));
                }
                Err(error.into())
            }
        }
    }

    fn ci_etag(&self, generation: i64, key: &str) -> Option<String> {
        self.inner
            .ci_etags
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(generation, key.to_owned()))
            .cloned()
    }

    fn set_ci_etag(&self, generation: i64, key: String, etag: Option<String>) {
        let mut etags = self
            .inner
            .ci_etags
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if etags.len() >= CI_MAX_ETAGS {
            etags.clear();
        }
        match etag {
            Some(etag) => etags.insert((generation, key), etag),
            None => etags.remove(&(generation, key)),
        };
    }

    /// Adds the merge queue runs of this pull request to the runs to refresh.
    async fn discover_merge_group_runs(&self, session: &mut CiSession) -> Result<(), CiError> {
        if !session.pr.target.in_merge_queue || rest_reserve_reached(&session.pass) {
            return Ok(());
        }
        self.ensure_current(&session.pass).await?;
        let target = &session.pr.target;
        let key = format!("ci_mg:{}:{}", target.repo_id, target.number);
        let cached = storage::cached_merge_group_run_ids(
            &self.inner.pool,
            &self.inner.account_id,
            &target.repo_id,
            &target.base_ref,
            target.number,
        )
        .await?;
        let etag = if cached.is_empty() {
            None
        } else {
            self.ci_etag(session.pr.generation, &key)
        };
        let request = self.inner.github.fetch_merge_group_runs(
            &session.pass.token,
            &target.owner,
            &target.name,
            &target.base_ref,
            target.number,
            etag.as_deref(),
        );
        let found = match self.ci_bounded(session.deadline, request).await? {
            ActionsHistoryFetch::NotModified { rate_budget } => {
                self.record_rest_budget(&mut session.pass, &rate_budget)
                    .await?;
                cached
            }
            ActionsHistoryFetch::Loaded {
                runs,
                etag,
                rate_budget,
                ..
            } => {
                self.record_rest_budget(&mut session.pass, &rate_budget)
                    .await?;
                session.merge_etag = Some((key, etag));
                runs.iter().map(|run| run.run_id).collect()
            }
        };
        session.pr.prioritize(&found);
        Ok(())
    }

    /// The given attempt, or the latest one, with its completeness flag.
    async fn cached_ci_run(
        &self,
        repo_id: &str,
        run_id: i64,
        attempt: Option<i64>,
    ) -> Result<Option<(ActionsRunMeta, bool)>, CiError> {
        let row = sqlx::query(
            "SELECT attempt, workflow_id, workflow_name, head_branch, head_sha, event, status,
               conclusion, html_url, created_at, run_started_at, updated_at, jobs_complete
             FROM ci_workflow_runs
             WHERE account_id = ?1 AND repo_id = ?2 AND run_id = ?3
               AND (?4 IS NULL OR attempt = ?4)
             ORDER BY attempt DESC LIMIT 1",
        )
        .bind(&self.inner.account_id)
        .bind(repo_id)
        .bind(run_id)
        .bind(attempt)
        .fetch_optional(&self.inner.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let run = ActionsRunMeta {
            run_id,
            attempt: row.try_get("attempt")?,
            workflow_id: row.try_get("workflow_id")?,
            workflow_name: row.try_get("workflow_name")?,
            head_branch: row.try_get("head_branch")?,
            head_sha: row.try_get("head_sha")?,
            event: row.try_get("event")?,
            status: row.try_get("status")?,
            conclusion: row.try_get("conclusion")?,
            html_url: row.try_get("html_url")?,
            created_at: row.try_get("created_at")?,
            run_started_at: row.try_get("run_started_at")?,
            updated_at: row.try_get("updated_at")?,
        };
        Ok(Some((run, row.try_get("jobs_complete")?)))
    }

    /// Returns the run metadata and the `ETag` to keep once the run is stored.
    async fn ci_run_meta(
        &self,
        session: &mut CiSession,
        run_id: i64,
        key: &str,
    ) -> Result<(ActionsRunMeta, Option<String>), CiError> {
        let target = &session.pr.target;
        let cached = self.cached_ci_run(&target.repo_id, run_id, None).await?;
        let etag = cached
            .as_ref()
            .and_then(|_| self.ci_etag(session.pr.generation, key));
        let request = self.inner.github.fetch_workflow_run(
            &session.pass.token,
            &target.owner,
            &target.name,
            run_id,
            etag.as_deref(),
        );
        match self.ci_bounded(session.deadline, request).await? {
            ActionsRunFetch::NotModified { rate_budget } => {
                self.record_rest_budget(&mut session.pass, &rate_budget)
                    .await?;
                let (run, _) = cached.ok_or(GitHubError::Schema)?;
                Ok((run, etag))
            }
            ActionsRunFetch::Loaded {
                run,
                etag,
                rate_budget,
            } => {
                self.record_rest_budget(&mut session.pass, &rate_budget)
                    .await?;
                Ok((run, etag))
            }
        }
    }

    async fn refresh_ci_run(
        &self,
        session: &mut CiSession,
        run_id: i64,
    ) -> Result<(ActionsRunMeta, bool), CiError> {
        self.ensure_current(&session.pass).await?;
        let key = format!("ci_run:{}:{run_id}", session.pr.target.repo_id);
        let (run, etag) = self.ci_run_meta(session, run_id, &key).await?;
        let states = storage::list_cached_ci_attempts(
            &self.inner.pool,
            &self.inner.account_id,
            &session.pr.target.repo_id,
            run_id,
        )
        .await?;
        let mut complete = self.refresh_ci_attempt(session, &run, run.attempt).await?;
        self.set_ci_etag(session.pr.generation, key, etag);
        let priors: Vec<i64> = (1..run.attempt)
            .rev()
            .filter(|prior| {
                !states.iter().any(|(attempt, status, done)| {
                    attempt == prior && status == "completed" && *done
                })
            })
            .take(CI_MAX_PRIOR_ATTEMPTS)
            .collect();
        for prior in priors {
            if rest_reserve_reached(&session.pass) {
                complete = false;
                break;
            }
            match self.refresh_ci_attempt(session, &run, prior).await {
                Ok(prior_complete) => complete &= prior_complete,
                Err(error) if error.stops_pass() => return Err(error),
                Err(error) => {
                    tracing::warn!(reason = error.reason(), "prior CI attempt unavailable");
                    complete = false;
                }
            }
        }
        Ok((run, complete))
    }

    async fn refresh_ci_attempt(
        &self,
        session: &mut CiSession,
        run: &ActionsRunMeta,
        attempt: i64,
    ) -> Result<bool, CiError> {
        self.ensure_current(&session.pass).await?;
        let target = &session.pr.target;
        let generation = session.pr.generation;
        let key = format!("ci_jobs:{}:{}:{attempt}", target.repo_id, run.run_id);
        let cached = self
            .cached_ci_run(&target.repo_id, run.run_id, Some(attempt))
            .await?;
        // A `304` leaves the run row untouched, so it is only asked for when the row agrees.
        let etag = cached
            .filter(|(stored, complete)| {
                *complete
                    && if attempt == run.attempt {
                        stored.status == run.status && stored.conclusion == run.conclusion
                    } else {
                        stored.status == "completed"
                    }
            })
            .and_then(|_| self.ci_etag(generation, &key));
        let request = self.inner.github.fetch_workflow_attempt_jobs(
            &session.pass.token,
            &target.owner,
            &target.name,
            run,
            attempt,
            etag.as_deref(),
            Utc::now(),
            Some(REST_BUDGET_RESERVE),
        );
        let complete = match self.ci_bounded(session.deadline, request).await? {
            ActionsJobsFetch::NotModified { rate_budget } => {
                self.record_rest_budget(&mut session.pass, &rate_budget)
                    .await?;
                let touched = storage::touch_ci_run_fetched_at_guarded(
                    &self.inner.pool,
                    &self.inner.account_id,
                    generation,
                    &session.pr.target.repo_id,
                    run.run_id,
                    attempt,
                    Utc::now(),
                )
                .await?;
                still_current(touched)?;
                true
            }
            ActionsJobsFetch::Loaded {
                jobs,
                complete,
                etag,
                rate_budget,
            } => {
                self.record_rest_budget(&mut session.pass, &rate_budget)
                    .await?;
                self.ensure_current(&session.pass).await?;
                let input = attempt_input(run, attempt, &jobs, complete);
                let written = storage::upsert_ci_run_and_jobs_guarded(
                    &self.inner.pool,
                    &self.inner.account_id,
                    generation,
                    &session.pr.target.repo_id,
                    &input,
                    &jobs,
                )
                .await?;
                still_current(written)?;
                self.set_ci_etag(generation, key, etag);
                complete
            }
        };
        if attempt == run.attempt {
            self.apply_check_attempts(&session.pr, run).await?;
        }
        Ok(complete)
    }

    /// Reads stored job IDs, so this also works after a `304` or a resync of the checks.
    async fn apply_check_attempts(&self, pr: &CiPr, run: &ActionsRunMeta) -> Result<(), CiError> {
        if pr.target.head_sha.as_deref() != Some(run.head_sha.as_str()) {
            return Ok(());
        }
        let rows = sqlx::query(
            "SELECT job_id FROM ci_workflow_jobs
             WHERE account_id = ?1 AND repo_id = ?2 AND run_id = ?3 AND attempt = ?4",
        )
        .bind(&self.inner.account_id)
        .bind(&pr.target.repo_id)
        .bind(run.run_id)
        .bind(run.attempt)
        .fetch_all(&self.inner.pool)
        .await?;
        for row in rows {
            storage::update_check_run_attempt_guarded(
                &self.inner.pool,
                &self.inner.account_id,
                pr.generation,
                &pr.pr_id,
                &run.head_sha,
                row.try_get("job_id")?,
                run.attempt,
            )
            .await?;
        }
        Ok(())
    }

    /// The non-skipped `(job name, runner profile)` pairs of the stored attempts.
    async fn ci_baseline_keys(
        &self,
        repo_id: &str,
        runs: &[(i64, i64)],
    ) -> Result<Vec<(String, String)>, CiError> {
        let mut keys = BTreeSet::new();
        for (run_id, attempt) in runs {
            let rows = sqlx::query(
                "SELECT name, runner_profile FROM ci_workflow_jobs
                 WHERE account_id = ?1 AND repo_id = ?2 AND run_id = ?3 AND attempt = ?4
                   AND coalesce(conclusion, '') <> 'skipped'",
            )
            .bind(&self.inner.account_id)
            .bind(repo_id)
            .bind(run_id)
            .bind(attempt)
            .fetch_all(&self.inner.pool)
            .await?;
            for row in rows {
                keys.insert((row.try_get("name")?, row.try_get("runner_profile")?));
            }
        }
        Ok(keys.into_iter().collect())
    }

    fn ci_baseline_cooling(&self, key: &(i64, String, i64, String)) -> bool {
        self.inner
            .ci_baseline_checked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .is_some_and(|at| at.elapsed() < CI_BASELINE_COOLDOWN)
    }

    fn mark_ci_baseline(&self, key: (i64, String, i64, String)) {
        let mut checked = self
            .inner
            .ci_baseline_checked
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if checked.len() >= CI_MAX_BASELINE_CHECKS {
            checked.clear();
        }
        checked.insert(key, std::time::Instant::now());
    }

    async fn backfill_ci_baseline(
        &self,
        session: &mut CiSession,
        workflow_id: i64,
        event: &str,
        runs: &[(i64, i64)],
    ) -> Result<(), CiError> {
        if rest_reserve_reached(&session.pass) {
            return Ok(());
        }
        let Some(&(exclude_run_id, _)) = runs.first() else {
            return Ok(());
        };
        let repo_id = session.pr.target.repo_id.clone();
        let cooldown = (
            session.pr.generation,
            repo_id.clone(),
            workflow_id,
            event.to_owned(),
        );
        if self.ci_baseline_cooling(&cooldown) {
            return Ok(());
        }
        let keys = self.ci_baseline_keys(&repo_id, runs).await?;
        let needed = storage::needs_ci_baseline_backfill(
            &self.inner.pool,
            &self.inner.account_id,
            &repo_id,
            workflow_id,
            event,
            exclude_run_id,
            &keys,
            MIN_BASELINE_JOBS,
            Utc::now(),
        )
        .await?;
        if !needed {
            return Ok(());
        }
        self.mark_ci_baseline(cooldown);
        let outcome = self.load_ci_history(session, workflow_id, event).await;
        self.prune_ci_history(session.pr.generation).await;
        outcome
    }

    async fn load_ci_history(
        &self,
        session: &mut CiSession,
        workflow_id: i64,
        event: &str,
    ) -> Result<(), CiError> {
        self.ensure_current(&session.pass).await?;
        let target = &session.pr.target;
        let key = format!("ci_wf_runs:{}:{workflow_id}:{event}", target.repo_id);
        let etag = self.ci_etag(session.pr.generation, &key);
        let request = self.inner.github.fetch_completed_workflow_runs(
            &session.pass.token,
            &target.owner,
            &target.name,
            workflow_id,
            event,
            etag.as_deref(),
        );
        let (runs, new_etag) = match self.ci_bounded(session.deadline, request).await? {
            ActionsHistoryFetch::NotModified { rate_budget } => {
                self.record_rest_budget(&mut session.pass, &rate_budget)
                    .await?;
                return Ok(());
            }
            ActionsHistoryFetch::Loaded {
                runs,
                etag,
                rate_budget,
                ..
            } => {
                self.record_rest_budget(&mut session.pass, &rate_budget)
                    .await?;
                (runs, etag)
            }
        };
        if self.fetch_baseline_jobs(session, runs).await? {
            self.set_ci_etag(session.pr.generation, key, new_etag);
        }
        Ok(())
    }

    /// Returns whether every uncached run was read completely.
    async fn fetch_baseline_jobs(
        &self,
        session: &mut CiSession,
        runs: Vec<ActionsRunMeta>,
    ) -> Result<bool, CiError> {
        let limit = CI_MAX_BASELINE_FETCHES.min(BASELINE_RUNS_PER_WORKFLOW);
        let mut fetched = 0;
        let mut complete = true;
        for run in runs {
            let states = storage::list_cached_ci_attempts(
                &self.inner.pool,
                &self.inner.account_id,
                &session.pr.target.repo_id,
                run.run_id,
            )
            .await?;
            if states
                .iter()
                .any(|(attempt, _, done)| *attempt == run.attempt && *done)
            {
                continue;
            }
            if fetched >= limit || rest_reserve_reached(&session.pass) {
                return Ok(false);
            }
            complete &= self.refresh_ci_attempt(session, &run, run.attempt).await?;
            fetched += 1;
        }
        Ok(complete)
    }

    /// Retention is opportunistic and never fails a refresh.
    async fn prune_ci_history(&self, generation: i64) {
        let cutoff = Utc::now() - TimeDelta::days(CI_RETENTION_DAYS);
        if storage::prune_old_ci_runs_guarded(
            &self.inner.pool,
            &self.inner.account_id,
            generation,
            cutoff,
        )
        .await
        .is_err()
        {
            tracing::warn!("old CI history could not be pruned");
        }
    }
}
