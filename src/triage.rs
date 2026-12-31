//! Pure, deterministic triage rules.

use chrono::{DateTime, Duration, Utc};

use crate::domain::{
    ArtifactFreshness, AttentionSide, BlockerKind, CheckSummaryState, Mergeability, PrState,
    RoleKind, TriageDecision, TriageSignal,
};

const STALE_DAYS: i64 = 7;

#[derive(Debug, Clone)]
pub struct CheckInput {
    /// Check-run identity; may be empty when unknown.
    pub id: String,
    pub name: String,
    pub provider: String,
    pub head_sha: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub is_required: Option<bool>,
    pub attempt: i64,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub url: Option<String>,
}

#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct TriageInput {
    pub state: PrState,
    pub is_draft: bool,
    pub mergeability: Mergeability,
    pub head_sha: Option<String>,
    pub pr_url: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_activity_at: Option<DateTime<Utc>>,
    pub last_human_activity_at: Option<DateTime<Utc>>,
    pub observed_at: DateTime<Utc>,
    pub in_merge_queue: bool,
    pub review_decision: Option<String>,
    pub approvals: u32,
    pub approvals_on_head: u32,
    pub changes_requested: u32,
    pub changes_requested_at: Option<DateTime<Utc>>,
    pub pushed_since_changes_requested: bool,
    pub unresolved_threads: u32,
    pub checks_observable: bool,
    pub checks: Vec<CheckInput>,
    /// When both role flags are false, the roles are derived from the view.
    pub viewer_is_author: bool,
    pub viewer_is_maintainer: bool,
    /// Why a stacked pull request cannot be merged yet.
    pub blocking_dependency: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ArtifactMetaInput {
    pub artifact_id: String,
    pub commit_oid: Option<String>,
}

/// Latest attempt of every check on the current head.
#[derive(Debug)]
pub struct CheckRollup<'a> {
    pub state: CheckSummaryState,
    pub total: u32,
    pub failed: Vec<&'a CheckInput>,
    pub pending: Vec<&'a CheckInput>,
}

/// The parts of a triage decision that list filtering and ordering need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct TriageSummary {
    pub primary_blocker: BlockerKind,
    pub attention_side: AttentionSide,
    pub has_review_required: bool,
    pub has_ready_candidate: bool,
    pub has_stale: bool,
    pub check_state: CheckSummaryState,
    pub checks_pending: u32,
}

fn count_u32(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

/// Run id from `https://github.com/<owner>/<repo>/actions/runs/<run_id>[/...][?...][#...]`.
fn actions_run_id(url: &str) -> Option<i64> {
    // The parser strips or rewrites some of these, so reject them first.
    if url
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return None;
    }
    // The literal prefix excludes other schemes and hosts, userinfo and any explicit port,
    // including `:443`, which the parser would silently drop.
    if !url.starts_with("https://github.com/") {
        return None;
    }
    let parsed = reqwest::Url::parse(url).ok()?;
    let mut parts = parsed.path_segments()?;
    let (owner, repo) = (parts.next()?, parts.next()?);
    if owner.is_empty() || repo.is_empty() || parts.next()? != "actions" || parts.next()? != "runs"
    {
        return None;
    }
    let run = parts.next()?;
    if !run.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    run.parse().ok().filter(|id| *id > 0)
}

/// Drops earlier attempts and repeated ids only within one (provider, name, Actions run).
/// Checks without an Actions run URL share one group per (provider, name).
/// The result does not depend on the input order.
fn latest_runs<'a>(checks: &'a [CheckInput], head: &str) -> Vec<&'a CheckInput> {
    let mut sorted: Vec<&CheckInput> = checks.iter().filter(|c| c.head_sha == head).collect();
    sorted.sort_by(|a, b| {
        (a.provider.as_str(), a.name.as_str())
            .cmp(&(b.provider.as_str(), b.name.as_str()))
            .then_with(|| (b.attempt, b.started_at, &b.id).cmp(&(a.attempt, a.started_at, &a.id)))
            .then_with(|| {
                (
                    &b.status,
                    &b.conclusion,
                    &b.url,
                    b.completed_at,
                    b.is_required,
                )
                    .cmp(&(
                        &a.status,
                        &a.conclusion,
                        &a.url,
                        a.completed_at,
                        a.is_required,
                    ))
            })
    });
    let mut kept: Vec<&CheckInput> = Vec::with_capacity(sorted.len());
    for check in sorted {
        let run_id = check.url.as_deref().and_then(actions_run_id);
        let superseded = kept
            .iter()
            .rev()
            .take_while(|k| k.provider == check.provider && k.name == check.name)
            .any(|k| {
                k.url.as_deref().and_then(actions_run_id) == run_id
                    && (k.attempt > check.attempt || (!check.id.is_empty() && k.id == check.id))
            });
        if !superseded {
            kept.push(check);
        }
    }
    kept
}

/// Rolls up checks for `head_sha` only; results from older SHAs are ignored.
/// Distinct runs that share a name are all counted, so a failure wins over a success.
#[must_use]
pub fn rollup_checks<'a>(
    checks: &'a [CheckInput],
    head_sha: Option<&str>,
    observable: bool,
) -> CheckRollup<'a> {
    let latest = head_sha.map_or_else(Vec::new, |head| latest_runs(checks, head));
    let mut failed = Vec::new();
    let mut pending = Vec::new();
    let mut success = false;
    let mut unknown = false;
    for check in latest.iter().copied() {
        if check.status != "completed" {
            pending.push(check);
            continue;
        }
        match check.conclusion.as_deref() {
            Some("success") => success = true,
            Some("neutral" | "skipped") => {}
            Some(
                "failure" | "timed_out" | "cancelled" | "action_required" | "startup_failure"
                | "error",
            ) => failed.push(check),
            _ => unknown = true,
        }
    }
    let state = if head_sha.is_none() {
        CheckSummaryState::Unknown
    } else if !failed.is_empty() {
        CheckSummaryState::Failure
    } else if !pending.is_empty() {
        CheckSummaryState::Pending
    } else if !observable || unknown {
        CheckSummaryState::Unknown
    } else if success {
        CheckSummaryState::Success
    } else if latest.is_empty() {
        CheckSummaryState::None
    } else {
        CheckSummaryState::Neutral
    };
    CheckRollup {
        state,
        total: count_u32(latest.len()),
        failed,
        pending,
    }
}

/// Lower is more urgent: required, then unknown, then optional.
const fn failure_rank(is_required: Option<bool>) -> (u8, &'static str) {
    match is_required {
        Some(true) => (20, "required"),
        None => (25, "requirement unknown"),
        Some(false) => (45, "optional"),
    }
}

fn signal(
    kind: BlockerKind,
    attention_side: AttentionSide,
    reason_text: String,
    evidence_source: &str,
    evidence_at: Option<DateTime<Utc>>,
    action_label: &str,
    action_url: String,
) -> TriageSignal {
    TriageSignal {
        kind,
        attention_side,
        reason_text,
        evidence_source: evidence_source.to_owned(),
        evidence_at,
        action_label: action_label.to_owned(),
        action_url: Some(action_url),
    }
}

fn decision(signals: Vec<TriageSignal>, fallback: TriageSignal) -> TriageDecision {
    let primary = signals.first().cloned().unwrap_or(fallback);
    TriageDecision {
        primary_blocker: primary.kind,
        attention_side: primary.attention_side,
        reason_text: primary.reason_text,
        evidence_source: primary.evidence_source,
        evidence_at: primary.evidence_at,
        action_label: primary.action_label,
        action_url: primary.action_url,
        all_signals: signals,
    }
}

const fn side(mine: bool) -> AttentionSide {
    if mine {
        AttentionSide::NeedsMyAttention
    } else {
        AttentionSide::WaitingOnOther
    }
}

/// The single signal of a pull request that is no longer open.
const fn done_outcome(state: PrState) -> (BlockerKind, &'static str) {
    if matches!(state, PrState::Merged) {
        (BlockerKind::Merged, "Pull request is merged")
    } else {
        (BlockerKind::Closed, "Pull request is closed without merge")
    }
}

/// A matched rule, with the data needed to describe it.
#[derive(Clone, Copy)]
enum Rule<'a> {
    Draft {
        is_author: bool,
    },
    MergeConflict,
    CiFailed {
        first: &'a CheckInput,
        requirement: &'static str,
    },
    ChangesRequested {
        pushed: bool,
    },
    UnresolvedThreads,
    CiPending {
        first: &'a CheckInput,
    },
    ReviewRequired {
        outdated_approval: bool,
        required: bool,
    },
    Dependency(&'a str),
    MergeQueue,
    MergeabilityUnknown,
    ChecksUnknown,
    ReadyCandidate,
    NoChecks,
    Stale {
        last: DateTime<Utc>,
        days: i64,
    },
}

/// The only place where the rules for open pull requests live. Calls `emit` with
/// the rank, kind, side and rule of every match, in a fixed order. Never allocates.
#[allow(clippy::too_many_lines)]
fn evaluate<'a>(
    input: &'a TriageInput,
    view: RoleKind,
    now: DateTime<Utc>,
    rollup: &CheckRollup<'a>,
    mut emit: impl FnMut(u8, BlockerKind, AttentionSide, Rule<'a>),
) {
    let (is_author, is_maintainer) = if input.viewer_is_author || input.viewer_is_maintainer {
        (input.viewer_is_author, input.viewer_is_maintainer)
    } else {
        (view == RoleKind::Authored, view == RoleKind::Maintainer)
    };
    let author_side = side(is_author);
    // Nobody is ever asked to review their own pull request.
    let review_side = side(!is_author);
    let merge_side = side(is_maintainer);

    let mut blocked = false;
    let mut block = |rank: u8, kind: BlockerKind, owner: AttentionSide, rule: Rule<'a>| {
        blocked = true;
        emit(rank, kind, owner, rule);
    };

    if input.is_draft {
        block(
            0,
            BlockerKind::Draft,
            author_side,
            Rule::Draft { is_author },
        );
    }

    if input.mergeability == Mergeability::Conflicting {
        block(
            10,
            BlockerKind::MergeConflict,
            author_side,
            Rule::MergeConflict,
        );
    }

    if let Some(first) = rollup
        .failed
        .iter()
        .copied()
        .min_by_key(|c| failure_rank(c.is_required).0)
    {
        let (rank, requirement) = failure_rank(first.is_required);
        block(
            rank,
            BlockerKind::CiFailed,
            author_side,
            Rule::CiFailed { first, requirement },
        );
    }

    if input.changes_requested > 0 || input.review_decision.as_deref() == Some("CHANGES_REQUESTED")
    {
        let pushed = input.pushed_since_changes_requested;
        let owner = if pushed { review_side } else { author_side };
        block(
            30,
            BlockerKind::ChangesRequested,
            owner,
            Rule::ChangesRequested { pushed },
        );
    }

    if input.unresolved_threads > 0 {
        block(
            40,
            BlockerKind::UnresolvedThreads,
            author_side,
            Rule::UnresolvedThreads,
        );
    }

    if let Some(first) = rollup.pending.first().copied() {
        block(
            50,
            BlockerKind::CiPending,
            AttentionSide::WaitingOnOther,
            Rule::CiPending { first },
        );
    }

    let decision_text = input.review_decision.as_deref();
    let required = decision_text == Some("REVIEW_REQUIRED");
    let unreviewed = decision_text != Some("APPROVED")
        && decision_text != Some("CHANGES_REQUESTED")
        && input.approvals == 0
        && input.changes_requested == 0;
    let outdated_approval =
        decision_text != Some("APPROVED") && input.approvals > 0 && input.approvals_on_head == 0;
    if !input.is_draft && (required || unreviewed || outdated_approval) {
        block(
            55,
            BlockerKind::ReviewRequired,
            review_side,
            Rule::ReviewRequired {
                outdated_approval,
                required,
            },
        );
    }

    if let Some(dependency) = &input.blocking_dependency {
        block(
            58,
            BlockerKind::Unknown,
            author_side,
            Rule::Dependency(dependency),
        );
    }

    if input.in_merge_queue {
        block(
            60,
            BlockerKind::MergeQueue,
            AttentionSide::WaitingOnOther,
            Rule::MergeQueue,
        );
    }

    if input.mergeability == Mergeability::Unknown {
        block(
            70,
            BlockerKind::Unknown,
            AttentionSide::None,
            Rule::MergeabilityUnknown,
        );
    }

    if rollup.state == CheckSummaryState::Unknown {
        block(
            72,
            BlockerKind::Unknown,
            AttentionSide::None,
            Rule::ChecksUnknown,
        );
    }

    // Only blocking signals precede this point; informational ones are added below.
    // `CheckSummaryState::None` is only reported when checks are observable.
    let approved = decision_text == Some("APPROVED") || input.approvals_on_head > 0;
    if !blocked
        && approved
        && input.mergeability == Mergeability::Mergeable
        && matches!(
            rollup.state,
            CheckSummaryState::Success | CheckSummaryState::Neutral | CheckSummaryState::None
        )
    {
        emit(
            80,
            BlockerKind::ReadyCandidate,
            merge_side,
            Rule::ReadyCandidate,
        );
    }

    if rollup.state == CheckSummaryState::None {
        emit(
            85,
            BlockerKind::NoChecks,
            AttentionSide::None,
            Rule::NoChecks,
        );
    }

    let last = input.last_human_activity_at.unwrap_or(input.created_at);
    if now - last > Duration::days(STALE_DAYS) {
        let days = (now - last).num_days();
        emit(
            90,
            BlockerKind::Stale,
            AttentionSide::None,
            Rule::Stale { last, days },
        );
    }
}

/// Turns matched rules into full signals.
struct Renderer<'a> {
    input: &'a TriageInput,
    checks_url: String,
    files_url: String,
    short_head: String,
    failed_count: usize,
    pending_count: usize,
}

impl Renderer<'_> {
    #[allow(clippy::too_many_lines)]
    fn render(&self, kind: BlockerKind, owner: AttentionSide, rule: Rule<'_>) -> TriageSignal {
        let input = self.input;
        let short_head = &self.short_head;
        let url = || input.pr_url.clone();
        let observed = Some(input.observed_at);
        let (text, source, at, label, action_url) = match rule {
            Rule::Draft { is_author } => {
                let text = if is_author {
                    "Your PR is a draft; mark it ready when it is"
                } else {
                    "Draft: waiting for the author to mark it ready"
                };
                (
                    text.to_owned(),
                    "pull_request.is_draft",
                    observed,
                    "Open PR",
                    url(),
                )
            }
            Rule::MergeConflict => (
                format!("Merge conflict on HEAD {short_head}"),
                "pull_request.mergeable",
                observed,
                "Resolve conflict",
                url(),
            ),
            Rule::CiFailed { first, requirement } => (
                format!(
                    "{} ({requirement}) failed on HEAD {short_head}; {} failed check(s)",
                    first.name, self.failed_count
                ),
                "check_runs",
                first.completed_at,
                "Open check",
                first.url.clone().unwrap_or_else(|| self.checks_url.clone()),
            ),
            Rule::ChangesRequested { pushed } => {
                let suffix = if pushed {
                    "; new commits were pushed since, re-review pending"
                } else {
                    ""
                };
                (
                    format!("Changes requested{suffix}"),
                    "pull_request_reviews",
                    input.changes_requested_at,
                    "Open review",
                    url(),
                )
            }
            Rule::UnresolvedThreads => (
                format!("{} unresolved review thread(s)", input.unresolved_threads),
                "review_threads",
                observed,
                "Open threads",
                self.files_url.clone(),
            ),
            Rule::CiPending { first } => (
                format!(
                    "{} check(s) pending on HEAD {short_head}",
                    self.pending_count
                ),
                "check_runs",
                observed,
                "Open checks",
                first.url.clone().unwrap_or_else(|| self.checks_url.clone()),
            ),
            Rule::ReviewRequired {
                outdated_approval,
                required,
            } => {
                let text = if outdated_approval {
                    format!(
                        "Re-review of HEAD {short_head} needed: approval is for an older commit"
                    )
                } else if required {
                    "GitHub reports that a review is required".to_owned()
                } else {
                    "No approving review on the visible history".to_owned()
                };
                (
                    text,
                    "pull_request.review_decision",
                    observed,
                    "Review changes",
                    self.files_url.clone(),
                )
            }
            Rule::Dependency(dependency) => (
                format!("Stacked pull request is blocked: {dependency}"),
                "dependency_edges",
                observed,
                "Open PR",
                url(),
            ),
            Rule::MergeQueue => (
                "In the merge queue".to_owned(),
                "merge_queue_entry",
                observed,
                "Open PR",
                url(),
            ),
            Rule::MergeabilityUnknown => (
                "Mergeability is not yet known".to_owned(),
                "pull_request.mergeable",
                observed,
                "Open PR",
                url(),
            ),
            Rule::ChecksUnknown => (
                "Check status cannot be established".to_owned(),
                "check_runs",
                observed,
                "Open checks",
                self.checks_url.clone(),
            ),
            Rule::ReadyCandidate => (
                format!(
                    "Visible gates pass on HEAD {short_head}; GitHub may still refuse the merge"
                ),
                "reviews+check_runs+mergeable",
                observed,
                "Open PR",
                url(),
            ),
            Rule::NoChecks => (
                format!("No checks reported for HEAD {short_head}"),
                "check_runs",
                observed,
                "Open checks",
                self.checks_url.clone(),
            ),
            Rule::Stale { last, days } => (
                format!("No human activity for {days} days"),
                "pull_request.human_activity",
                Some(last),
                "Open PR",
                url(),
            ),
        };
        signal(kind, owner, text, source, at, label, action_url)
    }
}

/// Evaluates every objective signal and picks one primary blocker.
#[must_use]
pub fn compute_triage(input: &TriageInput, view: RoleKind, now: DateTime<Utc>) -> TriageDecision {
    compute_triage_with_rollup(input, view, now).0
}

/// Like [`compute_triage`], but also returns the check rollup it was based on.
#[must_use]
pub fn compute_triage_with_rollup<'a>(
    input: &'a TriageInput,
    view: RoleKind,
    now: DateTime<Utc>,
) -> (TriageDecision, CheckRollup<'a>) {
    let rollup: CheckRollup<'a> = rollup_checks(
        &input.checks,
        input.head_sha.as_deref(),
        input.checks_observable,
    );
    let url = input.pr_url.clone();
    let observed = Some(input.observed_at);

    if input.state != PrState::Open {
        let (kind, text) = done_outcome(input.state);
        let done = signal(
            kind,
            AttentionSide::None,
            text.to_owned(),
            "pull_request.state",
            Some(input.updated_at),
            "Open PR",
            url,
        );
        return (decision(vec![done.clone()], done), rollup);
    }

    let renderer = Renderer {
        input,
        checks_url: format!("{url}/checks"),
        files_url: format!("{url}/files"),
        short_head: input
            .head_sha
            .as_deref()
            .map_or_else(|| "unknown".to_owned(), |s| s.chars().take(8).collect()),
        failed_count: rollup.failed.len(),
        pending_count: rollup.pending.len(),
    };
    let mut ranked: Vec<(u8, TriageSignal)> = Vec::new();
    evaluate(input, view, now, &rollup, |rank, kind, owner, rule| {
        ranked.push((rank, renderer.render(kind, owner, rule)));
    });

    ranked.sort_by_key(|(rank, _)| *rank);
    let fallback = signal(
        BlockerKind::Unknown,
        AttentionSide::None,
        "Not enough data to determine the next step".to_owned(),
        "pull_request",
        observed,
        "Open PR",
        url,
    );
    let signals: Vec<TriageSignal> = ranked.into_iter().map(|(_, s)| s).collect();
    if signals.is_empty() {
        return (decision(vec![fallback.clone()], fallback), rollup);
    }
    (decision(signals, fallback), rollup)
}

/// The same rules as [`compute_triage_with_rollup`], without building any text.
#[must_use]
pub fn compute_triage_summary(
    input: &TriageInput,
    view: RoleKind,
    now: DateTime<Utc>,
) -> TriageSummary {
    let rollup = rollup_checks(
        &input.checks,
        input.head_sha.as_deref(),
        input.checks_observable,
    );
    let mut summary = TriageSummary {
        primary_blocker: BlockerKind::Unknown,
        attention_side: AttentionSide::None,
        has_review_required: false,
        has_ready_candidate: false,
        has_stale: false,
        check_state: rollup.state,
        checks_pending: count_u32(rollup.pending.len()),
    };
    if input.state != PrState::Open {
        summary.primary_blocker = done_outcome(input.state).0;
        return summary;
    }

    let mut best: Option<u8> = None;
    evaluate(input, view, now, &rollup, |rank, kind, owner, _| {
        match kind {
            BlockerKind::ReviewRequired => summary.has_review_required = true,
            BlockerKind::ReadyCandidate => summary.has_ready_candidate = true,
            BlockerKind::Stale => summary.has_stale = true,
            _ => {}
        }
        // Strictly lower, to match the first element of a stable sort by rank.
        if best.is_none_or(|current| rank < current) {
            best = Some(rank);
            summary.primary_blocker = kind;
            summary.attention_side = owner;
        }
    });
    summary
}

/// Freshness from aggregate counts (used by the list query).
#[must_use]
pub fn freshness_from_counts(
    head_known: bool,
    coverage_complete: bool,
    total: u32,
    matching_head: u32,
    bound: u32,
) -> ArtifactFreshness {
    if !head_known {
        ArtifactFreshness::Unknown
    } else if matching_head > 0 {
        ArtifactFreshness::Current
    } else if !coverage_complete {
        ArtifactFreshness::Unknown
    } else if total == 0 {
        ArtifactFreshness::Empty
    } else if bound > 0 {
        ArtifactFreshness::Stale
    } else {
        ArtifactFreshness::Unbound
    }
}

#[must_use]
pub fn compute_artifact_freshness(
    head_sha: Option<&str>,
    coverage_complete: bool,
    versions: &[ArtifactMetaInput],
) -> ArtifactFreshness {
    let matching = versions
        .iter()
        .filter(|v| head_sha.is_some() && v.commit_oid.as_deref() == head_sha)
        .count();
    let bound = versions.iter().filter(|v| v.commit_oid.is_some()).count();
    freshness_from_counts(
        head_sha.is_some(),
        coverage_complete,
        count_u32(versions.len()),
        count_u32(matching),
        count_u32(bound),
    )
}

/// Compares the pull request watermark with the seen watermark. Both timestamps come
/// from the source data, so the local clock plays no part.
#[must_use]
pub fn is_unread(
    version: i64,
    last_meaningful_event_at: Option<DateTime<Utc>>,
    seen_version: Option<i64>,
    seen_event_at: Option<DateTime<Utc>>,
) -> bool {
    seen_version.is_none_or(|seen| version > seen)
        || last_meaningful_event_at
            .is_some_and(|event| seen_event_at.is_none_or(|seen| event > seen))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap()
    }

    fn check(sha: &str, conclusion: &str) -> CheckInput {
        CheckInput {
            id: "run-1".into(),
            name: "build".into(),
            provider: "gha".into(),
            head_sha: sha.into(),
            status: "completed".into(),
            conclusion: Some(conclusion.into()),
            is_required: Some(true),
            attempt: 1,
            started_at: Some(now()),
            completed_at: Some(now()),
            url: None,
        }
    }

    fn base() -> TriageInput {
        TriageInput {
            state: PrState::Open,
            is_draft: false,
            mergeability: Mergeability::Mergeable,
            head_sha: Some("new".into()),
            pr_url: "https://github.com/o/r/pull/1".into(),
            created_at: now(),
            updated_at: now(),
            last_activity_at: Some(now()),
            last_human_activity_at: Some(now()),
            observed_at: now(),
            in_merge_queue: false,
            review_decision: Some("APPROVED".into()),
            approvals: 1,
            approvals_on_head: 1,
            changes_requested: 0,
            changes_requested_at: None,
            pushed_since_changes_requested: false,
            unresolved_threads: 0,
            checks_observable: true,
            checks: vec![check("new", "success")],
            viewer_is_author: false,
            viewer_is_maintainer: false,
            blocking_dependency: None,
        }
    }

    #[test]
    fn summary_matches_full_triage() {
        let cases: &[fn(&mut TriageInput)] = &[
            |_| {},
            |i| i.is_draft = true,
            |i| i.mergeability = Mergeability::Conflicting,
            |i| i.mergeability = Mergeability::Unknown,
            |i| i.checks = vec![check("new", "failure")],
            |i| {
                let mut optional = check("new", "failure");
                optional.is_required = Some(false);
                i.checks = vec![optional];
            },
            |i| {
                let mut pending = check("new", "success");
                pending.status = "in_progress".into();
                pending.conclusion = None;
                i.checks = vec![pending];
            },
            |i| i.checks = vec![check("new", "mystery")],
            |i| i.checks = Vec::new(),
            |i| i.checks_observable = false,
            |i| i.head_sha = None,
            |i| {
                i.changes_requested = 1;
                i.review_decision = Some("CHANGES_REQUESTED".into());
            },
            |i| {
                i.changes_requested = 1;
                i.pushed_since_changes_requested = true;
                i.review_decision = Some("CHANGES_REQUESTED".into());
            },
            |i| i.unresolved_threads = 3,
            |i| {
                i.review_decision = Some("REVIEW_REQUIRED".into());
                i.approvals_on_head = 0;
            },
            |i| {
                i.review_decision = None;
                i.approvals_on_head = 0;
            },
            |i| i.in_merge_queue = true,
            |i| i.last_human_activity_at = Some(now() - Duration::days(30)),
            |i| {
                i.last_human_activity_at = None;
                i.created_at = now() - Duration::days(30);
                i.mergeability = Mergeability::Conflicting;
            },
            |i| i.state = PrState::Merged,
            |i| i.state = PrState::Closed,
            |i| {
                i.viewer_is_author = true;
                i.viewer_is_maintainer = true;
                i.unresolved_threads = 1;
            },
            |i| i.blocking_dependency = Some("parent pull request is still open".into()),
        ];
        for (index, mutate) in cases.iter().enumerate() {
            let mut input = base();
            mutate(&mut input);
            for view in [RoleKind::Maintainer, RoleKind::Authored] {
                let (full, rollup) = compute_triage_with_rollup(&input, view, now());
                let has = |kind| full.all_signals.iter().any(|s| s.kind == kind);
                let expected = TriageSummary {
                    primary_blocker: full.primary_blocker,
                    attention_side: full.attention_side,
                    has_review_required: has(BlockerKind::ReviewRequired),
                    has_ready_candidate: has(BlockerKind::ReadyCandidate),
                    has_stale: has(BlockerKind::Stale),
                    check_state: rollup.state,
                    checks_pending: count_u32(rollup.pending.len()),
                };
                assert_eq!(
                    compute_triage_summary(&input, view, now()),
                    expected,
                    "case {index}"
                );
            }
        }
    }

    #[test]
    fn green_and_approved_is_ready() {
        let d = compute_triage(&base(), RoleKind::Maintainer, now());
        assert_eq!(d.primary_blocker, BlockerKind::ReadyCandidate);
    }

    #[test]
    fn old_green_is_not_transferred() {
        let mut input = base();
        input.checks = vec![check("old", "success")];
        assert_eq!(
            rollup_checks(&input.checks, Some("new"), true).state,
            CheckSummaryState::None
        );
        let d = compute_triage(&input, RoleKind::Maintainer, now());
        assert!(
            d.all_signals
                .iter()
                .any(|s| s.kind == BlockerKind::NoChecks)
        );
    }

    #[test]
    fn open_dependency_is_not_ready() {
        let mut input = base();
        input.blocking_dependency = Some("parent pull request is still open".into());
        let d = compute_triage(&input, RoleKind::Maintainer, now());
        assert!(
            d.all_signals
                .iter()
                .all(|s| s.kind != BlockerKind::ReadyCandidate)
        );
    }

    #[test]
    fn changes_requested_flips_by_view() {
        let mut input = base();
        input.changes_requested = 1;
        input.review_decision = Some("CHANGES_REQUESTED".into());
        let m = compute_triage(&input, RoleKind::Maintainer, now());
        let a = compute_triage(&input, RoleKind::Authored, now());
        assert_eq!(m.attention_side, AttentionSide::WaitingOnOther);
        assert_eq!(a.attention_side, AttentionSide::NeedsMyAttention);

        input.pushed_since_changes_requested = true;
        let m = compute_triage(&input, RoleKind::Maintainer, now());
        let a = compute_triage(&input, RoleKind::Authored, now());
        assert_eq!(m.attention_side, AttentionSide::NeedsMyAttention);
        assert_eq!(a.attention_side, AttentionSide::WaitingOnOther);
    }

    #[test]
    fn all_signals_are_kept() {
        let mut input = base();
        input.mergeability = Mergeability::Conflicting;
        input.unresolved_threads = 2;
        input.checks = vec![check("new", "failure")];
        let d = compute_triage(&input, RoleKind::Authored, now());
        assert_eq!(d.primary_blocker, BlockerKind::MergeConflict);
        assert_eq!(d.all_signals.len(), 3);
    }

    #[test]
    fn rerun_supersedes_failure() {
        let mut retry = check("new", "success");
        retry.id = "run-2".into();
        retry.attempt = 2;
        let checks = [check("new", "failure"), retry];
        assert_eq!(
            rollup_checks(&checks, Some("new"), true).state,
            CheckSummaryState::Success
        );
    }

    #[test]
    fn distinct_runs_with_one_name_keep_the_failure() {
        let mut other = check("new", "failure");
        other.id = "run-2".into();
        let mut checks = [check("new", "success"), other];
        for _ in 0..2 {
            let rollup = rollup_checks(&checks, Some("new"), true);
            assert_eq!(rollup.state, CheckSummaryState::Failure);
            assert_eq!(rollup.total, 2);
            checks.reverse();
        }
    }

    #[test]
    fn unreadable_checks_are_unknown_not_none() {
        assert_eq!(
            rollup_checks(&[], Some("new"), false).state,
            CheckSummaryState::Unknown
        );
    }

    #[test]
    fn merged_needs_nobody() {
        let mut input = base();
        input.state = PrState::Merged;
        let d = compute_triage(&input, RoleKind::Authored, now());
        assert_eq!(d.primary_blocker, BlockerKind::Merged);
        assert_eq!(d.attention_side, AttentionSide::None);
    }

    #[test]
    fn five_artifact_states() {
        let v = |oid: Option<&str>| ArtifactMetaInput {
            artifact_id: "a".into(),
            commit_oid: oid.map(str::to_owned),
        };
        let f = compute_artifact_freshness;
        assert_eq!(
            f(Some("h"), true, &[v(Some("x")), v(Some("h"))]),
            ArtifactFreshness::Current
        );
        assert_eq!(
            f(Some("h"), true, &[v(Some("x"))]),
            ArtifactFreshness::Stale
        );
        assert_eq!(f(Some("h"), true, &[v(None)]), ArtifactFreshness::Unbound);
        assert_eq!(f(Some("h"), false, &[]), ArtifactFreshness::Unknown);
        assert_eq!(f(Some("h"), true, &[]), ArtifactFreshness::Empty);
    }

    fn run_check(run_id: i64, attempt: i64, conclusion: &str) -> CheckInput {
        let mut run = check("new", conclusion);
        run.id = format!("{run_id}-{attempt}");
        run.attempt = attempt;
        run.url = Some(format!(
            "https://github.com/o/r/actions/runs/{run_id}/job/{attempt}"
        ));
        run
    }

    #[test]
    fn later_attempt_of_another_run_keeps_the_failure() {
        let mut checks = [run_check(100, 2, "success"), run_check(101, 1, "failure")];
        for _ in 0..2 {
            let rollup = rollup_checks(&checks, Some("new"), true);
            assert_eq!(rollup.state, CheckSummaryState::Failure);
            assert_eq!(rollup.total, 2);
            checks.reverse();
        }
    }

    #[test]
    fn later_attempt_of_the_same_run_supersedes_the_failure() {
        let mut checks = [run_check(100, 1, "failure"), run_check(100, 2, "success")];
        for _ in 0..2 {
            let rollup = rollup_checks(&checks, Some("new"), true);
            assert_eq!(rollup.state, CheckSummaryState::Success);
            assert_eq!(rollup.total, 1);
            checks.reverse();
        }
    }

    #[test]
    fn actions_run_id_ignores_query_and_fragment() {
        for suffix in [
            "",
            "?check_suite_focus=true",
            "#summary",
            "/job/7?pr=1#step:2:3",
        ] {
            let url = format!("https://github.com/o/r/actions/runs/101{suffix}");
            assert_eq!(actions_run_id(&url), Some(101), "{url}");
        }
    }

    #[test]
    fn actions_run_id_rejects_malformed_urls() {
        for url in [
            "http://github.com/o/r/actions/runs/101",
            "https://user@github.com/o/r/actions/runs/101",
            "https://@github.com/o/r/actions/runs/101",
            "https://github.com:443/o/r/actions/runs/101",
            "https://github.com:8443/o/r/actions/runs/101",
            "https://example.com/o/r/actions/runs/101",
            "https://github.com.example.com/o/r/actions/runs/101",
            "https://github.com/o/r/actions/runs/101\n",
            "https://github.com/o/r/actions/runs/1\t01",
            "https://github.com/o/r/actions/runs/101?q=a b",
            "https://github.com/o/r/actions/runs\\101",
            "https://github.com//r/actions/runs/101",
            "https://github.com/o/r/actions/runs/",
            "https://github.com/o/r/actions/runs/0",
            "https://github.com/o/r/actions/runs/+101",
            "https://github.com/o/r/actions/runs/101abc",
            "https://github.com/o/r/actions/runs/99999999999999999999",
            "https://github.com/o/r/pull/101",
        ] {
            assert_eq!(actions_run_id(url), None, "{url:?}");
        }
    }

    #[test]
    fn distinct_runs_with_query_strings_keep_the_failure() {
        let mut passed = run_check(100, 2, "success");
        passed.url = Some("https://github.com/o/r/actions/runs/100?check_suite_focus=true".into());
        let mut failed = run_check(101, 1, "failure");
        failed.url = Some("https://github.com/o/r/actions/runs/101#summary".into());
        let mut checks = [passed, failed];
        for _ in 0..2 {
            let rollup = rollup_checks(&checks, Some("new"), true);
            assert_eq!(rollup.state, CheckSummaryState::Failure);
            assert_eq!(rollup.total, 2);
            checks.reverse();
        }
    }

    #[test]
    fn unread_rules() {
        let later = now() + Duration::seconds(1);
        assert!(is_unread(1, Some(later), Some(1), Some(now())));
        assert!(!is_unread(1, Some(now()), Some(1), Some(later)));
        assert!(is_unread(2, Some(now()), Some(1), Some(later)));
        assert!(is_unread(1, None, None, None));
        assert!(!is_unread(1, None, Some(1), None));
    }
}
