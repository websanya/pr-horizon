//! Domain enums and API payloads. JSON field names are `snake_case`.
#![allow(clippy::struct_excessive_bools)]

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

macro_rules! str_enum {
    ($name:ident, fallback $fb:ident, { $($var:ident => $wire:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name {
            $( #[serde(rename = $wire)] $var, )+
        }

        impl $name {
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $( Self::$var => $wire, )+
                }
            }

            /// Parses a stored value; unrecognised input maps to the conservative fallback.
            #[must_use]
            pub fn from_wire(value: &str) -> Self {
                match value {
                    $( $wire => Self::$var, )+
                    _ => Self::$fb,
                }
            }
        }
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleKind {
    Maintainer,
    #[serde(alias = "mine")]
    Authored,
}

impl RoleKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Maintainer => "maintainer",
            Self::Authored => "authored",
        }
    }
}

str_enum!(ScopeReason, fallback Excluded, {
    Owned => "owned", Admin => "admin", Maintain => "maintain", WriteOptIn => "write_opt_in",
    Manual => "manual", Triage => "triage", Read => "read", Excluded => "excluded",
});
str_enum!(RepoPermission, fallback Unknown, {
    Admin => "admin", Maintain => "maintain", Write => "write", Triage => "triage",
    Read => "read", Unknown => "unknown",
});
str_enum!(PrState, fallback Open, { Open => "open", Closed => "closed", Merged => "merged" });
str_enum!(Mergeability, fallback Unknown, {
    Mergeable => "mergeable", Conflicting => "conflicting", Unknown => "unknown",
});
str_enum!(CheckSummaryState, fallback Unknown, {
    Success => "success", Failure => "failure", Pending => "pending", Neutral => "neutral",
    None => "none", Unknown => "unknown",
});
str_enum!(ArtifactFreshness, fallback Unknown, {
    Current => "current", Stale => "stale", Unbound => "unbound", Unknown => "unknown",
    Empty => "empty",
});
str_enum!(BlockerKind, fallback Unknown, {
    Draft => "draft", MergeConflict => "merge_conflict", CiFailed => "ci_failed",
    ChangesRequested => "changes_requested", UnresolvedThreads => "unresolved_threads",
    CiPending => "ci_pending", ReviewRequired => "review_required", MergeQueue => "merge_queue",
    ReadyCandidate => "ready_candidate", NoChecks => "no_checks", Stale => "stale",
    Unknown => "unknown", Closed => "closed", Merged => "merged",
});
str_enum!(AttentionSide, fallback None, {
    NeedsMyAttention => "needs_my_attention", WaitingOnOther => "waiting_on_other", None => "none",
});
str_enum!(DependencyKind, fallback BranchHeuristic, {
    Verified => "verified", BranchHeuristic => "branch_heuristic", Cycle => "cycle",
    DeletedBranch => "deleted_branch", InvisibleParent => "invisible_parent",
});
str_enum!(IssueLinkKind, fallback Mention, {
    Closing => "closing", Mention => "mention", CrossReference => "cross_reference",
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageSignal {
    pub kind: BlockerKind,
    pub attention_side: AttentionSide,
    pub reason_text: String,
    pub evidence_source: String,
    pub evidence_at: Option<DateTime<Utc>>,
    pub action_label: String,
    pub action_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageDecision {
    pub primary_blocker: BlockerKind,
    pub attention_side: AttentionSide,
    pub reason_text: String,
    pub evidence_source: String,
    pub evidence_at: Option<DateTime<Utc>>,
    pub action_label: String,
    pub action_url: Option<String>,
    pub all_signals: Vec<TriageSignal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeResponse {
    pub account_id: String,
    pub login: String,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
    pub auth_mode: String,
    pub last_sync_at: Option<DateTime<Utc>>,
    pub coverage_complete: bool,
    pub maintainer_open: u32,
    pub authored_open: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScopeItem {
    pub repo_id: String,
    pub full_name: String,
    pub owner: String,
    pub name: String,
    pub visibility: String,
    pub is_archived: bool,
    pub is_fork: bool,
    pub permission: RepoPermission,
    pub reason: ScopeReason,
    pub included: bool,
    pub manual_override: Option<bool>,
    pub write_opt_in: bool,
    pub open_pr_count: u32,
    pub checked_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrListItem {
    pub id: String,
    pub repo_id: String,
    pub repo_full_name: String,
    pub number: i64,
    pub title: String,
    pub url: String,
    pub author_login: String,
    pub author_is_bot: bool,
    pub state: PrState,
    pub is_draft: bool,
    pub base_ref: String,
    pub head_ref: String,
    pub head_repo_full_name: Option<String>,
    pub head_sha: Option<String>,
    pub labels: Vec<String>,
    pub additions: i64,
    pub deletions: i64,
    pub changed_files: i64,
    pub commits: i64,
    pub roles: Vec<RoleKind>,
    pub review_decision: Option<String>,
    pub approvals: u32,
    pub changes_requested: u32,
    pub unresolved_threads: u32,
    pub outdated_threads: u32,
    pub check_state: CheckSummaryState,
    pub checks_failed: u32,
    pub checks_pending: u32,
    pub checks_total: u32,
    pub mergeability: Mergeability,
    pub artifact_freshness: ArtifactFreshness,
    pub issue_count: u32,
    pub dependency_count: u32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_human_activity_at: Option<DateTime<Utc>>,
    pub last_activity_at: Option<DateTime<Utc>>,
    pub unread: bool,
    pub pinned: bool,
    pub snoozed: bool,
    pub version: i64,
    pub triage: TriageDecision,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BucketCounts {
    pub total_open: u32,
    pub needs_attention: u32,
    pub waiting_on_other: u32,
    pub review: u32,
    pub ci_failed: u32,
    pub ci_pending: u32,
    pub ready_candidate: u32,
    pub stale: u32,
    pub drafts: u32,
    pub unread: u32,
    pub pinned: u32,
    pub snoozed: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrListResponse {
    pub items: Vec<PrListItem>,
    pub total: u32,
    pub filtered_total: u32,
    pub bucket_counts: BucketCounts,
    pub page: u32,
    pub limit: u32,
    pub next_cursor: Option<String>,
    pub last_sync_at: Option<DateTime<Utc>>,
    pub coverage_complete: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PrQueryParams {
    pub view: Option<RoleKind>,
    pub state: Option<PrState>,
    pub q: Option<String>,
    pub repo: Option<String>,
    pub org: Option<String>,
    pub author: Option<String>,
    pub draft: Option<bool>,
    pub blocker: Option<BlockerKind>,
    pub attention: Option<AttentionSide>,
    pub ci: Option<CheckSummaryState>,
    pub bucket: Option<String>,
    pub unread: Option<bool>,
    pub pinned: Option<bool>,
    pub snoozed: Option<bool>,
    pub sort: Option<String>,
    pub page: Option<u32>,
    pub limit: Option<u32>,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewItem {
    pub id: String,
    pub reviewer_login: String,
    pub reviewer_is_bot: bool,
    pub state: String,
    pub commit_sha: Option<String>,
    pub on_current_head: bool,
    pub body_excerpt: Option<String>,
    pub submitted_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewThreadItem {
    pub id: String,
    pub path: Option<String>,
    pub line: Option<i64>,
    pub is_resolved: bool,
    pub is_outdated: bool,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommentItem {
    pub id: String,
    pub thread_id: Option<String>,
    pub kind: String,
    pub author_login: String,
    pub author_is_bot: bool,
    pub body_excerpt: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckRunItem {
    pub id: String,
    pub head_sha: String,
    pub name: String,
    pub provider: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub is_required: Option<bool>,
    pub attempt: i64,
    pub details_url: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub on_current_head: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChecksResponse {
    pub head_sha: Option<String>,
    pub state: CheckSummaryState,
    pub items: Vec<CheckRunItem>,
}

/// Artifact metadata only; the report body is never represented.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactVersionItem {
    pub artifact_id: String,
    pub version_id: String,
    pub number: i64,
    pub name: String,
    pub artifact_type: String,
    pub commit_oid: Option<String>,
    pub actor_login: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub freshness: ArtifactFreshness,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueRefItem {
    pub id: String,
    pub issue_repo: String,
    pub issue_number: i64,
    pub title: Option<String>,
    pub state: Option<String>,
    pub link_kind: IssueLinkKind,
    pub url: String,
    pub visible: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DependencyEdgeItem {
    pub id: String,
    pub pr_id: String,
    pub parent_pr_id: Option<String>,
    pub parent_label: String,
    pub kind: DependencyKind,
    pub evidence: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineEventItem {
    pub id: String,
    pub event_type: String,
    pub actor_login: Option<String>,
    pub actor_is_bot: bool,
    pub summary: String,
    pub url: Option<String>,
    pub source_at: DateTime<Utc>,
    pub observed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelinePage {
    pub items: Vec<TimelineEventItem>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrDetailResponse {
    pub pr: PrListItem,
    pub base_sha: Option<String>,
    pub changed_since_seen: bool,
    pub reviews: Vec<ReviewItem>,
    pub threads: Vec<ReviewThreadItem>,
    pub comments: Vec<CommentItem>,
    pub checks: Vec<CheckRunItem>,
    pub artifacts: Vec<ArtifactVersionItem>,
    pub issues: Vec<IssueRefItem>,
    pub dependencies: Vec<DependencyEdgeItem>,
    pub timeline: TimelinePage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgingBucket {
    pub bucket: String,
    pub active: u32,
    pub waiting: u32,
    pub drafts: u32,
    pub pr_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoBlockerCell {
    pub repo_full_name: String,
    pub blocker: BlockerKind,
    /// Unique open PRs across both queues, including snoozed PRs.
    pub count: u32,
    /// Counts for the default queue filters exclude snoozed PRs. Roles can overlap.
    pub maintainer_count: u32,
    pub mine_count: u32,
    pub pr_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeeklyFlowPoint {
    pub week_start: DateTime<Utc>,
    pub opened: u32,
    pub merged: u32,
    pub closed_unmerged: u32,
    pub reopened: u32,
    pub backlog_end: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewLatencyStats {
    pub p50_hours: Option<f64>,
    pub p90_hours: Option<f64>,
    pub sample_size: u32,
    pub open_without_review: u32,
    /// Samples measured from creation because ready-for-review time is unknown.
    pub from_created_fallback: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeLatencyStats {
    pub p50_hours: Option<f64>,
    pub p90_hours: Option<f64>,
    pub sample_size: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticsResponse {
    pub days: u32,
    pub coverage_start: DateTime<Utc>,
    pub coverage_complete: bool,
    pub open_total: u32,
    pub aging: Vec<AgingBucket>,
    pub heatmap: Vec<RepoBlockerCell>,
    pub weekly_flow: Vec<WeeklyFlowPoint>,
    pub first_review: ReviewLatencyStats,
    pub merge_latency: MergeLatencyStats,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateScopeRequest {
    pub included: Option<bool>,
    pub write_opt_in: Option<bool>,
    #[serde(default)]
    pub clear_override: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeenRequest {
    pub version: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinRequest {
    pub pinned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnoozeRequest {
    pub until: Option<DateTime<Utc>>,
    pub current_version: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncStatusEvent {
    pub phase: String,
    pub processed: u64,
    pub total: Option<u64>,
    pub coverage_complete: bool,
    pub message: Option<String>,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateBudgetView {
    pub rest_remaining: Option<i64>,
    pub rest_limit: Option<i64>,
    pub rest_reset_at: Option<DateTime<Utc>>,
    pub graphql_remaining: Option<i64>,
    pub graphql_limit: Option<i64>,
    pub graphql_cost_last: Option<i64>,
    pub graphql_reset_at: Option<DateTime<Utc>>,
    pub backoff_until: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct AuthStatusResponse {
    pub demo_mode: bool,
    pub local_auth_required: bool,
    pub authenticated: bool,
    pub github_connected: bool,
    pub github_app_configured: bool,
    pub master_key_configured: bool,
    /// `demo`, `github_app`, `pat` or `unconfigured`.
    pub auth_mode: String,
    pub login: Option<String>,
    pub csrf_token: Option<String>,
    pub coverage_complete: bool,
    pub last_sync_at: Option<DateTime<Utc>>,
    pub rate_budget: Option<RateBudgetView>,
    /// A sync pass is queued or running for the connected account.
    pub sync_in_progress: bool,
    pub sync_error: Option<String>,
}

impl std::fmt::Debug for AuthStatusResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthStatusResponse")
            .field("demo_mode", &self.demo_mode)
            .field("authenticated", &self.authenticated)
            .field("github_connected", &self.github_connected)
            .field("auth_mode", &self.auth_mode)
            .field(
                "csrf_token",
                &self.csrf_token.as_ref().map(|_| "[REDACTED]"),
            )
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Deserialize)]
pub struct LoginRequest {
    pub password: String,
}

impl std::fmt::Debug for LoginRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginRequest")
            .field("password", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone, Deserialize)]
pub struct PatSetupRequest {
    pub token: String,
}

impl std::fmt::Debug for PatSetupRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PatSetupRequest")
            .field("token", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreferencesPayload {
    pub saved_views: serde_json::Value,
}
