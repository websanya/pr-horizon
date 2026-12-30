//! CI queue wait, execution time and historical comparison. Pure logic only.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

const BASELINE_WINDOW_DAYS: u32 = 30;
const MIN_BASELINE_SAMPLES: usize = 3;
const MAX_LABEL_CHARS: usize = 64;
const MAX_LABELS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiFetchState {
    Fresh,
    Stale,
    Partial,
    Unavailable,
    Unknown,
}

impl CiFetchState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Stale => "stale",
            Self::Partial => "partial",
            Self::Unavailable => "unavailable",
            Self::Unknown => "unknown",
        }
    }

    #[must_use]
    pub fn from_wire(value: &str) -> Self {
        match value {
            "fresh" => Self::Fresh,
            "stale" => Self::Stale,
            "partial" => Self::Partial,
            "unavailable" => Self::Unavailable,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiRevisionScope {
    CurrentHead,
    PriorAttempt,
    MergeQueue,
    OlderCommit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiJobPhase {
    Queued,
    Waiting,
    Running,
    Completed,
    Skipped,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiWaitBasis {
    ExactQueued,
    ApproxJobCreated,
    ApproxRunStarted,
    ApproxFirstObserved,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiWaitReason {
    ApprovalOrProtection,
    Dependencies,
    Runner,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiBaselineDeviation {
    WithinUsualRange,
    LongerThanUsual,
    InsufficientHistory,
}

/// One step as stored in `steps_json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiStepRecord {
    pub name: String,
    pub number: i64,
    pub status: String,
    pub conclusion: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiStepTimingView {
    pub name: String,
    pub number: i64,
    pub status: String,
    pub conclusion: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub duration_seconds: Option<i64>,
}

impl CiStepTimingView {
    #[must_use]
    pub fn from_record(step: CiStepRecord, now: DateTime<Utc>) -> Self {
        let phase = classify_job_phase(&step.status, step.conclusion.as_deref());
        let duration_seconds = compute_run_seconds(phase, step.started_at, step.completed_at, now);
        Self {
            name: step.name,
            number: step.number,
            status: step.status,
            conclusion: step.conclusion,
            started_at: step.started_at,
            completed_at: step.completed_at,
            duration_seconds,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiJobBaselineView {
    pub window_days: u32,
    /// Successful samples only.
    pub sample_size: u32,
    pub failed_count: u32,
    pub cancelled_count: u32,
    pub skipped_count: u32,
    pub median_run_seconds: Option<i64>,
    pub deviation: CiBaselineDeviation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiJobTimingView {
    pub job_id: i64,
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub phase: CiJobPhase,
    pub is_required: Option<bool>,
    pub runner_profile: String,
    pub html_url: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub queued_at: Option<DateTime<Utc>>,
    pub first_observed_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub wait_seconds: Option<i64>,
    pub wait_basis: CiWaitBasis,
    pub wait_reason: CiWaitReason,
    pub run_seconds: Option<i64>,
    pub active_step: Option<CiStepTimingView>,
    pub steps: Vec<CiStepTimingView>,
    pub baseline: CiJobBaselineView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiWorkflowAttemptView {
    pub run_id: i64,
    pub attempt: i64,
    pub latest_attempt: i64,
    pub workflow_id: Option<i64>,
    pub workflow_name: String,
    pub head_sha: String,
    pub event: String,
    pub revision_scope: CiRevisionScope,
    pub status: String,
    pub conclusion: Option<String>,
    pub html_url: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub run_started_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    pub fetched_at: DateTime<Utc>,
    pub execution_wall_seconds: Option<i64>,
    pub total_wall_seconds: Option<i64>,
    pub jobs_complete: bool,
    pub jobs: Vec<CiJobTimingView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiDetailsView {
    pub fetch_state: CiFetchState,
    pub reason: Option<String>,
    pub last_fetched_at: Option<DateTime<Utc>>,
    pub workflows: Vec<CiWorkflowAttemptView>,
}

impl CiDetailsView {
    #[must_use]
    pub const fn unknown() -> Self {
        Self {
            fetch_state: CiFetchState::Unknown,
            reason: None,
            last_fetched_at: None,
            workflows: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiRunInput {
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
    pub jobs_complete: bool,
    pub fetched_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiJobInput {
    pub job_id: i64,
    pub workflow_id: Option<i64>,
    pub event: String,
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub runner_profile: String,
    pub html_url: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub queued_at: Option<DateTime<Utc>>,
    pub first_observed_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub steps: Vec<CiStepRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiBaselineSample {
    pub conclusion: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
}

fn elapsed(start: DateTime<Utc>, end: DateTime<Utc>) -> Option<i64> {
    (end >= start).then(|| (end - start).num_seconds())
}

#[must_use]
pub fn normalize_runner_profile(labels: &[String]) -> String {
    let unique: BTreeSet<String> = labels
        .iter()
        .map(|label| label.trim().to_lowercase())
        .filter(|label| !label.is_empty() && !label.chars().any(char::is_control))
        .map(|label| label.chars().take(MAX_LABEL_CHARS).collect())
        .collect();
    unique
        .into_iter()
        .take(MAX_LABELS)
        .collect::<Vec<_>>()
        .join(",")
}

#[must_use]
pub fn classify_job_phase(status: &str, conclusion: Option<&str>) -> CiJobPhase {
    match status {
        "completed" if conclusion == Some("skipped") => CiJobPhase::Skipped,
        "completed" => CiJobPhase::Completed,
        "queued" | "requested" => CiJobPhase::Queued,
        "waiting" | "pending" => CiJobPhase::Waiting,
        "in_progress" => CiJobPhase::Running,
        _ => CiJobPhase::Unknown,
    }
}

/// Conservative queue wait: the basis says how exact the start anchor is.
#[must_use]
pub fn compute_wait(
    job: &CiJobInput,
    run_started_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> (Option<i64>, CiWaitBasis, CiWaitReason) {
    let phase = classify_job_phase(&job.status, job.conclusion.as_deref());
    if phase == CiJobPhase::Skipped {
        return (None, CiWaitBasis::Unavailable, CiWaitReason::Unknown);
    }
    let reason = if job.status == "waiting" {
        CiWaitReason::ApprovalOrProtection
    } else {
        CiWaitReason::Unknown
    };
    let pending = matches!(phase, CiJobPhase::Queued | CiJobPhase::Waiting);
    let anchor = job
        .queued_at
        .map(|at| (at, CiWaitBasis::ExactQueued))
        .or_else(|| job.created_at.map(|at| (at, CiWaitBasis::ApproxJobCreated)))
        .or_else(|| run_started_at.map(|at| (at, CiWaitBasis::ApproxRunStarted)))
        .or_else(|| pending.then_some((job.first_observed_at, CiWaitBasis::ApproxFirstObserved)));
    let end = job.started_at.or_else(|| pending.then_some(now));
    anchor
        .zip(end)
        .and_then(|((start, basis), end)| {
            elapsed(start, end).map(|seconds| (Some(seconds), basis, reason))
        })
        .unwrap_or((None, CiWaitBasis::Unavailable, reason))
}

#[must_use]
pub fn compute_run_seconds(
    phase: CiJobPhase,
    started_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<i64> {
    if matches!(
        phase,
        CiJobPhase::Skipped | CiJobPhase::Queued | CiJobPhase::Waiting
    ) {
        return None;
    }
    let start = started_at?;
    let end = completed_at.or_else(|| (phase == CiJobPhase::Running).then_some(now))?;
    elapsed(start, end)
}

/// Wall time covered by possibly overlapping intervals. Inverted intervals are ignored.
#[must_use]
pub fn union_duration_seconds(intervals: &[(DateTime<Utc>, DateTime<Utc>)]) -> Option<i64> {
    let mut sorted: Vec<_> = intervals
        .iter()
        .copied()
        .filter(|(start, end)| end >= start)
        .collect();
    sorted.sort_unstable();
    let mut remaining = sorted.into_iter();
    let (mut start, mut end) = remaining.next()?;
    let mut total = 0_i64;
    for (next_start, next_end) in remaining {
        if next_start <= end {
            end = end.max(next_end);
        } else {
            total = total.saturating_add((end - start).num_seconds());
            (start, end) = (next_start, next_end);
        }
    }
    Some(total.saturating_add((end - start).num_seconds()))
}

#[must_use]
pub fn compute_baseline(
    samples: &[CiBaselineSample],
    current_run_seconds: Option<i64>,
) -> CiJobBaselineView {
    let mut durations = Vec::new();
    let (mut failed_count, mut cancelled_count, mut skipped_count) = (0_u32, 0_u32, 0_u32);
    for sample in samples {
        match sample.conclusion.as_deref() {
            Some("success") => durations.extend(
                sample
                    .started_at
                    .zip(sample.completed_at)
                    .and_then(|(start, end)| elapsed(start, end)),
            ),
            Some("failure" | "timed_out" | "startup_failure") => {
                failed_count = failed_count.saturating_add(1);
            }
            Some("cancelled") => cancelled_count = cancelled_count.saturating_add(1),
            Some("skipped") => skipped_count = skipped_count.saturating_add(1),
            _ => {}
        }
    }
    durations.sort_unstable();
    let median_run_seconds = (durations.len() >= MIN_BASELINE_SAMPLES).then(|| {
        let middle = durations.len() / 2;
        if durations.len() % 2 == 0 {
            i64::midpoint(durations[middle - 1], durations[middle])
        } else {
            durations[middle]
        }
    });
    let deviation = match median_run_seconds {
        None => CiBaselineDeviation::InsufficientHistory,
        Some(median) => {
            let threshold = (median.saturating_mul(3) / 2).max(median.saturating_add(60));
            if current_run_seconds.is_some_and(|seconds| seconds > threshold) {
                CiBaselineDeviation::LongerThanUsual
            } else {
                CiBaselineDeviation::WithinUsualRange
            }
        }
    };
    CiJobBaselineView {
        window_days: BASELINE_WINDOW_DAYS,
        sample_size: u32::try_from(durations.len()).unwrap_or(u32::MAX),
        failed_count,
        cancelled_count,
        skipped_count,
        median_run_seconds,
        deviation,
    }
}

#[must_use]
pub fn classify_revision_scope(
    head_sha: &str,
    pr_head_sha: Option<&str>,
    event: &str,
    attempt: i64,
    latest_attempt: i64,
) -> CiRevisionScope {
    if event == "merge_group" {
        CiRevisionScope::MergeQueue
    } else if pr_head_sha != Some(head_sha) {
        CiRevisionScope::OlderCommit
    } else if attempt < latest_attempt {
        CiRevisionScope::PriorAttempt
    } else {
        CiRevisionScope::CurrentHead
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap_or_default()
    }

    fn job(status: &str, conclusion: Option<&str>) -> CiJobInput {
        CiJobInput {
            job_id: 1,
            workflow_id: Some(1),
            event: "pull_request".into(),
            name: "test".into(),
            status: status.into(),
            conclusion: conclusion.map(str::to_owned),
            runner_profile: String::new(),
            html_url: None,
            created_at: Some(at(0)),
            queued_at: None,
            first_observed_at: at(5),
            started_at: None,
            completed_at: None,
            steps: Vec::new(),
        }
    }

    fn sample(conclusion: &str, seconds: i64) -> CiBaselineSample {
        CiBaselineSample {
            conclusion: Some(conclusion.into()),
            started_at: Some(at(0)),
            completed_at: Some(at(seconds)),
        }
    }

    #[test]
    fn parallel_intervals_are_counted_once() {
        let intervals = [
            (at(50), at(150)),
            (at(0), at(100)),
            (at(150), at(160)),
            (at(300), at(310)),
        ];
        assert_eq!(union_duration_seconds(&intervals), Some(170));
        assert_eq!(union_duration_seconds(&[]), None);
        assert_eq!(union_duration_seconds(&[(at(2), at(1))]), None);
    }

    #[test]
    fn queued_and_waiting_jobs_wait_until_now() {
        let queued = job("queued", None);
        assert_eq!(
            compute_wait(&queued, None, at(30)),
            (
                Some(30),
                CiWaitBasis::ApproxJobCreated,
                CiWaitReason::Unknown
            )
        );
        let waiting = job("waiting", None);
        assert_eq!(
            compute_wait(&waiting, None, at(30)).2,
            CiWaitReason::ApprovalOrProtection
        );
        let mut exact = job("queued", None);
        exact.queued_at = Some(at(10));
        assert_eq!(
            compute_wait(&exact, None, at(30)).1,
            CiWaitBasis::ExactQueued
        );
    }

    #[test]
    fn missing_timestamps_fall_back_conservatively() {
        let mut queued = job("queued", None);
        queued.created_at = None;
        assert_eq!(
            compute_wait(&queued, None, at(30)),
            (
                Some(25),
                CiWaitBasis::ApproxFirstObserved,
                CiWaitReason::Unknown
            )
        );
        assert_eq!(
            compute_wait(&queued, Some(at(1)), at(30)).1,
            CiWaitBasis::ApproxRunStarted
        );
        let mut done = job("completed", Some("success"));
        done.created_at = None;
        assert_eq!(compute_wait(&done, None, at(30)).0, None);
        assert_eq!(
            compute_run_seconds(CiJobPhase::Completed, None, Some(at(9)), at(30)),
            None
        );
    }

    #[test]
    fn running_completed_and_skipped_durations() {
        let now = at(100);
        assert_eq!(
            compute_run_seconds(CiJobPhase::Running, Some(at(40)), None, now),
            Some(60)
        );
        assert_eq!(
            compute_run_seconds(CiJobPhase::Completed, Some(at(40)), Some(at(70)), now),
            Some(30)
        );
        assert_eq!(
            compute_run_seconds(CiJobPhase::Completed, Some(at(40)), None, now),
            None
        );
        assert_eq!(
            compute_run_seconds(CiJobPhase::Completed, Some(at(70)), Some(at(40)), now),
            None
        );
        let skipped = job("completed", Some("skipped"));
        assert_eq!(compute_wait(&skipped, None, now).0, None);
        assert_eq!(
            compute_run_seconds(CiJobPhase::Skipped, None, Some(at(1)), now),
            None
        );
    }

    #[test]
    fn skipped_jobs_and_steps_with_equal_timestamps_have_no_duration() {
        let now = at(100);
        let phase = classify_job_phase("completed", Some("skipped"));
        assert_eq!(
            compute_run_seconds(phase, Some(at(10)), Some(at(10)), now),
            None
        );
        let step = CiStepRecord {
            name: "deploy".into(),
            number: 1,
            status: "completed".into(),
            conclusion: Some("skipped".into()),
            started_at: Some(at(10)),
            completed_at: Some(at(10)),
        };
        assert_eq!(
            CiStepTimingView::from_record(step, now).duration_seconds,
            None
        );
    }

    #[test]
    fn revision_scopes() {
        let scope = |sha, event, attempt, latest| {
            classify_revision_scope(sha, Some("head"), event, attempt, latest)
        };
        assert_eq!(
            scope("head", "pull_request", 1, 2),
            CiRevisionScope::PriorAttempt
        );
        assert_eq!(
            scope("head", "pull_request", 2, 2),
            CiRevisionScope::CurrentHead
        );
        // A second run on the same SHA is its own latest attempt.
        assert_eq!(scope("head", "push", 1, 1), CiRevisionScope::CurrentHead);
        assert_eq!(
            scope("merge", "merge_group", 1, 1),
            CiRevisionScope::MergeQueue
        );
        assert_eq!(
            scope("old", "pull_request", 1, 1),
            CiRevisionScope::OlderCommit
        );
    }

    #[test]
    fn runner_profile_is_normalized() {
        let labels: Vec<String> = [
            " Ubuntu-24.04 ",
            "self-hosted",
            "",
            "a\u{7}b",
            "SELF-HOSTED",
        ]
        .map(str::to_owned)
        .to_vec();
        assert_eq!(
            normalize_runner_profile(&labels),
            "self-hosted,ubuntu-24.04"
        );
        let many: Vec<String> = (0..12).map(|n| format!("l{n:02}")).collect();
        assert_eq!(normalize_runner_profile(&many).split(',').count(), 8);
        assert_eq!(normalize_runner_profile(&["x".repeat(100)]).len(), 64);
    }

    #[test]
    fn baseline_median_and_deviation() {
        let mut samples = vec![sample("success", 100), sample("success", 300)];
        let short = compute_baseline(&samples, Some(1000));
        assert_eq!(short.median_run_seconds, None);
        assert_eq!(short.deviation, CiBaselineDeviation::InsufficientHistory);

        samples.push(sample("success", 200));
        samples.extend([
            sample("failure", 1),
            sample("cancelled", 2),
            sample("skipped", 0),
        ]);
        let odd = compute_baseline(&samples, Some(300));
        assert_eq!(odd.median_run_seconds, Some(200));
        assert_eq!(
            (
                odd.sample_size,
                odd.failed_count,
                odd.cancelled_count,
                odd.skipped_count
            ),
            (3, 1, 1, 1)
        );
        assert_eq!(odd.deviation, CiBaselineDeviation::WithinUsualRange);
        assert_eq!(
            compute_baseline(&samples, Some(301)).deviation,
            CiBaselineDeviation::LongerThanUsual
        );

        samples.push(sample("success", 400));
        assert_eq!(
            compute_baseline(&samples, None).median_run_seconds,
            Some(250)
        );
    }
}
