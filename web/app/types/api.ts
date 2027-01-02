// Mirrors src/domain.rs and src/ci_timings.rs. Rust Option<T> is serialized as null.

export type RoleKind = 'maintainer' | 'authored'
export type PrView = 'maintainer' | 'mine'

export type ScopeReason =
  | 'owned'
  | 'admin'
  | 'maintain'
  | 'write_opt_in'
  | 'manual'
  | 'triage'
  | 'read'
  | 'excluded'

export type RepoPermission = 'admin' | 'maintain' | 'write' | 'triage' | 'read' | 'unknown'

export type PrState = 'open' | 'closed' | 'merged'

export type Mergeability = 'mergeable' | 'conflicting' | 'unknown'

export type CheckSummaryState = 'success' | 'failure' | 'pending' | 'neutral' | 'none' | 'unknown'

export type ArtifactFreshness = 'current' | 'stale' | 'unbound' | 'unknown' | 'empty'

export type BlockerKind =
  | 'draft'
  | 'merge_conflict'
  | 'ci_failed'
  | 'changes_requested'
  | 'unresolved_threads'
  | 'ci_pending'
  | 'review_required'
  | 'merge_queue'
  | 'ready_candidate'
  | 'no_checks'
  | 'stale'
  | 'unknown'
  | 'closed'
  | 'merged'

export type AttentionSide = 'needs_my_attention' | 'waiting_on_other' | 'none'

export type DependencyKind =
  | 'verified'
  | 'native_stack'
  | 'closed_parent'
  | 'branch_heuristic'
  | 'cycle'
  | 'deleted_branch'
  | 'invisible_parent'

export type IssueLinkKind = 'closing' | 'mention' | 'cross_reference'

export interface TriageSignal {
  kind: BlockerKind
  attention_side: AttentionSide
  reason_text: string
  evidence_source: string
  evidence_at: string | null
  action_label: string
  action_url: string | null
}

export interface TriageDecision {
  primary_blocker: BlockerKind
  attention_side: AttentionSide
  reason_text: string
  evidence_source: string
  evidence_at: string | null
  action_label: string
  action_url: string | null
  all_signals: TriageSignal[]
}

export interface MeResponse {
  account_id: string
  login: string
  name: string | null
  avatar_url: string | null
  auth_mode: string
  last_sync_at: string | null
  coverage_complete: boolean
  maintainer_open: number
  authored_open: number
}

export interface ScopeItem {
  repo_id: string
  full_name: string
  owner: string
  name: string
  visibility: string
  is_archived: boolean
  is_fork: boolean
  permission: RepoPermission
  reason: ScopeReason
  included: boolean
  manual_override: boolean | null
  write_opt_in: boolean
  open_pr_count: number
  checked_at: string
}

export type RepositoryMode = 'pending' | 'selected' | 'automatic'
export interface SelectScopesRequest {
  generation: number
  mode: 'selected' | 'automatic'
  repo_ids: string[]
}

export interface PrStackSummary {
  stack_id: string
  stack_number: number
  trunk_ref: string
  position: number
  size: number
  blocked_by_lower_layer: boolean
  incomplete: boolean
}

export interface PrStackLayerItem {
  position: number
  pr_number: number
  pr_id: string | null
  state: string
  draft: boolean
  head_ref: string | null
}

export interface PrListItem {
  id: string
  repo_id: string
  repo_full_name: string
  number: number
  title: string
  url: string
  author_login: string
  author_is_bot: boolean
  state: PrState
  is_draft: boolean
  base_ref: string
  head_ref: string
  head_repo_full_name: string | null
  head_sha: string | null
  labels: string[]
  additions: number
  deletions: number
  changed_files: number
  commits: number
  roles: RoleKind[]
  review_decision: string | null
  approvals: number
  changes_requested: number
  unresolved_threads: number
  outdated_threads: number
  check_state: CheckSummaryState
  checks_failed: number
  checks_pending: number
  checks_total: number
  mergeability: Mergeability
  artifact_freshness: ArtifactFreshness
  issue_count: number
  dependency_count: number
  created_at: string
  updated_at: string
  last_human_activity_at: string | null
  last_activity_at: string | null
  unread: boolean
  pinned: boolean
  snoozed: boolean
  version: number
  triage: TriageDecision
  stack?: PrStackSummary | null
}

export interface BucketCounts {
  total_open: number
  needs_attention: number
  waiting_on_other: number
  review: number
  ci_failed: number
  ci_pending: number
  ready_candidate: number
  stale: number
  drafts: number
  unread: number
  pinned: number
  snoozed: number
}

export interface PrListResponse {
  items: PrListItem[]
  total: number
  filtered_total: number
  bucket_counts: BucketCounts
  page: number
  limit: number
  next_cursor: string | null
  last_sync_at: string | null
  coverage_complete: boolean
}

export interface PrQueryParams {
  view?: RoleKind | PrView
  state?: PrState
  q?: string
  repo?: string
  org?: string
  author?: string
  draft?: boolean
  blocker?: BlockerKind
  attention?: AttentionSide
  ci?: CheckSummaryState
  bucket?: string
  unread?: boolean
  pinned?: boolean
  snoozed?: boolean
  sort?: string
  page?: number
  limit?: number
  cursor?: string
}

export type ViewQueryParams = PrQueryParams & { view: PrView }

export interface ReviewItem {
  id: string
  reviewer_login: string
  reviewer_is_bot: boolean
  state: string
  commit_sha: string | null
  on_current_head: boolean
  body_excerpt: string | null
  submitted_at: string
}

export interface ReviewThreadItem {
  id: string
  path: string | null
  line: number | null
  is_resolved: boolean
  is_outdated: boolean
  updated_at: string
}

export interface CommentItem {
  id: string
  thread_id: string | null
  kind: string
  author_login: string
  author_is_bot: boolean
  body_excerpt: string | null
  created_at: string
}

export interface CheckRunItem {
  id: string
  head_sha: string
  name: string
  provider: string
  status: string
  conclusion: string | null
  is_required: boolean | null
  attempt: number
  details_url: string | null
  started_at: string | null
  completed_at: string | null
  on_current_head: boolean
}

export type CiFetchState = 'fresh' | 'stale' | 'partial' | 'unavailable' | 'unknown'

export type CiRevisionScope = 'current_head' | 'prior_attempt' | 'merge_queue' | 'older_commit'

export type CiJobPhase = 'queued' | 'waiting' | 'running' | 'completed' | 'skipped' | 'unknown'

export type CiWaitBasis =
  | 'exact_queued'
  | 'approx_job_created'
  | 'approx_run_started'
  | 'approx_first_observed'
  | 'unavailable'

export type CiWaitReason = 'approval_or_protection' | 'dependencies' | 'runner' | 'unknown'

export type CiBaselineDeviation = 'within_usual_range' | 'longer_than_usual' | 'insufficient_history'

export interface CiStepTimingView {
  name: string
  number: number
  status: string
  conclusion: string | null
  started_at: string | null
  completed_at: string | null
  duration_seconds: number | null
}

export interface CiJobBaselineView {
  window_days: number
  /** Successful samples only. */
  sample_size: number
  failed_count: number
  cancelled_count: number
  skipped_count: number
  median_run_seconds: number | null
  deviation: CiBaselineDeviation
}

export interface CiJobTimingView {
  job_id: number
  name: string
  status: string
  conclusion: string | null
  phase: CiJobPhase
  is_required: boolean | null
  runner_profile: string
  html_url: string | null
  created_at: string | null
  queued_at: string | null
  first_observed_at: string
  started_at: string | null
  completed_at: string | null
  wait_seconds: number | null
  wait_basis: CiWaitBasis
  wait_reason: CiWaitReason
  run_seconds: number | null
  active_step: CiStepTimingView | null
  steps: CiStepTimingView[]
  baseline: CiJobBaselineView
}

export interface CiWorkflowAttemptView {
  run_id: number
  attempt: number
  latest_attempt: number
  workflow_id: number | null
  workflow_name: string
  head_sha: string
  event: string
  revision_scope: CiRevisionScope
  status: string
  conclusion: string | null
  html_url: string | null
  created_at: string | null
  run_started_at: string | null
  updated_at: string | null
  fetched_at: string
  execution_wall_seconds: number | null
  total_wall_seconds: number | null
  jobs_complete: boolean
  jobs: CiJobTimingView[]
}

export interface CiDetailsView {
  fetch_state: CiFetchState
  reason: string | null
  last_fetched_at: string | null
  workflows: CiWorkflowAttemptView[]
}

export interface ChecksResponse {
  head_sha: string | null
  state: CheckSummaryState
  items: CheckRunItem[]
  ci_details?: CiDetailsView | null
}

export interface ArtifactVersionItem {
  artifact_id: string
  version_id: string
  number: number
  name: string
  artifact_type: string
  commit_oid: string | null
  actor_login: string | null
  created_at: string
  updated_at: string
  freshness: ArtifactFreshness
}

export interface IssueRefItem {
  id: string
  issue_repo: string
  issue_number: number
  title: string | null
  state: string | null
  link_kind: IssueLinkKind
  url: string
  visible: boolean
}

export interface DependencyEdgeItem {
  id: string
  pr_id: string
  parent_pr_id: string | null
  parent_label: string
  kind: DependencyKind
  evidence: string
}

export interface TimelineEventItem {
  id: string
  event_type: string
  actor_login: string | null
  actor_is_bot: boolean
  summary: string
  url: string | null
  source_at: string
  observed_at: string
}

export interface TimelinePage {
  items: TimelineEventItem[]
  next_cursor: string | null
}

export interface PrDetailResponse {
  pr: PrListItem
  base_sha: string | null
  changed_since_seen: boolean
  reviews: ReviewItem[]
  threads: ReviewThreadItem[]
  comments: CommentItem[]
  checks: CheckRunItem[]
  artifacts: ArtifactVersionItem[]
  issues: IssueRefItem[]
  dependencies: DependencyEdgeItem[]
  stack_layers?: PrStackLayerItem[]
  timeline: TimelinePage
}

export interface AgingBucket {
  bucket: string
  active: number
  waiting: number
  drafts: number
  pr_ids: string[]
}

export interface RepoBlockerCell {
  repo_full_name: string
  blocker: BlockerKind
  count: number
  maintainer_count: number
  mine_count: number
  pr_ids: string[]
}

export interface WeeklyFlowPoint {
  week_start: string
  opened: number
  merged: number
  closed_unmerged: number
  reopened: number
  backlog_end: number
}

export interface ReviewLatencyStats {
  p50_hours: number | null
  p90_hours: number | null
  sample_size: number
  open_without_review: number
  from_created_fallback: number
}

export interface MergeLatencyStats {
  p50_hours: number | null
  p90_hours: number | null
  sample_size: number
}

export interface AnalyticsResponse {
  days: number
  coverage_start: string
  coverage_complete: boolean
  open_total: number
  aging: AgingBucket[]
  heatmap: RepoBlockerCell[]
  weekly_flow: WeeklyFlowPoint[]
  first_review: ReviewLatencyStats
  merge_latency: MergeLatencyStats
}

export interface UpdateScopeRequest {
  included?: boolean | null
  write_opt_in?: boolean | null
  clear_override?: boolean
}

export interface SyncStatusEvent {
  phase: string
  processed: number
  total: number | null
  coverage_complete: boolean
  message: string | null
  at: string
}

export interface OkResponse {
  ok: boolean
}

export interface SavedView {
  issueFilters?: import('./issues').IssueFilters
  id: string
  name: string
  params: ViewQueryParams
}

export interface RateBudgetView {
  rest_remaining: number | null
  rest_limit: number | null
  rest_reset_at: string | null
  graphql_remaining: number | null
  graphql_limit: number | null
  graphql_cost_last: number | null
  graphql_reset_at: string | null
  backoff_until: string | null
  updated_at: string
}

export interface CoverageIssue {
  stage: string
  repository: string | null
  pr_number: number | null
  field: string | null
  reason: string
  count: number
}

export interface AuthStatusResponse {
  demo_mode: boolean
  local_auth_required: boolean
  authenticated: boolean
  github_connected: boolean
  repository_mode?: RepositoryMode
  selection_generation?: number
  github_app_configured: boolean
  github_manifest_available?: boolean
  github_manifest_registered?: boolean
  github_manifest_problem?: 'missing_key' | 'invalid_key' | 'origin_mismatch' | 'unsupported' | null
  github_app_install_url?: string | null
  master_key_configured: boolean
  auth_mode: string
  login: string | null
  csrf_token: string | null
  coverage_complete: boolean
  last_sync_at: string | null
  sync_in_progress: boolean
  rate_budget: RateBudgetView | null
  sync_error: string | null
  coverage_issues?: CoverageIssue[]
  coverage_omitted?: number
}

export interface PreferencesPayload {
  saved_views: SavedView[]
}

export interface SyncSettings {
  mode: 'automatic' | 'fixed'
  interval_seconds: number
  effective_interval_seconds: number
  next_sync_at: string | null
  prs_at: string | null
  issues_at: string | null
  history_at: string | null
  last_cost: number | null
  history_cost: number | null
  included_history: boolean | null
}
