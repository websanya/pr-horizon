//! Storage of CI workflow runs, jobs and fetch state.

use std::collections::HashMap;

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, SqliteConnection, SqlitePool};

use crate::ci_timings::{
    CiBaselineSample, CiDetailsView, CiFetchState, CiJobInput, CiJobPhase, CiJobTimingView,
    CiRunInput, CiStepTimingView, CiWorkflowAttemptView, classify_job_phase,
    classify_revision_scope, compute_baseline, compute_run_seconds, compute_wait,
    union_duration_seconds,
};
use crate::domain::CheckRunItem;
use crate::github::parse_actions_run_url;

fn url_job_id(url: Option<&str>, owner: &str, name: &str) -> Option<i64> {
    url.and_then(|url| parse_actions_run_url(url, owner, name))
        .and_then(|(_, job)| job)
}

fn escape_like(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for c in value.chars() {
        if matches!(c, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// `LIKE` pattern (escape character `\`) of a pull request's merge queue branches.
fn merge_group_pattern(base_ref: &str, pr_number: i64) -> String {
    format!(
        "gh-readonly-queue/{}/pr-{pr_number}-%",
        escape_like(base_ref)
    )
}

async fn generation_current(
    conn: &mut SqliteConnection,
    account_id: &str,
    generation: i64,
) -> Result<bool> {
    let row = sqlx::query("SELECT 1 FROM accounts WHERE id = ?1 AND connection_generation = ?2")
        .bind(account_id)
        .bind(generation)
        .fetch_optional(conn)
        .await?;
    Ok(row.is_some())
}

async fn upsert_run(
    conn: &mut SqliteConnection,
    account_id: &str,
    repo_id: &str,
    run: &CiRunInput,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO ci_workflow_runs (account_id, repo_id, run_id, attempt, workflow_id,
           workflow_name, head_sha, event, status, conclusion, html_url, created_at,
           run_started_at, updated_at, jobs_complete, fetched_at, head_branch)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
         ON CONFLICT (account_id, repo_id, run_id, attempt) DO UPDATE SET
           workflow_id = excluded.workflow_id,
           workflow_name = excluded.workflow_name,
           head_sha = excluded.head_sha,
           head_branch = coalesce(excluded.head_branch, ci_workflow_runs.head_branch),
           event = excluded.event,
           status = excluded.status,
           conclusion = excluded.conclusion,
           html_url = excluded.html_url,
           created_at = coalesce(excluded.created_at, ci_workflow_runs.created_at),
           run_started_at = coalesce(excluded.run_started_at, ci_workflow_runs.run_started_at),
           updated_at = coalesce(excluded.updated_at, ci_workflow_runs.updated_at),
           jobs_complete = excluded.jobs_complete,
           fetched_at = excluded.fetched_at",
    )
    .bind(account_id)
    .bind(repo_id)
    .bind(run.run_id)
    .bind(run.attempt)
    .bind(run.workflow_id)
    .bind(run.workflow_name.as_str())
    .bind(run.head_sha.as_str())
    .bind(run.event.as_str())
    .bind(run.status.as_str())
    .bind(run.conclusion.as_deref())
    .bind(run.html_url.as_deref())
    .bind(run.created_at)
    .bind(run.run_started_at)
    .bind(run.updated_at)
    .bind(run.jobs_complete)
    .bind(run.fetched_at)
    .bind(run.head_branch.as_deref())
    .execute(conn)
    .await?;
    Ok(())
}

async fn upsert_job(
    conn: &mut SqliteConnection,
    account_id: &str,
    repo_id: &str,
    run: &CiRunInput,
    job: &CiJobInput,
) -> Result<()> {
    let steps = serde_json::to_string(&job.steps)?;
    sqlx::query(
        "INSERT INTO ci_workflow_jobs (account_id, repo_id, run_id, attempt, job_id, workflow_id,
           event, name, status, conclusion, runner_profile, html_url, created_at, queued_at,
           first_observed_at, started_at, completed_at, steps_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
         ON CONFLICT (account_id, repo_id, run_id, attempt, job_id) DO UPDATE SET
           workflow_id = excluded.workflow_id,
           event = excluded.event,
           name = excluded.name,
           status = excluded.status,
           conclusion = excluded.conclusion,
           runner_profile = excluded.runner_profile,
           html_url = excluded.html_url,
           created_at = coalesce(excluded.created_at, ci_workflow_jobs.created_at),
           queued_at = coalesce(excluded.queued_at, ci_workflow_jobs.queued_at),
           first_observed_at =
             MIN(ci_workflow_jobs.first_observed_at, excluded.first_observed_at),
           started_at = excluded.started_at,
           completed_at = excluded.completed_at,
           steps_json = excluded.steps_json",
    )
    .bind(account_id)
    .bind(repo_id)
    .bind(run.run_id)
    .bind(run.attempt)
    .bind(job.job_id)
    .bind(job.workflow_id)
    .bind(job.event.as_str())
    .bind(job.name.as_str())
    .bind(job.status.as_str())
    .bind(job.conclusion.as_deref())
    .bind(job.runner_profile.as_str())
    .bind(job.html_url.as_deref())
    .bind(job.created_at)
    .bind(job.queued_at)
    .bind(job.first_observed_at)
    .bind(job.started_at)
    .bind(job.completed_at)
    .bind(steps)
    .execute(conn)
    .await?;
    Ok(())
}

/// Returns `false` when the connection generation is stale.
pub async fn upsert_ci_run_and_jobs_guarded(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    repo_id: &str,
    run: &CiRunInput,
    jobs: &[CiJobInput],
) -> Result<bool> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    if !generation_current(&mut tx, account_id, generation).await? {
        return Ok(false);
    }
    upsert_run(&mut tx, account_id, repo_id, run).await?;
    for job in jobs {
        upsert_job(&mut tx, account_id, repo_id, run, job).await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// Marks a cached attempt as revalidated (`304 Not Modified`) without changing its data.
///
/// Returns `false` when the connection generation is stale.
pub async fn touch_ci_run_fetched_at_guarded(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    repo_id: &str,
    run_id: i64,
    attempt: i64,
    fetched_at: DateTime<Utc>,
) -> Result<bool> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    if !generation_current(&mut tx, account_id, generation).await? {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE ci_workflow_runs SET fetched_at = ?5
         WHERE account_id = ?1 AND repo_id = ?2 AND run_id = ?3 AND attempt = ?4",
    )
    .bind(account_id)
    .bind(repo_id)
    .bind(run_id)
    .bind(attempt)
    .bind(fetched_at)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Deletes runs not fetched since `cutoff`, except those of open pull request heads.
///
/// Returns the number of deleted runs, `0` when the connection generation is stale.
pub async fn prune_old_ci_runs_guarded(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    cutoff: DateTime<Utc>,
) -> Result<u64> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    if !generation_current(&mut tx, account_id, generation).await? {
        return Ok(0);
    }
    let deleted = sqlx::query(
        "DELETE FROM ci_workflow_runs
         WHERE account_id = ?1 AND fetched_at < ?2
           AND NOT EXISTS (
             SELECT 1 FROM pull_requests p
             WHERE p.account_id = ci_workflow_runs.account_id
               AND p.base_repo_id = ci_workflow_runs.repo_id
               AND p.state = 'open'
               AND p.head_sha = ci_workflow_runs.head_sha
           )",
    )
    .bind(account_id)
    .bind(cutoff)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(deleted)
}

/// Returns `false` when the connection generation is stale, or the pull request is gone or has
/// another HEAD.
#[allow(clippy::too_many_arguments)]
pub async fn upsert_pr_ci_fetch_state_guarded(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    pr_id: &str,
    head_sha: Option<&str>,
    state: CiFetchState,
    reason: Option<&str>,
    last_fetched_at: Option<DateTime<Utc>>,
    last_attempted_at: DateTime<Utc>,
) -> Result<bool> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    if !generation_current(&mut tx, account_id, generation).await? {
        return Ok(false);
    }
    let same_head = sqlx::query(
        "SELECT 1 FROM pull_requests WHERE account_id = ?1 AND id = ?2 AND head_sha IS ?3",
    )
    .bind(account_id)
    .bind(pr_id)
    .bind(head_sha)
    .fetch_optional(&mut *tx)
    .await?;
    if same_head.is_none() {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO pr_ci_fetch_state (account_id, pr_id, head_sha, state, reason,
           last_fetched_at, last_attempted_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (account_id, pr_id) DO UPDATE SET
           head_sha = excluded.head_sha,
           state = excluded.state,
           reason = excluded.reason,

           last_fetched_at =
             coalesce(excluded.last_fetched_at, pr_ci_fetch_state.last_fetched_at),
           last_attempted_at = excluded.last_attempted_at",
    )
    .bind(account_id)
    .bind(pr_id)
    .bind(head_sha)
    .bind(state.as_str())
    .bind(reason)
    .bind(last_fetched_at)
    .bind(last_attempted_at)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

fn run_from_row(row: &SqliteRow) -> Result<CiRunInput> {
    Ok(CiRunInput {
        run_id: row.try_get("run_id")?,
        attempt: row.try_get("attempt")?,
        workflow_id: row.try_get("workflow_id")?,
        workflow_name: row.try_get("workflow_name")?,
        head_sha: row.try_get("head_sha")?,
        head_branch: row.try_get("head_branch")?,
        event: row.try_get("event")?,
        status: row.try_get("status")?,
        conclusion: row.try_get("conclusion")?,
        html_url: row.try_get("html_url")?,
        created_at: row.try_get("created_at")?,
        run_started_at: row.try_get("run_started_at")?,
        updated_at: row.try_get("updated_at")?,
        jobs_complete: row.try_get("jobs_complete")?,
        fetched_at: row.try_get("fetched_at")?,
    })
}

fn job_from_row(row: &SqliteRow) -> Result<CiJobInput> {
    let steps: String = row.try_get("steps_json")?;
    Ok(CiJobInput {
        job_id: row.try_get("job_id")?,
        workflow_id: row.try_get("workflow_id")?,
        event: row.try_get("event")?,
        name: row.try_get("name")?,
        status: row.try_get("status")?,
        conclusion: row.try_get("conclusion")?,
        runner_profile: row.try_get("runner_profile")?,
        html_url: row.try_get("html_url")?,
        created_at: row.try_get("created_at")?,
        queued_at: row.try_get("queued_at")?,
        first_observed_at: row.try_get("first_observed_at")?,
        started_at: row.try_get("started_at")?,
        completed_at: row.try_get("completed_at")?,
        steps: serde_json::from_str(&steps)?,
    })
}

#[allow(clippy::too_many_arguments)]
async fn load_ci_runs(
    conn: &mut SqliteConnection,
    account_id: &str,
    repo_id: &str,
    head_sha: Option<&str>,
    check_items: &[CheckRunItem],
    pr_number: i64,
    base_ref: &str,
    owner: &str,
    name: &str,
) -> Result<Vec<CiRunInput>> {
    let linked: Vec<i64> = check_items
        .iter()
        .filter_map(|c| c.details_url.as_deref())
        .filter_map(|url| parse_actions_run_url(url, owner, name))
        .map(|(run_id, _)| run_id)
        .collect();
    let rows = sqlx::query(
        "SELECT run_id, attempt, workflow_id, workflow_name, head_sha, head_branch, event, status,
           conclusion, html_url, created_at, run_started_at, updated_at, jobs_complete, fetched_at
         FROM ci_workflow_runs
         WHERE account_id = ?1 AND repo_id = ?2
           AND (head_sha = ?3 OR run_id IN (SELECT value FROM json_each(?4))
             OR (event = 'merge_group' AND head_branch LIKE ?5 ESCAPE '\\'))
         ORDER BY workflow_name, run_id DESC, attempt DESC",
    )
    .bind(account_id)
    .bind(repo_id)
    .bind(head_sha)
    .bind(serde_json::to_string(&linked)?)
    .bind(merge_group_pattern(base_ref, pr_number))
    .fetch_all(conn)
    .await?;
    rows.iter().map(run_from_row).collect()
}

/// Returns `(run_id, is_unfinished)` for the latest attempt of each stored run belonging to this PR.
#[allow(clippy::too_many_arguments)]
pub async fn stored_pr_ci_runs(
    pool: &SqlitePool,
    account_id: &str,
    repo_id: &str,
    head_sha: Option<&str>,
    linked_run_ids: &[i64],
    base_ref: &str,
    pr_number: i64,
) -> Result<Vec<(i64, bool)>> {
    let rows = sqlx::query(
        "SELECT w.run_id, w.status <> 'completed' OR w.jobs_complete = 0 AS unfinished
         FROM ci_workflow_runs w
         WHERE w.account_id = ?1 AND w.repo_id = ?2
           AND (w.head_sha = ?3
             OR w.run_id IN (SELECT value FROM json_each(?4))
             OR (w.event = 'merge_group' AND w.head_branch LIKE ?5 ESCAPE '\\'))
           AND w.attempt = (SELECT max(l.attempt) FROM ci_workflow_runs l
             WHERE l.account_id = w.account_id AND l.repo_id = w.repo_id
               AND l.run_id = w.run_id)
         ORDER BY w.run_id DESC",
    )
    .bind(account_id)
    .bind(repo_id)
    .bind(head_sha)
    .bind(serde_json::to_string(linked_run_ids)?)
    .bind(merge_group_pattern(base_ref, pr_number))
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|r| Ok((r.try_get("run_id")?, r.try_get("unfinished")?)))
        .collect()
}

async fn load_ci_jobs(
    conn: &mut SqliteConnection,
    account_id: &str,
    repo_id: &str,
    run: &CiRunInput,
) -> Result<Vec<CiJobInput>> {
    let rows = sqlx::query(
        "SELECT job_id, workflow_id, event, name, status, conclusion, runner_profile, html_url,
           created_at, queued_at, first_observed_at, started_at, completed_at, steps_json
         FROM ci_workflow_jobs
         WHERE account_id = ?1 AND repo_id = ?2 AND run_id = ?3 AND attempt = ?4
         ORDER BY started_at IS NULL, started_at, name, job_id",
    )
    .bind(account_id)
    .bind(repo_id)
    .bind(run.run_id)
    .bind(run.attempt)
    .fetch_all(conn)
    .await?;
    rows.iter().map(job_from_row).collect()
}

/// Comparable completed jobs of other runs in the last 30 days, latest attempts only,
/// newest 500 at most.
async fn load_baseline_samples(
    conn: &mut SqliteConnection,
    account_id: &str,
    repo_id: &str,
    run: &CiRunInput,
    job: &CiJobInput,
    now: DateTime<Utc>,
) -> Result<Vec<CiBaselineSample>> {
    let Some(workflow_id) = job.workflow_id else {
        return Ok(Vec::new());
    };
    let rows = sqlx::query(
        "SELECT conclusion, started_at, completed_at FROM ci_workflow_jobs
         WHERE account_id = ?1 AND repo_id = ?2 AND workflow_id = ?3 AND name = ?4
           AND event = ?5 AND runner_profile = ?6 AND status = 'completed'
           AND completed_at >= ?7 AND completed_at <= ?8
           AND run_id != ?9
           AND attempt = (
             SELECT MAX(r.attempt) FROM ci_workflow_runs r
             WHERE r.account_id = ci_workflow_jobs.account_id
               AND r.repo_id = ci_workflow_jobs.repo_id
               AND r.run_id = ci_workflow_jobs.run_id
           )
         ORDER BY completed_at DESC LIMIT 500",
    )
    .bind(account_id)
    .bind(repo_id)
    .bind(workflow_id)
    .bind(job.name.as_str())
    .bind(job.event.as_str())
    .bind(job.runner_profile.as_str())
    .bind(now - Duration::days(30))
    .bind(now)
    .bind(run.run_id)
    .fetch_all(conn)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(CiBaselineSample {
                conclusion: r.try_get("conclusion")?,
                started_at: r.try_get("started_at")?,
                completed_at: r.try_get("completed_at")?,
            })
        })
        .collect()
}

/// Matches by job id first; a name match counts only when all matches agree.
fn required_for(
    checks: &[CheckRunItem],
    job: &CiJobInput,
    head_sha: &str,
    owner: &str,
    name: &str,
) -> Option<bool> {
    if let Some(check) = checks
        .iter()
        .find(|c| url_job_id(c.details_url.as_deref(), owner, name) == Some(job.job_id))
    {
        return check.is_required;
    }
    let mut same = checks
        .iter()
        .filter(|c| c.head_sha == head_sha && c.name == job.name)
        .map(|c| c.is_required);
    let first = same.next()?;
    if same.all(|value| value == first) {
        first
    } else {
        None
    }
}

fn job_view(
    job: CiJobInput,
    run: &CiRunInput,
    checks: &[CheckRunItem],
    samples: &[CiBaselineSample],
    owner: &str,
    name: &str,
    now: DateTime<Utc>,
) -> CiJobTimingView {
    let phase = classify_job_phase(&job.status, job.conclusion.as_deref());
    let (wait_seconds, wait_basis, wait_reason) = compute_wait(&job, run.run_started_at, now);
    let run_seconds = compute_run_seconds(phase, job.started_at, job.completed_at, now);
    let is_required = required_for(checks, &job, &run.head_sha, owner, name);
    let steps: Vec<CiStepTimingView> = job
        .steps
        .into_iter()
        .map(|step| CiStepTimingView::from_record(step, now))
        .collect();
    let active_step = (phase == CiJobPhase::Running)
        .then(|| steps.iter().find(|s| s.status == "in_progress").cloned())
        .flatten();
    CiJobTimingView {
        job_id: job.job_id,
        name: job.name,
        status: job.status,
        conclusion: job.conclusion,
        phase,
        is_required,
        runner_profile: job.runner_profile,
        html_url: job.html_url,
        created_at: job.created_at,
        queued_at: job.queued_at,
        first_observed_at: job.first_observed_at,
        started_at: job.started_at,
        completed_at: job.completed_at,
        wait_seconds,
        wait_basis,
        wait_reason,
        run_seconds,
        active_step,
        steps,
        baseline: compute_baseline(samples, run_seconds),
    }
}

fn workflow_view(
    run: CiRunInput,
    jobs: Vec<CiJobTimingView>,
    latest_attempt: i64,
    pr_head: Option<&str>,
    now: DateTime<Utc>,
) -> CiWorkflowAttemptView {
    let intervals: Vec<_> = jobs
        .iter()
        .filter(|j| j.phase != CiJobPhase::Skipped)
        .filter_map(|j| {
            let end = j
                .completed_at
                .or_else(|| (j.phase == CiJobPhase::Running).then_some(now));
            j.started_at.zip(end)
        })
        .collect();
    // A rerun keeps the original `created_at`, so it is measured from its own start.
    let start = if run.attempt > 1 {
        run.run_started_at
    } else {
        run.created_at.or(run.run_started_at)
    };
    let end = if run.status != "completed" {
        Some(now)
    } else if run.jobs_complete {
        jobs.iter()
            .filter_map(|j| j.completed_at)
            .max()
            .or(run.updated_at)
    } else {
        run.updated_at
    };
    let total_wall_seconds = start
        .zip(end)
        .and_then(|interval| union_duration_seconds(&[interval]));
    CiWorkflowAttemptView {
        revision_scope: classify_revision_scope(
            &run.head_sha,
            pr_head,
            &run.event,
            run.attempt,
            latest_attempt,
        ),
        run_id: run.run_id,
        attempt: run.attempt,
        latest_attempt,
        workflow_id: run.workflow_id,
        workflow_name: run.workflow_name,
        head_sha: run.head_sha,
        event: run.event,
        status: run.status,
        conclusion: run.conclusion,
        html_url: run.html_url,
        created_at: run.created_at,
        run_started_at: run.run_started_at,
        updated_at: run.updated_at,
        fetched_at: run.fetched_at,
        execution_wall_seconds: union_duration_seconds(&intervals),
        total_wall_seconds,
        jobs_complete: run.jobs_complete,
        jobs,
    }
}

async fn apply_fetch_state(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr_id: &str,
    head_sha: Option<&str>,
    view: &mut CiDetailsView,
) -> Result<()> {
    let row = sqlx::query(
        "SELECT head_sha, state, reason, last_fetched_at FROM pr_ci_fetch_state
         WHERE account_id = ?1 AND pr_id = ?2",
    )
    .bind(account_id)
    .bind(pr_id)
    .fetch_optional(conn)
    .await?;
    if let Some(row) = row {
        let fetched_head: Option<String> = row.try_get("head_sha")?;
        let state = CiFetchState::from_wire(&row.try_get::<String, _>("state")?);
        // Data fetched for another head is never reported as fresh.
        view.fetch_state = if state == CiFetchState::Fresh && fetched_head.as_deref() != head_sha {
            CiFetchState::Stale
        } else {
            state
        };
        view.reason = row.try_get("reason")?;
        view.last_fetched_at = row.try_get("last_fetched_at")?;
    }
    Ok(())
}

/// The time at which the timers of a run are evaluated.
///
/// A stale snapshot is frozen at its fetch time. In a partial snapshot, a run the last pass
/// did not refresh is frozen at its own fetch time.
fn run_clock(view: &CiDetailsView, run: &CiRunInput, now: DateTime<Utc>) -> DateTime<Utc> {
    match (view.fetch_state, view.last_fetched_at) {
        (CiFetchState::Stale, Some(fetched)) => now.min(fetched),
        (CiFetchState::Partial, Some(pass_at))
            if run.fetched_at + Duration::seconds(30) < pass_at =>
        {
            now.min(run.fetched_at)
        }
        _ => now,
    }
}

/// The caller is responsible for checking that the pull request is visible.
pub async fn get_pr_ci_details(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr_id: &str,
    head_sha: Option<&str>,
    check_items: &[CheckRunItem],
    now: DateTime<Utc>,
) -> Result<CiDetailsView> {
    let mut view = CiDetailsView::unknown();
    let pr = sqlx::query(
        "SELECT p.base_repo_id, p.number, p.base_ref, r.owner, r.name
         FROM pull_requests p
         JOIN repositories r ON r.account_id = p.account_id AND r.id = p.base_repo_id
         WHERE p.account_id = ?1 AND p.id = ?2",
    )
    .bind(account_id)
    .bind(pr_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(pr) = pr else {
        return Ok(view);
    };
    let repo_id: String = pr.try_get("base_repo_id")?;
    let pr_number: i64 = pr.try_get("number")?;
    let base_ref: String = pr.try_get("base_ref")?;
    let owner: String = pr.try_get("owner")?;
    let name: String = pr.try_get("name")?;
    apply_fetch_state(&mut *conn, account_id, pr_id, head_sha, &mut view).await?;

    let runs = load_ci_runs(
        &mut *conn,
        account_id,
        &repo_id,
        head_sha,
        check_items,
        pr_number,
        &base_ref,
        &owner,
        &name,
    )
    .await?;
    let mut latest: HashMap<i64, i64> = HashMap::new();
    for run in &runs {
        let entry = latest.entry(run.run_id).or_insert(run.attempt);
        *entry = (*entry).max(run.attempt);
    }
    for run in runs {
        let run_now = run_clock(&view, &run, now);
        let mut jobs = Vec::new();
        for job in load_ci_jobs(&mut *conn, account_id, &repo_id, &run).await? {
            let samples =
                load_baseline_samples(&mut *conn, account_id, &repo_id, &run, &job, run_now)
                    .await?;
            jobs.push(job_view(
                job,
                &run,
                check_items,
                &samples,
                &owner,
                &name,
                run_now,
            ));
        }
        let latest_attempt = latest.get(&run.run_id).copied().unwrap_or(run.attempt);
        view.workflows
            .push(workflow_view(run, jobs, latest_attempt, head_sha, run_now));
    }
    Ok(view)
}

/// Returns `true` if any `(name, runner_profile)` pair has fewer than `min_samples`
/// distinct successful runs within the last 30 days (excluding `exclude_run_id`).
#[allow(clippy::too_many_arguments)]
pub async fn needs_ci_baseline_backfill(
    pool: &SqlitePool,
    account_id: &str,
    repo_id: &str,
    workflow_id: i64,
    event: &str,
    exclude_run_id: i64,
    keys: &[(String, String)],
    min_samples: u32,
    now: DateTime<Utc>,
) -> Result<bool> {
    for (name, runner_profile) in keys {
        let row = sqlx::query(
            "SELECT COUNT(DISTINCT run_id) AS n FROM ci_workflow_jobs
             WHERE account_id = ?1 AND repo_id = ?2 AND workflow_id = ?3 AND event = ?4
               AND name = ?5 AND runner_profile = ?6 AND conclusion = 'success'
               AND started_at IS NOT NULL AND completed_at IS NOT NULL
               AND completed_at >= ?7 AND completed_at <= ?8 AND run_id != ?9",
        )
        .bind(account_id)
        .bind(repo_id)
        .bind(workflow_id)
        .bind(event)
        .bind(name.as_str())
        .bind(runner_profile.as_str())
        .bind(now - Duration::days(30))
        .bind(now)
        .bind(exclude_run_id)
        .fetch_one(pool)
        .await?;
        if row.try_get::<i64, _>("n")? < i64::from(min_samples) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub async fn list_cached_ci_run_attempts(
    pool: &SqlitePool,
    account_id: &str,
    repo_id: &str,
    run_id: i64,
) -> Result<Vec<i64>> {
    let rows = sqlx::query(
        "SELECT attempt FROM ci_workflow_runs
         WHERE account_id = ?1 AND repo_id = ?2 AND run_id = ?3 ORDER BY attempt",
    )
    .bind(account_id)
    .bind(repo_id)
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    rows.iter().map(|r| Ok(r.try_get("attempt")?)).collect()
}

/// Cached attempts of a run as `(attempt, status, jobs_complete)`.
pub async fn list_cached_ci_attempts(
    pool: &SqlitePool,
    account_id: &str,
    repo_id: &str,
    run_id: i64,
) -> Result<Vec<(i64, String, bool)>> {
    let rows = sqlx::query(
        "SELECT attempt, status, jobs_complete FROM ci_workflow_runs
         WHERE account_id = ?1 AND repo_id = ?2 AND run_id = ?3 ORDER BY attempt",
    )
    .bind(account_id)
    .bind(repo_id)
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|r| {
            Ok((
                r.try_get("attempt")?,
                r.try_get("status")?,
                r.try_get("jobs_complete")?,
            ))
        })
        .collect()
}

/// IDs of cached merge queue runs of a pull request, newest first.
pub async fn cached_merge_group_run_ids(
    pool: &SqlitePool,
    account_id: &str,
    repo_id: &str,
    base_ref: &str,
    pr_number: i64,
) -> Result<Vec<i64>> {
    let rows = sqlx::query(
        "SELECT DISTINCT run_id FROM ci_workflow_runs
         WHERE account_id = ?1 AND repo_id = ?2 AND event = 'merge_group'
           AND head_branch LIKE ?3 ESCAPE '\\'
         ORDER BY run_id DESC",
    )
    .bind(account_id)
    .bind(repo_id)
    .bind(merge_group_pattern(base_ref, pr_number))
    .fetch_all(pool)
    .await?;
    rows.iter().map(|r| Ok(r.try_get("run_id")?)).collect()
}

/// Does nothing when the connection generation is stale.
pub async fn update_check_run_attempt_guarded(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    pr_id: &str,
    head_sha: &str,
    job_id: i64,
    attempt: i64,
) -> Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    if !generation_current(&mut tx, account_id, generation).await? {
        return Ok(());
    }
    let repo = sqlx::query(
        "SELECT r.owner, r.name FROM pull_requests p
         JOIN repositories r ON r.account_id = p.account_id AND r.id = p.base_repo_id
         WHERE p.account_id = ?1 AND p.id = ?2",
    )
    .bind(account_id)
    .bind(pr_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(repo) = repo else {
        return Ok(());
    };
    let owner: String = repo.try_get("owner")?;
    let name: String = repo.try_get("name")?;
    let rows = sqlx::query(
        "SELECT id, details_url FROM check_runs
         WHERE account_id = ?1 AND pr_id = ?2 AND head_sha = ?3",
    )
    .bind(account_id)
    .bind(pr_id)
    .bind(head_sha)
    .fetch_all(&mut *tx)
    .await?;
    let wanted = job_id.to_string();
    for row in &rows {
        let id: String = row.try_get("id")?;
        let url: Option<String> = row.try_get("details_url")?;
        if id == wanted || url_job_id(url.as_deref(), &owner, &name) == Some(job_id) {
            sqlx::query("UPDATE check_runs SET attempt = ?3 WHERE account_id = ?1 AND id = ?2")
                .bind(account_id)
                .bind(id)
                .bind(attempt)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}
