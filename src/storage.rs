//! `SQLite` access. Every query is scoped by `account_id`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::str::FromStr;

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow, SqliteSynchronous,
};
use sqlx::{Row, SqliteConnection, SqlitePool};

use crate::domain::{
    AgingBucket, AnalyticsResponse, ArtifactFreshness, ArtifactVersionItem, AttentionSide,
    BlockerKind, BucketCounts, CheckRunItem, CheckSummaryState, ChecksResponse, CommentItem,
    DependencyEdgeItem, DependencyKind, IssueLinkKind, IssueRefItem, MeResponse, MergeLatencyStats,
    Mergeability, PrDetailResponse, PrListItem, PrListResponse, PrQueryParams, PrStackLayerItem,
    PrStackSummary, PrState, RepoBlockerCell, RepoPermission, ReviewItem, ReviewLatencyStats,
    ReviewThreadItem, RoleKind, ScopeItem, ScopeReason, TimelineEventItem, TimelinePage,
    UpdateScopeRequest, WeeklyFlowPoint,
};
use crate::triage::{
    CheckInput, TriageInput, TriageSummary, compute_triage_summary, compute_triage_with_rollup,
    freshness_from_counts, is_unread, rollup_checks,
};

/// Restricts a statement over `pull_requests p` to pull requests visible to the account.
macro_rules! visible_pr {
    () => {
        "EXISTS (SELECT 1 FROM pr_roles x
           JOIN visible_repo_scope s ON s.account_id = p.account_id AND s.repo_id = p.base_repo_id
           WHERE x.account_id = p.account_id AND x.pr_id = p.id
             AND (s.included OR (x.role = 'authored' AND s.allow_authored)))"
    };
}

pub async fn init_pool(url: &str) -> Result<SqlitePool> {
    let options = SqliteConnectOptions::from_str(url)
        .context("invalid SQLite URL")?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(std::time::Duration::from_millis(5000))
        // Read tuning: 32 MiB page cache, in-memory temp b-trees, 256 MiB mmap.
        .pragma("cache_size", "-32768")
        .pragma("temp_store", "MEMORY")
        .pragma("mmap_size", "268435456");
    let mut pool_options = SqlitePoolOptions::new().max_connections(8);
    if url.contains(":memory:") {
        // The database lives only while a connection is open, so never reap them.
        pool_options = pool_options
            .idle_timeout(None)
            .max_lifetime(None)
            .min_connections(1);
    }
    let pool = pool_options
        .connect_with(options)
        .await
        .context("cannot open SQLite database")?;
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .context("migration failed")?;
    Ok(pool)
}

/// Decides whether a repository belongs to the maintainer view, and why.
#[must_use]
pub fn resolve_scope(
    permission: RepoPermission,
    owned: bool,
    write_opt_in: bool,
    manual: Option<bool>,
) -> (bool, ScopeReason) {
    match manual {
        Some(false) => return (false, ScopeReason::Excluded),
        Some(true) if permission != RepoPermission::Unknown => return (true, ScopeReason::Manual),
        _ => {}
    }
    match permission {
        RepoPermission::Unknown => (false, ScopeReason::Excluded),
        _ if owned => (true, ScopeReason::Owned),
        RepoPermission::Admin => (true, ScopeReason::Admin),
        RepoPermission::Maintain => (true, ScopeReason::Maintain),
        RepoPermission::Write if write_opt_in => (true, ScopeReason::WriteOptIn),
        RepoPermission::Write => (false, ScopeReason::Excluded),
        RepoPermission::Triage => (false, ScopeReason::Triage),
        RepoPermission::Read => (false, ScopeReason::Read),
    }
}

fn count(row: &SqliteRow, column: &str) -> Result<u32> {
    Ok(u32::try_from(row.try_get::<i64, _>(column)?).unwrap_or(0))
}

fn count_at(row: &SqliteRow, idx: usize) -> Result<u32> {
    Ok(u32::try_from(row.try_get::<i64, _>(idx)?).unwrap_or(0))
}

fn parse_ts(raw: &str) -> Result<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Ok(dt.with_timezone(&Utc));
    }
    if let Ok(dt) = raw.parse::<DateTime<Utc>>() {
        return Ok(dt);
    }
    let naive = chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f"))
        .with_context(|| format!("invalid timestamp: {raw}"))?;
    Ok(DateTime::from_naive_utc_and_offset(naive, Utc))
}

fn parse_opt_ts(raw: Option<&str>) -> Result<Option<DateTime<Utc>>> {
    raw.map(parse_ts).transpose()
}

fn len_u32(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

async fn account_sync(
    pool: &SqlitePool,
    account_id: &str,
) -> Result<(Option<DateTime<Utc>>, bool)> {
    let row = sqlx::query("SELECT last_sync_at, coverage_complete FROM accounts WHERE id = ?1")
        .bind(account_id)
        .fetch_optional(pool)
        .await?;
    match row {
        Some(r) => Ok((r.try_get("last_sync_at")?, r.try_get("coverage_complete")?)),
        None => Ok((None, false)),
    }
}

/// Persists the demo sync time. Returns the stored `coverage_complete`,
/// or `None` when the account is missing.
pub async fn touch_demo_sync(
    pool: &SqlitePool,
    account_id: &str,
    now: DateTime<Utc>,
) -> Result<Option<bool>> {
    let rows = sqlx::query(
        "UPDATE accounts SET last_sync_at = ?2 WHERE id = ?1 RETURNING coverage_complete",
    )
    .bind(account_id)
    .bind(now)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .first()
        .map(|r| r.try_get("coverage_complete"))
        .transpose()?)
}

pub async fn get_me(pool: &SqlitePool, account_id: &str) -> Result<Option<MeResponse>> {
    let row = sqlx::query(
        "SELECT a.id, a.login, a.name, a.avatar_url, a.auth_mode, a.last_sync_at, a.coverage_complete,
           (SELECT COUNT(*) FROM pr_roles x
              JOIN pull_requests p ON p.account_id = x.account_id AND p.id = x.pr_id
              JOIN visible_repo_scope s ON s.account_id = p.account_id AND s.repo_id = p.base_repo_id
             WHERE x.account_id = a.id AND x.role = 'maintainer' AND s.included = 1
               AND p.state = 'open') AS maintainer_open,
           (SELECT COUNT(*) FROM pr_roles x
              JOIN pull_requests p ON p.account_id = x.account_id AND p.id = x.pr_id
             JOIN visible_repo_scope s ON s.account_id = p.account_id AND s.repo_id = p.base_repo_id
             WHERE x.account_id = a.id AND x.role = 'authored' AND p.state = 'open' AND s.allow_authored) AS authored_open
         FROM accounts a WHERE a.id = ?1",
    )
    .bind(account_id)
    .fetch_optional(pool)
    .await?;
    row.map(|r| {
        Ok(MeResponse {
            account_id: r.try_get("id")?,
            login: r.try_get("login")?,
            name: r.try_get("name")?,
            avatar_url: r.try_get("avatar_url")?,
            auth_mode: r.try_get("auth_mode")?,
            last_sync_at: r.try_get("last_sync_at")?,
            coverage_complete: r.try_get("coverage_complete")?,
            maintainer_open: count(&r, "maintainer_open")?,
            authored_open: count(&r, "authored_open")?,
        })
    })
    .transpose()
}

pub async fn list_scopes(pool: &SqlitePool, account_id: &str) -> Result<Vec<ScopeItem>> {
    let rows = sqlx::query(
        "SELECT r.id, r.full_name, r.owner, r.name, r.visibility, r.is_archived, r.is_fork,
           r.permission, s.reason, s.included, s.manual_override, s.write_opt_in, s.checked_at,
           (SELECT COUNT(*) FROM pull_requests p WHERE p.account_id = r.account_id
              AND p.base_repo_id = r.id AND p.state = 'open' AND s.included AND r.missing_discovery_count = 0) AS open_pr_count
         FROM repositories r
         JOIN repo_scopes s ON s.account_id = r.account_id AND s.repo_id = r.id
         WHERE r.account_id = ?1 ORDER BY r.full_name",
    )
    .bind(account_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(ScopeItem {
                repo_id: r.try_get("id")?,
                full_name: r.try_get("full_name")?,
                owner: r.try_get("owner")?,
                name: r.try_get("name")?,
                visibility: r.try_get("visibility")?,
                is_archived: r.try_get("is_archived")?,
                is_fork: r.try_get("is_fork")?,
                permission: RepoPermission::from_wire(&r.try_get::<String, _>("permission")?),
                reason: ScopeReason::from_wire(&r.try_get::<String, _>("reason")?),
                included: r.try_get("included")?,
                manual_override: r.try_get("manual_override")?,
                write_opt_in: r.try_get("write_opt_in")?,
                open_pr_count: count(r, "open_pr_count")?,
                checked_at: r.try_get("checked_at")?,
            })
        })
        .collect()
}

/// Returns `false` when the repository does not belong to the account.
pub async fn update_scope(
    pool: &SqlitePool,
    account_id: &str,
    repo_id: &str,
    req: &UpdateScopeRequest,
) -> Result<bool> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let row = sqlx::query(
        "SELECT r.permission, (r.owner = a.login AND r.owner_type = 'user') AS owned,
                s.included, s.manual_override, s.write_opt_in,
                EXISTS(SELECT 1 FROM encrypted_credentials c WHERE c.account_id = r.account_id) AS connected
         FROM repositories r
         JOIN accounts a ON a.id = r.account_id
         JOIN repo_scopes s ON s.account_id = r.account_id AND s.repo_id = r.id
         WHERE r.account_id = ?1 AND r.id = ?2 AND r.missing_discovery_count = 0 AND a.repository_mode = 'automatic'",
    )
    .bind(account_id)
    .bind(repo_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Ok(false);
    };
    let permission = RepoPermission::from_wire(&row.try_get::<String, _>("permission")?);
    let manual = if req.clear_override {
        None
    } else {
        req.included
            .or(row.try_get::<Option<bool>, _>("manual_override")?)
    };
    let opt_in = match req.write_opt_in {
        Some(value) => value,
        None => row.try_get("write_opt_in")?,
    };
    let (included, reason) = resolve_scope(permission, row.try_get("owned")?, opt_in, manual);
    let result = sqlx::query(
        "UPDATE repo_scopes SET included = ?3, reason = ?4, manual_override = ?5, write_opt_in = ?6
         WHERE account_id = ?1 AND repo_id = ?2",
    )
    .bind(account_id)
    .bind(repo_id)
    .bind(included)
    .bind(reason.as_str())
    .bind(manual)
    .bind(opt_in)
    .execute(&mut *tx)
    .await?;
    if included && !row.try_get::<bool, _>("included")? && row.try_get::<bool, _>("connected")? {
        selection::invalidate_scope_coverage(&mut tx, account_id, "automatic").await?;
    }
    tx.commit().await?;
    Ok(result.rows_affected() > 0)
}

/// Columns and joins of a full pull request row.
macro_rules! base_prs_select {
    () => {
        "
SELECT
  p.id, -- 0
  p.base_repo_id, -- 1
  r.full_name, -- 2
  r.owner, -- 3
  p.number, -- 4
  p.title, -- 5
  p.author_login, -- 6
  p.author_is_bot, -- 7
  p.state, -- 8
  p.is_draft, -- 9
  p.base_ref, -- 10
  p.base_sha, -- 11
  p.head_ref, -- 12
  p.head_repo_full_name, -- 13
  p.head_sha, -- 14
  p.labels_json, -- 15
  p.additions, -- 16
  p.deletions, -- 17
  p.changed_files, -- 18
  p.commits, -- 19
  p.review_decision, -- 20
  p.mergeable, -- 21
  p.in_merge_queue, -- 22
  p.checks_observable, -- 23
  p.created_at, -- 24
  p.updated_at, -- 25
  p.ready_at, -- 26
  p.closed_at, -- 27
  p.merged_at, -- 28
  p.last_human_activity_at, -- 29
  p.last_activity_at, -- 30
  p.last_meaningful_event_at, -- 31
  p.version, -- 32
  p.artifact_coverage_complete, -- 33
  p.synced_at, -- 34
  COALESCE(s.included, 0), -- 35
  lp.seen_version, -- 36
  lp.seen_at, -- 37
  COALESCE(lp.pinned, 0), -- 38
  lp.snoozed_until, -- 39
  lp.snoozed_at_version -- 40
FROM pull_requests p
JOIN repositories r ON r.account_id = p.account_id AND r.id = p.base_repo_id
JOIN visible_repo_scope s ON s.account_id = p.account_id AND s.repo_id = p.base_repo_id
LEFT JOIN local_preferences lp ON lp.account_id = p.account_id AND lp.pr_id = p.id
"
    };
}

/// Candidate pull requests of one selection, before role filtering.
/// Binds: `?1` account, `?2` state, `?3` single pull request id.
const BASE_PRS_SQL: &str = concat!(
    base_prs_select!(),
    "WHERE p.account_id = ?1
  AND (?2 IS NULL OR p.state IN (?2, 'open'))
  AND (?3 IS NULL OR p.id = ?3)"
);

/// Full rows of one result page. Binds: `?1` account, `?2` JSON array of ids.
const BASE_PRS_BY_IDS_SQL: &str = concat!(
    base_prs_select!(),
    "WHERE p.account_id = ?1 AND p.id IN (SELECT value FROM json_each(?2))"
);

/// Only the columns that counting, filtering and ordering need.
macro_rules! base_list_select {
    () => {
        "
SELECT
  p.id, -- 0
  p.base_repo_id, -- 1
  p.author_login, -- 2
  p.state, -- 3
  p.is_draft, -- 4
  p.head_sha, -- 5
  p.mergeable, -- 6
  p.in_merge_queue, -- 7
  p.review_decision, -- 8
  p.checks_observable, -- 9
  p.created_at, -- 10
  p.updated_at, -- 11
  p.last_meaningful_event_at, -- 12
  p.version, -- 13
  p.synced_at, -- 14
  COALESCE(s.included, 0), -- 15
  lp.seen_version, -- 16
  lp.seen_at, -- 17
  COALESCE(lp.pinned, 0), -- 18
  lp.snoozed_until, -- 19
  lp.snoozed_at_version, -- 20
  p.last_human_activity_at, -- 21
  p.last_activity_at -- 22
FROM pull_requests p
JOIN visible_repo_scope s ON s.account_id = p.account_id AND s.repo_id = p.base_repo_id
LEFT JOIN local_preferences lp ON lp.account_id = p.account_id AND lp.pr_id = p.id
"
    };
}

/// Compact rows when only open pull requests are requested. Binds: `?1` account.
const BASE_LIST_OPEN_SQL: &str = concat!(
    base_list_select!(),
    "WHERE p.account_id = ?1 AND p.state = 'open'"
);

/// Compact rows of another state plus open ones. Binds: `?1` account, `?2` state.
const BASE_LIST_SQL: &str = concat!(
    base_list_select!(),
    "WHERE p.account_id = ?1 AND p.state IN (?2, 'open')"
);

const ROLES_SQL: &str = "
SELECT pr_id, role FROM pr_roles
WHERE account_id = ?1 AND (?2 IS NULL OR pr_id = ?2)
";

/// Role bits as integers; see `ROLE_MAINTAINER` and `ROLE_AUTHORED`.
const ROLE_BITS_SQL: &str = "
SELECT pr_id, CASE role WHEN 'authored' THEN 2 WHEN 'maintainer' THEN 1 ELSE 0 END
FROM pr_roles WHERE account_id = ?1
";

const REPOSITORIES_SQL: &str = "
SELECT id, full_name, owner FROM repositories WHERE account_id = ?1
";

const REVIEWS_SQL: &str = "
SELECT pr_id, reviewer_login, id, state, commit_sha, submitted_at
FROM pr_reviews
WHERE account_id = ?1
  AND state IN ('APPROVED','CHANGES_REQUESTED','DISMISSED')
  AND (?2 IS NULL OR pr_id = ?2)
";

const THREADS_SQL: &str = "
SELECT pr_id, SUM(is_resolved = 0), SUM(is_outdated = 1)
FROM review_threads
WHERE account_id = ?1 AND (?2 IS NULL OR pr_id = ?2)
GROUP BY pr_id
";

const ARTIFACTS_SQL: &str = "
SELECT pr_id, commit_oid
FROM pr_artifact_versions
WHERE account_id = ?1 AND (?2 IS NULL OR pr_id = ?2)
";

const ARTIFACTS_BY_IDS_SQL: &str = "
SELECT pr_id, commit_oid
FROM pr_artifact_versions
WHERE account_id = ?1 AND pr_id IN (SELECT value FROM json_each(?2))
";

const ISSUES_SQL: &str = "
SELECT pr_id, COUNT(*)
FROM issue_refs
WHERE account_id = ?1 AND visible = 1 AND (?2 IS NULL OR pr_id = ?2)
GROUP BY pr_id
";

const EDGES_SQL: &str = "
SELECT id, pr_id, parent_pr_id, kind
FROM dependency_edges
WHERE account_id = ?1 AND (?2 IS NULL OR pr_id = ?2 OR parent_pr_id = ?2)
";

/// State and scope of every pull request, for edge visibility and parent state.
const EDGE_META_SQL: &str = "
SELECT p.id, p.state, COALESCE(s.included, 0)
FROM pull_requests p
JOIN visible_repo_scope s ON s.account_id = p.account_id AND s.repo_id = p.base_repo_id
WHERE p.account_id = ?1
";

/// Columns of a full check row.
macro_rules! checks_select {
    () => {
        "
SELECT
  id, -- 0
  pr_id, -- 1
  name, -- 2
  provider, -- 3
  head_sha, -- 4
  status, -- 5
  conclusion, -- 6
  is_required, -- 7
  attempt, -- 8
  started_at, -- 9
  completed_at, -- 10
  details_url -- 11
FROM check_runs
"
    };
}

/// Checks as flat rows. The current head is matched in Rust.
const CHECKS_SQL: &str = concat!(
    checks_select!(),
    "WHERE account_id = ?1 AND (?2 IS NULL OR pr_id = ?2)"
);

const CHECKS_BY_IDS_SQL: &str = concat!(
    checks_select!(),
    "WHERE account_id = ?1 AND pr_id IN (SELECT value FROM json_each(?2))"
);

/// Checks without `completed_at`. `details_url` is kept so triage scopes attempts per run.
const CHECKS_COMPACT_SQL: &str = "
SELECT
  id, -- 0
  pr_id, -- 1
  name, -- 2
  provider, -- 3
  head_sha, -- 4
  status, -- 5
  conclusion, -- 6
  is_required, -- 7
  attempt, -- 8
  started_at, -- 9
  details_url -- 10
FROM check_runs
WHERE account_id = ?1
";

const ISSUE_TEXT_SQL: &str = "
SELECT pr_id,
  group_concat(issue_repo || '#' || issue_number || ' ' || COALESCE(title, ''), ' ') AS text
FROM issue_refs WHERE account_id = ?1 AND visible = 1 GROUP BY pr_id
";

const ROLE_MAINTAINER: u8 = 1;
const ROLE_AUTHORED: u8 = 2;

struct Record {
    item: PrListItem,
    repo_owner: String,
    base_sha: Option<String>,
    issue_text: String,
    ready_at: Option<DateTime<Utc>>,
    closed_at: Option<DateTime<Utc>>,
    merged_at: Option<DateTime<Utc>>,
}

#[derive(Default, Clone, Copy)]
struct Selector<'a> {
    view: Option<RoleKind>,
    state: Option<PrState>,
    only_id: Option<&'a str>,
    preferred: Option<RoleKind>,
    with_issue_text: bool,
}

/// Head SHA of every selected pull request, by id.
type SelectedHeads = HashMap<String, Option<String>>;

/// Aggregate of the latest review of each reviewer.
#[derive(Default, Clone, Copy)]
struct ReviewAgg {
    approvals: u32,
    approvals_on_head: u32,
    changes: u32,
    changes_at: Option<DateTime<Utc>>,
    pushed_since: bool,
}

#[derive(Default, Clone, Copy)]
struct ArtifactCounts {
    total: u32,
    matching: u32,
    bound: u32,
}

/// Child table aggregates of one pull request.
#[derive(Default, Clone, Copy)]
struct PrAggregates {
    role_bits: u8,
    reviews: ReviewAgg,
    unresolved_threads: u32,
    outdated_threads: u32,
    artifacts: ArtifactCounts,
    issue_count: u32,
    dependency_count: u32,
    blocking_hint: Option<&'static str>,
}

struct LatestReview {
    submitted_at: String,
    id: String,
    state: String,
    commit_sha: Option<String>,
}

#[allow(clippy::too_many_lines)]
fn map_record(
    row: &SqliteRow,
    id: String,
    checks: Vec<CheckInput>,
    issue_text: String,
    aggregates: &PrAggregates,
    preferred: Option<RoleKind>,
    now: DateTime<Utc>,
) -> Result<Record> {
    let scope_included: bool = row.try_get(35)?;
    let is_maintainer = scope_included && (aggregates.role_bits & ROLE_MAINTAINER) != 0;
    let is_authored = (aggregates.role_bits & ROLE_AUTHORED) != 0;
    let mut roles = Vec::with_capacity(2);
    if is_maintainer {
        roles.push(RoleKind::Maintainer);
    }
    if is_authored {
        roles.push(RoleKind::Authored);
    }
    let view = match preferred {
        Some(v) if roles.contains(&v) => v,
        _ if roles.contains(&RoleKind::Authored) => RoleKind::Authored,
        _ => RoleKind::Maintainer,
    };

    let repo_full_name: String = row.try_get(2)?;
    let number: i64 = row.try_get(4)?;
    let url = format!("https://github.com/{repo_full_name}/pull/{number}");
    // Fail closed: an unrecognised stored state is never treated as open.
    let state = parse_state(row.try_get::<&str, _>(8)?);
    let head_sha: Option<String> = row.try_get(14)?;
    let mergeability = Mergeability::from_wire(row.try_get::<&str, _>(21)?);
    let is_draft: bool = row.try_get(9)?;
    let created_at = parse_ts(row.try_get::<&str, _>(24)?)?;
    let updated_at = parse_ts(row.try_get::<&str, _>(25)?)?;
    let last_activity_at = parse_opt_ts(row.try_get::<Option<&str>, _>(30)?)?;
    let last_human_activity_at = parse_opt_ts(row.try_get::<Option<&str>, _>(29)?)?;

    let input = TriageInput {
        state,
        is_draft,
        mergeability,
        head_sha,
        pr_url: url,
        created_at,
        updated_at,
        last_activity_at,
        last_human_activity_at,
        observed_at: parse_ts(row.try_get::<&str, _>(34)?)?,
        in_merge_queue: row.try_get(22)?,
        review_decision: row.try_get(20)?,
        approvals: aggregates.reviews.approvals,
        approvals_on_head: aggregates.reviews.approvals_on_head,
        changes_requested: aggregates.reviews.changes,
        changes_requested_at: aggregates.reviews.changes_at,
        pushed_since_changes_requested: aggregates.reviews.pushed_since,
        unresolved_threads: aggregates.unresolved_threads,
        checks_observable: row.try_get(23)?,
        checks,
        viewer_is_author: is_authored,
        viewer_is_maintainer: is_maintainer,
        blocking_dependency: aggregates.blocking_hint.map(str::to_owned),
    };
    // The rollup borrows `input`, so copy its values out before moving fields.
    let (triage, check_state, checks_failed, checks_pending, checks_total) = {
        let (triage, rollup) = compute_triage_with_rollup(&input, view, now);
        (
            triage,
            rollup.state,
            len_u32(rollup.failed.len()),
            len_u32(rollup.pending.len()),
            rollup.total,
        )
    };

    let version: i64 = row.try_get(32)?;
    let snoozed_until = parse_opt_ts(row.try_get::<Option<&str>, _>(39)?)?;
    let snoozed_at: Option<i64> = row.try_get(40)?;
    let snoozed = is_snoozed(snoozed_until, snoozed_at, version, now);
    let unread = is_unread(
        version,
        parse_opt_ts(row.try_get::<Option<&str>, _>(31)?)?,
        row.try_get(36)?,
        parse_opt_ts(row.try_get::<Option<&str>, _>(37)?)?,
    );

    let labels_json: &str = row.try_get(15)?;
    let labels = if labels_json == "[]" {
        Vec::new()
    } else {
        serde_json::from_str(labels_json)?
    };
    let artifact_freshness = freshness_from_counts(
        input.head_sha.is_some(),
        row.try_get(33)?,
        aggregates.artifacts.total,
        aggregates.artifacts.matching,
        aggregates.artifacts.bound,
    );

    let item = PrListItem {
        id,
        repo_id: row.try_get(1)?,
        repo_full_name,
        number,
        title: row.try_get(5)?,
        url: input.pr_url,
        author_login: row.try_get(6)?,
        author_is_bot: row.try_get(7)?,
        state,
        is_draft,
        base_ref: row.try_get(10)?,
        head_ref: row.try_get(12)?,
        head_repo_full_name: row.try_get(13)?,
        head_sha: input.head_sha,
        labels,
        additions: row.try_get(16)?,
        deletions: row.try_get(17)?,
        changed_files: row.try_get(18)?,
        commits: row.try_get(19)?,
        roles,
        review_decision: input.review_decision,
        approvals: input.approvals,
        changes_requested: input.changes_requested,
        unresolved_threads: input.unresolved_threads,
        outdated_threads: aggregates.outdated_threads,
        check_state,
        checks_failed,
        checks_pending,
        checks_total,
        mergeability,
        artifact_freshness,
        issue_count: aggregates.issue_count,
        dependency_count: aggregates.dependency_count,
        created_at,
        updated_at,
        last_human_activity_at,
        last_activity_at,
        unread,
        pinned: row.try_get(38)?,
        snoozed,
        version,
        triage,
        stack: None,
    };
    Ok(Record {
        item,
        repo_owner: row.try_get(3)?,
        base_sha: row.try_get(11)?,
        issue_text,
        ready_at: parse_opt_ts(row.try_get::<Option<&str>, _>(26)?)?,
        closed_at: parse_opt_ts(row.try_get::<Option<&str>, _>(27)?)?,
        merged_at: parse_opt_ts(row.try_get::<Option<&str>, _>(28)?)?,
    })
}

fn parse_state(raw: &str) -> PrState {
    match raw {
        "open" => PrState::Open,
        "merged" => PrState::Merged,
        _ => PrState::Closed,
    }
}

/// Limitation: the schema stores no event watermark for a snooze, so only a new
/// version ends it early. An event without a version bump marks the PR unread only.
fn is_snoozed(
    until: Option<DateTime<Utc>>,
    at_version: Option<i64>,
    version: i64,
    now: DateTime<Utc>,
) -> bool {
    until.is_some_and(|t| t > now) && at_version.is_none_or(|v| version <= v)
}

/// Role bits of each pull request.
async fn load_roles(
    conn: &mut SqliteConnection,
    account_id: &str,
    only_id: Option<&str>,
) -> Result<HashMap<String, u8>> {
    let rows = sqlx::query(ROLES_SQL)
        .bind(account_id)
        .bind(only_id)
        .fetch_all(conn)
        .await?;
    let mut roles: HashMap<String, u8> = HashMap::with_capacity(rows.len());
    for row in &rows {
        let bit = match row.try_get::<&str, _>(1)? {
            "maintainer" => ROLE_MAINTAINER,
            "authored" => ROLE_AUTHORED,
            _ => 0,
        };
        add_role(&mut roles, row.try_get(0)?, bit);
    }
    Ok(roles)
}

/// Like [`load_roles`] for the whole account, without decoding role strings.
async fn load_role_bits(
    conn: &mut SqliteConnection,
    account_id: &str,
) -> Result<HashMap<String, u8>> {
    let rows = sqlx::query(ROLE_BITS_SQL)
        .bind(account_id)
        .fetch_all(conn)
        .await?;
    let mut roles: HashMap<String, u8> = HashMap::with_capacity(rows.len());
    for row in &rows {
        let bit = u8::try_from(row.try_get::<i64, _>(1)?).unwrap_or(0);
        add_role(&mut roles, row.try_get(0)?, bit);
    }
    Ok(roles)
}

fn add_role(roles: &mut HashMap<String, u8>, pr_id: &str, bit: u8) {
    if let Some(bits) = roles.get_mut(pr_id) {
        *bits |= bit;
    } else {
        roles.insert(pr_id.to_owned(), bit);
    }
}

async fn load_reviews(
    conn: &mut SqliteConnection,
    account_id: &str,
    only_id: Option<&str>,
    heads: &SelectedHeads,
    aggregates: &mut HashMap<String, PrAggregates>,
) -> Result<()> {
    let rows = sqlx::query(REVIEWS_SQL)
        .bind(account_id)
        .bind(only_id)
        .fetch_all(conn)
        .await?;
    let mut latest: HashMap<&str, HashMap<&str, LatestReview>> = HashMap::new();
    for row in &rows {
        let pr_id: &str = row.try_get(0)?;
        if !heads.contains_key(pr_id) {
            continue;
        }
        let reviewer: &str = row.try_get(1)?;
        let review = LatestReview {
            id: row.try_get(2)?,
            state: row.try_get(3)?,
            commit_sha: row.try_get(4)?,
            submitted_at: row.try_get(5)?,
        };
        let by_reviewer = latest.entry(pr_id).or_default();
        let is_newer = by_reviewer.get(reviewer).is_none_or(|current| {
            (&review.submitted_at, &review.id) > (&current.submitted_at, &current.id)
        });
        if is_newer {
            by_reviewer.insert(reviewer, review);
        }
    }
    for (pr_id, by_reviewer) in latest {
        let head = heads.get(pr_id).and_then(Option::as_deref);
        let Some(entry) = aggregates.get_mut(pr_id) else {
            continue;
        };
        let agg = &mut entry.reviews;
        for review in by_reviewer.values() {
            let commit = review.commit_sha.as_deref();
            match review.state.as_str() {
                "APPROVED" => {
                    agg.approvals += 1;
                    if commit.is_some() && commit == head {
                        agg.approvals_on_head += 1;
                    }
                }
                "CHANGES_REQUESTED" => {
                    agg.changes += 1;
                    agg.changes_at = agg.changes_at.max(Some(parse_ts(&review.submitted_at)?));
                    agg.pushed_since |= matches!((commit, head), (Some(c), Some(h)) if c != h);
                }
                _ => {}
            }
        }
    }
    Ok(())
}

async fn load_threads(
    conn: &mut SqliteConnection,
    account_id: &str,
    only_id: Option<&str>,
    aggregates: &mut HashMap<String, PrAggregates>,
) -> Result<()> {
    let rows = sqlx::query(THREADS_SQL)
        .bind(account_id)
        .bind(only_id)
        .fetch_all(conn)
        .await?;
    for row in &rows {
        if let Some(agg) = aggregates.get_mut(row.try_get::<&str, _>(0)?) {
            agg.unresolved_threads = count_at(row, 1)?;
            agg.outdated_threads = count_at(row, 2)?;
        }
    }
    Ok(())
}

async fn load_artifacts(
    conn: &mut SqliteConnection,
    account_id: &str,
    only_id: Option<&str>,
    heads: &SelectedHeads,
    aggregates: &mut HashMap<String, PrAggregates>,
) -> Result<()> {
    let rows = sqlx::query(ARTIFACTS_SQL)
        .bind(account_id)
        .bind(only_id)
        .fetch_all(conn)
        .await?;
    add_artifacts(&rows, heads, aggregates)
}

fn add_artifacts(
    rows: &[SqliteRow],
    heads: &SelectedHeads,
    aggregates: &mut HashMap<String, PrAggregates>,
) -> Result<()> {
    for row in rows {
        let pr_id: &str = row.try_get(0)?;
        let Some(agg) = aggregates.get_mut(pr_id) else {
            continue;
        };
        let oid: Option<&str> = row.try_get(1)?;
        let head = heads.get(pr_id).and_then(Option::as_deref);
        agg.artifacts.total += 1;
        if oid.is_some() {
            agg.artifacts.bound += 1;
            if oid == head {
                agg.artifacts.matching += 1;
            }
        }
    }
    Ok(())
}

async fn load_issue_counts(
    conn: &mut SqliteConnection,
    account_id: &str,
    only_id: Option<&str>,
    aggregates: &mut HashMap<String, PrAggregates>,
) -> Result<()> {
    let rows = sqlx::query(ISSUES_SQL)
        .bind(account_id)
        .bind(only_id)
        .fetch_all(conn)
        .await?;
    for row in &rows {
        if let Some(agg) = aggregates.get_mut(row.try_get::<&str, _>(0)?) {
            agg.issue_count = count_at(row, 1)?;
        }
    }
    Ok(())
}

/// Effective state of one stack entry: the live pull request wins over the synced copy.
fn effective_stack_state(entry_state: &str, live_state: Option<&str>) -> String {
    if live_state == Some("merged") || entry_state == "merged" {
        "merged".to_owned()
    } else if let Some(live) = live_state {
        live.to_owned()
    } else {
        entry_state.to_owned()
    }
}

/// Dependency counts include the same rows that `get_dependencies` returns: every edge
/// where the pull request is the child, plus edges from visible children where it is
/// the parent.
#[allow(clippy::too_many_lines)]
async fn load_edges(
    conn: &mut SqliteConnection,
    account_id: &str,
    only_id: Option<&str>,
    roles: &HashMap<String, u8>,
    heads: &SelectedHeads,
    aggregates: &mut HashMap<String, PrAggregates>,
) -> Result<()> {
    let edge_rows = sqlx::query(EDGES_SQL)
        .bind(account_id)
        .bind(only_id)
        .fetch_all(&mut *conn)
        .await?;
    if !edge_rows.is_empty() {
        let meta_rows = sqlx::query(EDGE_META_SQL)
            .bind(account_id)
            .fetch_all(&mut *conn)
            .await?;
        let mut meta: HashMap<String, (String, bool)> = HashMap::with_capacity(meta_rows.len());
        for row in &meta_rows {
            meta.insert(row.try_get(0)?, (row.try_get(1)?, row.try_get(2)?));
        }
        // A single-PR selection loaded only its own roles, but its children need theirs too.
        let all_roles;
        let roles = if only_id.is_some() {
            all_roles = load_roles(conn, account_id, None).await?;
            &all_roles
        } else {
            roles
        };
        let is_pr_visible = |pr_id: &str| {
            let bits = roles.get(pr_id).copied().unwrap_or(0);
            meta.get(pr_id).is_some_and(|(_, included)| {
                (bits & ROLE_AUTHORED) != 0 || ((bits & ROLE_MAINTAINER) != 0 && *included)
            })
        };

        let mut dep_edges: HashMap<&str, HashSet<&str>> = HashMap::new();
        for row in &edge_rows {
            let edge_id: &str = row.try_get(0)?;
            let child_id: &str = row.try_get(1)?;
            let parent_id: Option<&str> = row.try_get(2)?;
            let kind: &str = row.try_get(3)?;

            if let Some(parent_id) =
                parent_id.filter(|id| heads.contains_key(*id) && is_pr_visible(child_id))
            {
                dep_edges.entry(parent_id).or_default().insert(edge_id);
            }
            let Some(agg) = aggregates.get_mut(child_id) else {
                continue;
            };
            dep_edges.entry(child_id).or_default().insert(edge_id);

            let parent_state = parent_id.and_then(|id| meta.get(id).map(|m| m.0.as_str()));
            let hint = if kind == "cycle" {
                Some("dependency cycle")
            } else if kind == "deleted_branch" {
                Some("base branch was deleted")
            } else if kind == "closed_parent" || kind == "native_stack" {
                // Native stack edges are evaluated below using effective_stack_state,
                // where `merged` stays terminal even if the live PR row lags behind.
                None
            } else if parent_state == Some("open") {
                Some("parent pull request is still open")
            } else if kind == "invisible_parent" && parent_state.is_none() {
                Some("parent pull request is not visible")
            } else {
                None
            };
            // `MIN` semantics: keep the lexicographically smallest hint.
            if let Some(hint) = hint {
                agg.blocking_hint =
                    Some(agg.blocking_hint.map_or(hint, |current| current.min(hint)));
            }
        }
        for (pr_id, edges) in dep_edges {
            if let Some(agg) = aggregates.get_mut(pr_id) {
                agg.dependency_count = len_u32(edges.len());
            }
        }
    }

    // Native stack hints: also computed when there are no dependency edges at all.
    let stack_rows = sqlx::query(
        "SELECT s.id, e.position, e.pr_id, e.state, p.state \
         FROM pr_stacks s \
         JOIN pr_stack_entries e ON e.account_id = s.account_id AND e.stack_id = s.id \
         LEFT JOIN pull_requests p ON p.account_id = e.account_id AND p.id = e.pr_id \
         WHERE s.account_id = ?1 AND s.is_open = 1 \
         ORDER BY s.stack_number ASC, s.id ASC, e.position ASC",
    )
    .bind(account_id)
    .fetch_all(&mut *conn)
    .await?;
    let mut current_stack: Option<String> = None;
    let mut saw_closed = false;
    let mut saw_open = false;
    let mut saw_unknown = false;
    for row in &stack_rows {
        let stack_id: &str = row.try_get(0)?;
        let entry_pr_id: Option<&str> = row.try_get(2)?;
        let entry_state: &str = row.try_get(3)?;
        let live_state: Option<&str> = row.try_get(4)?;
        if current_stack.as_deref() != Some(stack_id) {
            current_stack = Some(stack_id.to_owned());
            saw_closed = false;
            saw_open = false;
            saw_unknown = false;
        }
        if let Some(agg) = entry_pr_id.and_then(|id| aggregates.get_mut(id)) {
            let hint = if saw_closed {
                Some("closed pull request in lower stack layer")
            } else if saw_open {
                Some("lower pull request in stack is still open")
            } else if saw_unknown {
                Some("stack status is incomplete")
            } else {
                None
            };
            if let Some(hint) = hint {
                agg.blocking_hint =
                    Some(agg.blocking_hint.map_or(hint, |current| current.min(hint)));
            }
        }
        match effective_stack_state(entry_state, live_state).as_str() {
            "closed" => saw_closed = true,
            "open" => saw_open = true,
            "merged" => {}
            _ => saw_unknown = true,
        }
    }
    Ok(())
}

/// Current-head checks of every selected PR, grouped by PR id.
async fn load_checks(
    conn: &mut SqliteConnection,
    account_id: &str,
    only_id: Option<&str>,
    heads: &SelectedHeads,
) -> Result<HashMap<String, Vec<CheckInput>>> {
    let rows = sqlx::query(CHECKS_SQL)
        .bind(account_id)
        .bind(only_id)
        .fetch_all(conn)
        .await?;
    group_checks(&rows, heads, true)
}

/// Like [`load_checks`] for the whole account, without links and completion times.
async fn load_compact_checks(
    conn: &mut SqliteConnection,
    account_id: &str,
    heads: &SelectedHeads,
) -> Result<HashMap<String, Vec<CheckInput>>> {
    let rows = sqlx::query(CHECKS_COMPACT_SQL)
        .bind(account_id)
        .fetch_all(conn)
        .await?;
    group_checks(&rows, heads, false)
}

/// `with_details` tells whether the rows carry `completed_at` and `details_url`.
fn group_checks(
    rows: &[SqliteRow],
    heads: &SelectedHeads,
    with_details: bool,
) -> Result<HashMap<String, Vec<CheckInput>>> {
    let mut checks: HashMap<String, Vec<CheckInput>> = HashMap::with_capacity(heads.len());
    for row in rows {
        let pr_id: &str = row.try_get(1)?;
        let check_head: &str = row.try_get(4)?;
        if heads.get(pr_id).and_then(Option::as_deref) != Some(check_head) {
            continue;
        }
        let (completed_at, url) = if with_details {
            (
                parse_opt_ts(row.try_get::<Option<&str>, _>(10)?)?,
                row.try_get(11)?,
            )
        } else {
            (None, row.try_get(10)?)
        };
        let check = CheckInput {
            id: row.try_get(0)?,
            name: row.try_get(2)?,
            provider: row.try_get(3)?,
            head_sha: check_head.to_owned(),
            status: row.try_get(5)?,
            conclusion: row.try_get(6)?,
            is_required: row.try_get::<Option<i64>, _>(7)?.map(|v| v != 0),
            attempt: row.try_get(8)?,
            started_at: parse_opt_ts(row.try_get::<Option<&str>, _>(9)?)?,
            completed_at,
            url,
        };
        if let Some(list) = checks.get_mut(pr_id) {
            list.push(check);
        } else {
            checks.insert(pr_id.to_owned(), vec![check]);
        }
    }
    Ok(checks)
}

/// Searchable linked-issue text, grouped by PR id.
async fn load_issue_text(
    conn: &mut SqliteConnection,
    account_id: &str,
) -> Result<HashMap<String, String>> {
    let rows = sqlx::query(ISSUE_TEXT_SQL)
        .bind(account_id)
        .fetch_all(conn)
        .await?;
    let mut texts = HashMap::with_capacity(rows.len());
    for row in &rows {
        texts.insert(row.try_get("pr_id")?, row.try_get("text")?);
    }
    Ok(texts)
}

struct RawRecords {
    rows: Vec<SqliteRow>,
    aggregates: HashMap<String, PrAggregates>,
    checks: HashMap<String, Vec<CheckInput>>,
    issue_texts: HashMap<String, String>,
    stacks: HashMap<String, PrStackSummary>,
}

/// Runs the flat record queries. The caller provides the read transaction.
async fn fetch_records(
    conn: &mut SqliteConnection,
    account_id: &str,
    selector: Selector<'_>,
) -> Result<RawRecords> {
    let only_id = selector.only_id;
    let base_rows = sqlx::query(BASE_PRS_SQL)
        .bind(account_id)
        .bind(selector.state.map(PrState::as_str))
        .bind(only_id)
        .fetch_all(&mut *conn)
        .await?;
    let roles = load_roles(&mut *conn, account_id, only_id).await?;

    let mut rows = Vec::with_capacity(base_rows.len());
    let mut heads = SelectedHeads::with_capacity(base_rows.len());
    let mut aggregates = HashMap::with_capacity(base_rows.len());
    for row in base_rows {
        let pr_id: &str = row.try_get(0)?;
        let role_bits = roles.get(pr_id).copied().unwrap_or(0);
        if is_selected(role_bits, row.try_get(35)?, selector.view) {
            heads.insert(pr_id.to_owned(), row.try_get(14)?);
            aggregates.insert(
                pr_id.to_owned(),
                PrAggregates {
                    role_bits,
                    ..PrAggregates::default()
                },
            );
            rows.push(row);
        }
    }
    if heads.is_empty() {
        return Ok(RawRecords {
            rows,
            aggregates,
            checks: HashMap::new(),
            issue_texts: HashMap::new(),
            stacks: HashMap::new(),
        });
    }

    load_reviews(&mut *conn, account_id, only_id, &heads, &mut aggregates).await?;
    load_threads(&mut *conn, account_id, only_id, &mut aggregates).await?;
    load_artifacts(&mut *conn, account_id, only_id, &heads, &mut aggregates).await?;
    load_issue_counts(&mut *conn, account_id, only_id, &mut aggregates).await?;
    load_edges(
        &mut *conn,
        account_id,
        only_id,
        &roles,
        &heads,
        &mut aggregates,
    )
    .await?;
    let checks = load_checks(&mut *conn, account_id, only_id, &heads).await?;
    let issue_texts = if selector.with_issue_text {
        load_issue_text(conn, account_id).await?
    } else {
        HashMap::new()
    };

    let stacks = load_stack_summaries(&mut *conn, account_id, &heads).await?;
    Ok(RawRecords {
        rows,
        aggregates,
        checks,
        issue_texts,
        stacks,
    })
}

/// Whether a pull request is visible and belongs to the requested view.
fn is_selected(role_bits: u8, scope_included: bool, view: Option<RoleKind>) -> bool {
    let is_authored = (role_bits & ROLE_AUTHORED) != 0;
    let is_maintainer = scope_included && (role_bits & ROLE_MAINTAINER) != 0;
    let view_matches = match view {
        None => true,
        Some(RoleKind::Authored) => is_authored,
        Some(RoleKind::Maintainer) => is_maintainer,
    };
    (is_authored || is_maintainer) && view_matches
}

/// Native stack summaries for the selected heads, keyed by pull request id.
async fn load_stack_summaries(
    conn: &mut SqliteConnection,
    account_id: &str,
    heads: &SelectedHeads,
) -> Result<HashMap<String, PrStackSummary>> {
    let mut out = HashMap::new();
    let rows = sqlx::query(
        "SELECT e.pr_id, s.id, s.stack_number, s.trunk_ref, e.position, \
                (SELECT COUNT(*) FROM pr_stack_entries e2 \
                 WHERE e2.account_id = s.account_id AND e2.stack_id = s.id), \
                s.incomplete OR EXISTS (SELECT 1 FROM pr_stack_entries e3 LEFT JOIN pull_requests p3 ON p3.account_id = e3.account_id AND p3.id = e3.pr_id WHERE e3.account_id = s.account_id AND e3.stack_id = s.id AND e3.position < e.position AND (CASE WHEN p3.state = 'merged' OR e3.state = 'merged' THEN 'merged' WHEN p3.state IS NOT NULL THEN p3.state ELSE e3.state END) NOT IN ('open', 'closed', 'merged')), \
                EXISTS ( \
                    SELECT 1 FROM pr_stack_entries e2 \
                    LEFT JOIN pull_requests p2 \
                        ON p2.account_id = e2.account_id AND p2.id = e2.pr_id \
                    WHERE e2.account_id = s.account_id AND e2.stack_id = s.id \
                      AND e2.position < e.position \
                      AND (CASE WHEN p2.state = 'merged' OR e2.state = 'merged' THEN 'merged' WHEN p2.state IS NOT NULL THEN p2.state ELSE e2.state END) <> 'merged' \
                ) \
         FROM pr_stacks s \
         JOIN pr_stack_entries e ON e.account_id = s.account_id AND e.stack_id = s.id \
         WHERE s.account_id = ?1 AND s.is_open = 1 \
         ORDER BY s.stack_number ASC, s.id ASC, e.position ASC",
    )
    .bind(account_id)
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        let Some(pr_id): Option<String> = row.try_get(0)? else {
            continue;
        };
        if out.contains_key(&pr_id) || !heads.contains_key(&pr_id) {
            continue;
        }
        let stack_number: i64 = row.try_get(2)?;
        let position: i64 = row.try_get(4)?;
        let size: i64 = row.try_get(5)?;
        out.insert(
            pr_id,
            PrStackSummary {
                stack_id: row.try_get(1)?,
                stack_number,
                trunk_ref: row.try_get(3)?,
                position: u32::try_from(position).unwrap_or(0),
                size: u32::try_from(size).unwrap_or(0),
                blocked_by_lower_layer: row.try_get(7)?,
                incomplete: row.try_get(6)?,
            },
        );
    }
    Ok(out)
}

fn build_records(
    mut raw: RawRecords,
    selector: Selector<'_>,
    now: DateTime<Utc>,
) -> Result<Vec<Record>> {
    let mut records = Vec::with_capacity(raw.rows.len());
    for row in &raw.rows {
        let id = row.try_get::<String, _>(0)?;
        let aggregates = raw.aggregates.remove(&id).unwrap_or_default();
        let pr_checks = raw.checks.remove(&id).unwrap_or_default();
        let issue_text = raw.issue_texts.remove(&id).unwrap_or_default();
        let mut record = map_record(
            row,
            id,
            pr_checks,
            issue_text,
            &aggregates,
            selector.preferred,
            now,
        )?;
        let stack = raw.stacks.remove(&record.item.id);
        record.item.stack = stack;
        let roles = &record.item.roles;
        if !roles.is_empty() && selector.view.is_none_or(|v| roles.contains(&v)) {
            records.push(record);
        }
    }
    Ok(records)
}

/// Loads visible records with flat queries inside one read snapshot.
async fn load_records(
    pool: &SqlitePool,
    account_id: &str,
    selector: Selector<'_>,
    now: DateTime<Utc>,
) -> Result<Vec<Record>> {
    let mut tx = pool.begin().await?;
    let raw = fetch_records(&mut tx, account_id, selector).await?;
    tx.commit().await?;
    build_records(raw, selector, now)
}

const BUCKETS: [&str; 11] = [
    "needs_attention",
    "waiting_on_other",
    "review",
    "ci_failed",
    "ci_pending",
    "ready_candidate",
    "stale",
    "drafts",
    "unread",
    "pinned",
    "snoozed",
];

/// Everything bucket membership and the non-text filters depend on.
#[derive(Clone, Copy)]
#[allow(clippy::struct_excessive_bools)]
struct Facts {
    summary: TriageSummary,
    is_draft: bool,
    unread: bool,
    pinned: bool,
    snoozed: bool,
}

fn item_facts(item: &PrListItem) -> Facts {
    let has = |kind: BlockerKind| item.triage.all_signals.iter().any(|s| s.kind == kind);
    Facts {
        summary: TriageSummary {
            primary_blocker: item.triage.primary_blocker,
            attention_side: item.triage.attention_side,
            has_review_required: has(BlockerKind::ReviewRequired),
            has_ready_candidate: has(BlockerKind::ReadyCandidate),
            has_stale: has(BlockerKind::Stale),
            check_state: item.check_state,
            checks_pending: item.checks_pending,
        },
        is_draft: item.is_draft,
        unread: item.unread,
        pinned: item.pinned,
        snoozed: item.snoozed,
    }
}

fn in_bucket(facts: Facts, bucket: &str) -> bool {
    let summary = facts.summary;
    match bucket {
        "needs_attention" => summary.attention_side == AttentionSide::NeedsMyAttention,
        "waiting_on_other" => summary.attention_side == AttentionSide::WaitingOnOther,
        "review" => summary.has_review_required,
        "ci_failed" => summary.check_state == CheckSummaryState::Failure,
        "ci_pending" => summary.checks_pending > 0,
        "ready_candidate" => summary.has_ready_candidate,
        "stale" => summary.has_stale,
        "drafts" => facts.is_draft,
        "unread" => facts.unread,
        "pinned" => facts.pinned,
        "snoozed" => facts.snoozed,
        _ => false,
    }
}

/// Counts the buckets of the given open pull requests.
fn bucket_counts(open: impl Iterator<Item = Facts>) -> BucketCounts {
    let mut totals: HashMap<&str, u32> = HashMap::with_capacity(BUCKETS.len());
    let mut total_open = 0;
    for facts in open {
        total_open += 1;
        for bucket in BUCKETS {
            if (bucket == "snoozed" || !facts.snoozed) && in_bucket(facts, bucket) {
                *totals.entry(bucket).or_default() += 1;
            }
        }
    }
    let get = |key| totals.get(key).copied().unwrap_or(0);
    BucketCounts {
        total_open,
        needs_attention: get("needs_attention"),
        waiting_on_other: get("waiting_on_other"),
        review: get("review"),
        ci_failed: get("ci_failed"),
        ci_pending: get("ci_pending"),
        ready_candidate: get("ready_candidate"),
        stale: get("stale"),
        drafts: get("drafts"),
        unread: get("unread"),
        pinned: get("pinned"),
        snoozed: get("snoozed"),
    }
}

/// Filters that need neither repository, author nor search text.
fn matches_facts(facts: Facts, params: &PrQueryParams) -> bool {
    let bucket = params.bucket.as_deref();
    let want_snoozed = params.snoozed == Some(true) || bucket == Some("snoozed");
    facts.snoozed == want_snoozed
        && bucket.is_none_or(|b| in_bucket(facts, b))
        && params.draft.is_none_or(|v| facts.is_draft == v)
        && params
            .blocker
            .is_none_or(|v| facts.summary.primary_blocker == v)
        && params
            .attention
            .is_none_or(|v| facts.summary.attention_side == v)
        && params.ci.is_none_or(|v| facts.summary.check_state == v)
        && params.unread.is_none_or(|v| facts.unread == v)
        && params.pinned.is_none_or(|v| facts.pinned == v)
}

fn matches_params(record: &Record, params: &PrQueryParams, needle: Option<&str>) -> bool {
    let item = &record.item;
    let text_matches = || {
        needle.is_none_or(|q| {
            let number = q.strip_prefix('#').unwrap_or(q);
            item.number.to_string() == number
                || [
                    &item.title,
                    &item.repo_full_name,
                    &item.author_login,
                    &record.issue_text,
                ]
                .into_iter()
                .chain(item.labels.iter())
                .any(|field| field.to_lowercase().contains(q))
        })
    };
    matches_facts(item_facts(item), params)
        && params
            .repo
            .as_deref()
            .is_none_or(|v| item.repo_full_name.eq_ignore_ascii_case(v))
        && params
            .org
            .as_deref()
            .is_none_or(|v| record.repo_owner.eq_ignore_ascii_case(v))
        && params
            .author
            .as_deref()
            .is_none_or(|v| item.author_login.eq_ignore_ascii_case(v))
        && text_matches()
}

#[derive(Clone, Copy)]
struct SortKey<'a> {
    pinned: bool,
    needs_attention: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    id: &'a str,
}

/// Total order of the list: pinned first, then the requested key, then id.
fn compare_keys(a: SortKey<'_>, b: SortKey<'_>, sort: &str) -> Ordering {
    let primary = match sort {
        "created" => a.created_at.cmp(&b.created_at),
        "attention" => b
            .needs_attention
            .cmp(&a.needs_attention)
            .then_with(|| b.updated_at.cmp(&a.updated_at)),
        _ => b.updated_at.cmp(&a.updated_at),
    };
    b.pinned
        .cmp(&a.pinned)
        .then(primary)
        .then_with(|| a.id.cmp(b.id))
}

fn item_key(item: &PrListItem) -> SortKey<'_> {
    SortKey {
        pinned: item.pinned,
        needs_attention: item.triage.attention_side == AttentionSide::NeedsMyAttention,
        created_at: item.created_at,
        updated_at: item.updated_at,
        id: &item.id,
    }
}

/// Totals over the whole selection, independent of the returned page.
struct Totals {
    total: u32,
    filtered_total: u32,
    bucket_counts: BucketCounts,
}

#[derive(Clone, Copy)]
struct Paging {
    limit: u32,
    offset: u32,
    end: u32,
}

impl Paging {
    fn new(params: &PrQueryParams) -> Self {
        let limit = params.limit.unwrap_or(50).clamp(1, 200);
        let offset = params
            .cursor
            .as_deref()
            .and_then(|c| c.parse::<u32>().ok())
            .unwrap_or_else(|| {
                params
                    .page
                    .unwrap_or(1)
                    .saturating_sub(1)
                    .saturating_mul(limit)
            });
        Self {
            limit,
            offset,
            end: offset.saturating_add(limit),
        }
    }

    /// Orders only as much of `matched` as needed and returns the requested page.
    fn select<T>(
        self,
        mut matched: Vec<T>,
        compare: impl Fn(&T, &T) -> Ordering,
    ) -> Result<Vec<T>> {
        let page_end = usize::try_from(self.end)?;
        if page_end < matched.len() {
            matched.select_nth_unstable_by(page_end, &compare);
            matched.truncate(page_end);
        }
        matched.sort_unstable_by(&compare);
        Ok(matched
            .into_iter()
            .skip(usize::try_from(self.offset)?)
            .collect())
    }

    fn response(
        self,
        items: Vec<PrListItem>,
        totals: Totals,
        sync: (Option<DateTime<Utc>>, bool),
    ) -> PrListResponse {
        let (last_sync_at, coverage_complete) = sync;
        PrListResponse {
            items,
            total: totals.total,
            filtered_total: totals.filtered_total,
            bucket_counts: totals.bucket_counts,
            page: (self.offset / self.limit).saturating_add(1),
            limit: self.limit,
            next_cursor: (self.end < totals.filtered_total).then(|| self.end.to_string()),
            last_sync_at,
            coverage_complete,
        }
    }
}

/// What counting, filtering and ordering need to know about one pull request.
struct CompactRecord {
    id: String,
    state: PrState,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    facts: Facts,
    /// Result of the repository, organisation and author filters.
    scope_matches: bool,
}

impl CompactRecord {
    fn sort_key(&self) -> SortKey<'_> {
        SortKey {
            pinned: self.facts.pinned,
            needs_attention: self.facts.summary.attention_side == AttentionSide::NeedsMyAttention,
            created_at: self.created_at,
            updated_at: self.updated_at,
            id: &self.id,
        }
    }
}

#[derive(Default)]
struct CompactScan {
    records: Vec<CompactRecord>,
    /// Kept so that the result page is hydrated without repeating these queries.
    aggregates: HashMap<String, PrAggregates>,
}

fn map_compact(
    row: &SqliteRow,
    checks: Vec<CheckInput>,
    aggregates: &PrAggregates,
    head_sha: Option<String>,
    view: RoleKind,
    now: DateTime<Utc>,
) -> Result<CompactRecord> {
    let scope_included: bool = row.try_get(15)?;
    let state = parse_state(row.try_get::<&str, _>(3)?);
    let is_draft: bool = row.try_get(4)?;
    let created_at = parse_ts(row.try_get::<&str, _>(10)?)?;
    let updated_at = parse_ts(row.try_get::<&str, _>(11)?)?;
    let input = TriageInput {
        state,
        is_draft,
        mergeability: Mergeability::from_wire(row.try_get::<&str, _>(6)?),
        head_sha,
        // Summaries carry no links.
        pr_url: String::new(),
        created_at,
        updated_at,
        last_activity_at: parse_opt_ts(row.try_get::<Option<&str>, _>(22)?)?,
        last_human_activity_at: parse_opt_ts(row.try_get::<Option<&str>, _>(21)?)?,
        observed_at: parse_ts(row.try_get::<&str, _>(14)?)?,
        in_merge_queue: row.try_get(7)?,
        review_decision: row.try_get(8)?,
        approvals: aggregates.reviews.approvals,
        approvals_on_head: aggregates.reviews.approvals_on_head,
        changes_requested: aggregates.reviews.changes,
        changes_requested_at: aggregates.reviews.changes_at,
        pushed_since_changes_requested: aggregates.reviews.pushed_since,
        unresolved_threads: aggregates.unresolved_threads,
        checks_observable: row.try_get(9)?,
        checks,
        viewer_is_author: (aggregates.role_bits & ROLE_AUTHORED) != 0,
        viewer_is_maintainer: scope_included && (aggregates.role_bits & ROLE_MAINTAINER) != 0,
        blocking_dependency: aggregates.blocking_hint.map(str::to_owned),
    };

    let version: i64 = row.try_get(13)?;
    let snoozed_until = parse_opt_ts(row.try_get::<Option<&str>, _>(19)?)?;
    let unread = is_unread(
        version,
        parse_opt_ts(row.try_get::<Option<&str>, _>(12)?)?,
        row.try_get(16)?,
        parse_opt_ts(row.try_get::<Option<&str>, _>(17)?)?,
    );
    Ok(CompactRecord {
        id: row.try_get(0)?,
        state,
        created_at,
        updated_at,
        facts: Facts {
            summary: compute_triage_summary(&input, view, now),
            is_draft,
            unread,
            pinned: row.try_get(18)?,
            snoozed: is_snoozed(snoozed_until, row.try_get(20)?, version, now),
        },
        scope_matches: true,
    })
}

/// Full name and owner of every repository, by id.
async fn load_repositories(
    conn: &mut SqliteConnection,
    account_id: &str,
) -> Result<HashMap<String, (String, String)>> {
    let rows = sqlx::query(REPOSITORIES_SQL)
        .bind(account_id)
        .fetch_all(conn)
        .await?;
    let mut repositories = HashMap::with_capacity(rows.len());
    for row in &rows {
        repositories.insert(row.try_get(0)?, (row.try_get(1)?, row.try_get(2)?));
    }
    Ok(repositories)
}

/// Applies the repository, organisation and author filters to a compact row.
fn matches_scope(
    row: &SqliteRow,
    params: &PrQueryParams,
    repositories: &HashMap<String, (String, String)>,
) -> Result<bool> {
    if let Some(author) = params.author.as_deref()
        && !row.try_get::<&str, _>(2)?.eq_ignore_ascii_case(author)
    {
        return Ok(false);
    }
    if params.repo.is_none() && params.org.is_none() {
        return Ok(true);
    }
    Ok(repositories
        .get(row.try_get::<&str, _>(1)?)
        .is_some_and(|(full_name, owner)| {
            params
                .repo
                .as_deref()
                .is_none_or(|v| full_name.eq_ignore_ascii_case(v))
                && params
                    .org
                    .as_deref()
                    .is_none_or(|v| owner.eq_ignore_ascii_case(v))
        }))
}

/// First phase of the list: summarises every candidate without building list items.
async fn scan_compact(
    conn: &mut SqliteConnection,
    account_id: &str,
    params: &PrQueryParams,
    view: RoleKind,
    state: PrState,
    now: DateTime<Utc>,
) -> Result<CompactScan> {
    let query = if state == PrState::Open {
        sqlx::query(BASE_LIST_OPEN_SQL).bind(account_id)
    } else {
        sqlx::query(BASE_LIST_SQL)
            .bind(account_id)
            .bind(state.as_str())
    };
    let base_rows = query.fetch_all(&mut *conn).await?;
    let roles = load_role_bits(&mut *conn, account_id).await?;

    let mut rows = Vec::with_capacity(base_rows.len());
    let mut heads = SelectedHeads::with_capacity(base_rows.len());
    let mut aggregates = HashMap::with_capacity(base_rows.len());
    for row in base_rows {
        let pr_id: &str = row.try_get(0)?;
        let role_bits = roles.get(pr_id).copied().unwrap_or(0);
        if is_selected(role_bits, row.try_get(15)?, Some(view)) {
            heads.insert(pr_id.to_owned(), row.try_get(5)?);
            aggregates.insert(
                pr_id.to_owned(),
                PrAggregates {
                    role_bits,
                    ..PrAggregates::default()
                },
            );
            rows.push(row);
        }
    }
    if heads.is_empty() {
        return Ok(CompactScan::default());
    }

    load_reviews(&mut *conn, account_id, None, &heads, &mut aggregates).await?;
    load_threads(&mut *conn, account_id, None, &mut aggregates).await?;
    load_issue_counts(&mut *conn, account_id, None, &mut aggregates).await?;
    load_edges(
        &mut *conn,
        account_id,
        None,
        &roles,
        &heads,
        &mut aggregates,
    )
    .await?;
    let mut checks = load_compact_checks(&mut *conn, account_id, &heads).await?;
    let repositories = if params.repo.is_some() || params.org.is_some() {
        load_repositories(conn, account_id).await?
    } else {
        HashMap::new()
    };

    let mut records = Vec::with_capacity(rows.len());
    for row in &rows {
        let pr_id: &str = row.try_get(0)?;
        let pr_aggregates = aggregates.get(pr_id).copied().unwrap_or_default();
        let mut record = map_compact(
            row,
            checks.remove(pr_id).unwrap_or_default(),
            &pr_aggregates,
            heads.remove(pr_id).flatten(),
            view,
            now,
        )?;
        record.scope_matches = matches_scope(row, params, &repositories)?;
        records.push(record);
    }
    Ok(CompactScan {
        records,
        aggregates,
    })
}

/// Second phase of the list: builds full items for one page, in the order of `page_ids`.
async fn hydrate_ids(
    conn: &mut SqliteConnection,
    account_id: &str,
    page_ids: &[&str],
    aggregates: &mut HashMap<String, PrAggregates>,
    view: RoleKind,
    now: DateTime<Utc>,
) -> Result<Vec<PrListItem>> {
    if page_ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids_json = serde_json::to_string(page_ids)?;
    let rows = sqlx::query(BASE_PRS_BY_IDS_SQL)
        .bind(account_id)
        .bind(ids_json.as_str())
        .fetch_all(&mut *conn)
        .await?;
    let mut heads = SelectedHeads::with_capacity(rows.len());
    for row in &rows {
        heads.insert(row.try_get(0)?, row.try_get(14)?);
    }
    let mut page_aggregates: HashMap<String, PrAggregates> = page_ids
        .iter()
        .filter_map(|id| aggregates.remove_entry(*id))
        .collect();
    let artifact_rows = sqlx::query(ARTIFACTS_BY_IDS_SQL)
        .bind(account_id)
        .bind(ids_json.as_str())
        .fetch_all(&mut *conn)
        .await?;
    add_artifacts(&artifact_rows, &heads, &mut page_aggregates)?;
    let check_rows = sqlx::query(CHECKS_BY_IDS_SQL)
        .bind(account_id)
        .bind(ids_json.as_str())
        .fetch_all(&mut *conn)
        .await?;
    let stacks = load_stack_summaries(&mut *conn, account_id, &heads).await?;

    let raw = RawRecords {
        rows,
        aggregates: page_aggregates,
        checks: group_checks(&check_rows, &heads, true)?,
        issue_texts: HashMap::new(),
        stacks,
    };
    let selector = Selector {
        view: Some(view),
        preferred: Some(view),
        ..Selector::default()
    };
    let mut by_id: HashMap<String, PrListItem> = build_records(raw, selector, now)?
        .into_iter()
        .map(|r| (r.item.id.clone(), r.item))
        .collect();
    Ok(page_ids.iter().filter_map(|id| by_id.remove(*id)).collect())
}

/// List without search text: two-phase read inside one transaction.
async fn list_prs_compact(
    pool: &SqlitePool,
    account_id: &str,
    params: &PrQueryParams,
    view: RoleKind,
    state: PrState,
    now: DateTime<Utc>,
) -> Result<PrListResponse> {
    let mut tx = pool.begin().await?;
    let CompactScan {
        records,
        mut aggregates,
    } = scan_compact(&mut tx, account_id, params, view, state, now).await?;
    let counts = bucket_counts(
        records
            .iter()
            .filter(|r| r.state == PrState::Open)
            .map(|r| r.facts),
    );
    let total = len_u32(records.iter().filter(|r| r.state == state).count());
    let matched: Vec<&CompactRecord> = records
        .iter()
        .filter(|r| r.state == state && r.scope_matches && matches_facts(r.facts, params))
        .collect();
    let totals = Totals {
        total,
        filtered_total: len_u32(matched.len()),
        bucket_counts: counts,
    };

    let paging = Paging::new(params);
    let sort = params.sort.as_deref().unwrap_or("updated");
    let page = paging.select(matched, |a: &&CompactRecord, b: &&CompactRecord| {
        compare_keys(a.sort_key(), b.sort_key(), sort)
    })?;
    let page_ids: Vec<&str> = page.iter().map(|r| r.id.as_str()).collect();
    let items = hydrate_ids(&mut tx, account_id, &page_ids, &mut aggregates, view, now).await?;
    tx.commit().await?;

    let sync = account_sync(pool, account_id).await?;
    Ok(paging.response(items, totals, sync))
}

/// List with search text, which needs the full record of every candidate.
async fn list_prs_search(
    pool: &SqlitePool,
    account_id: &str,
    params: &PrQueryParams,
    view: RoleKind,
    state: PrState,
    needle: &str,
    now: DateTime<Utc>,
) -> Result<PrListResponse> {
    let selector = Selector {
        view: Some(view),
        state: Some(state),
        only_id: None,
        preferred: Some(view),
        with_issue_text: true,
    };
    let records = load_records(pool, account_id, selector, now).await?;
    let counts = bucket_counts(
        records
            .iter()
            .filter(|r| r.item.state == PrState::Open)
            .map(|r| item_facts(&r.item)),
    );
    let total = len_u32(records.iter().filter(|r| r.item.state == state).count());
    // Sort references so that only the returned page is ever moved.
    let matched: Vec<&Record> = records
        .iter()
        .filter(|r| r.item.state == state && matches_params(r, params, Some(needle)))
        .collect();
    let totals = Totals {
        total,
        filtered_total: len_u32(matched.len()),
        bucket_counts: counts,
    };

    let paging = Paging::new(params);
    let sort = params.sort.as_deref().unwrap_or("updated");
    let items: Vec<PrListItem> = paging
        .select(matched, |a: &&Record, b: &&Record| {
            compare_keys(item_key(&a.item), item_key(&b.item), sort)
        })?
        .into_iter()
        .map(|r| r.item.clone())
        .collect();

    let sync = account_sync(pool, account_id).await?;
    Ok(paging.response(items, totals, sync))
}

pub async fn list_prs(
    pool: &SqlitePool,
    account_id: &str,
    params: &PrQueryParams,
    now: DateTime<Utc>,
) -> Result<PrListResponse> {
    let view = params.view.unwrap_or(RoleKind::Maintainer);
    let state = params.state.unwrap_or(PrState::Open);
    let needle = params
        .q
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_lowercase);
    match needle {
        Some(needle) => list_prs_search(pool, account_id, params, view, state, &needle, now).await,
        None => list_prs_compact(pool, account_id, params, view, state, now).await,
    }
}

async fn visible_head(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr_id: &str,
) -> Result<Option<(Option<String>, bool)>> {
    let row = sqlx::query(concat!(
        "SELECT p.head_sha, p.checks_observable FROM pull_requests p
         WHERE p.account_id = ?1 AND p.id = ?2 AND ",
        visible_pr!()
    ))
    .bind(account_id)
    .bind(pr_id)
    .fetch_optional(conn)
    .await?;
    row.map(|r| Ok((r.try_get("head_sha")?, r.try_get("checks_observable")?)))
        .transpose()
}

pub async fn get_pr_timeline(
    pool: &SqlitePool,
    account_id: &str,
    pr_id: &str,
    cursor: Option<&str>,
    limit: u32,
) -> Result<TimelinePage> {
    let mut tx = pool.begin().await?;
    if visible_head(&mut tx, account_id, pr_id).await?.is_none() {
        return Ok(TimelinePage {
            items: Vec::new(),
            next_cursor: None,
        });
    }
    let page = fetch_timeline(&mut tx, account_id, pr_id, cursor, limit).await?;
    tx.commit().await?;
    Ok(page)
}

async fn fetch_timeline(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr_id: &str,
    cursor: Option<&str>,
    limit: u32,
) -> Result<TimelinePage> {
    let limit = limit.clamp(1, 200);
    let (before_at, before_id) = cursor.and_then(|c| c.split_once('|')).unzip();
    let rows = sqlx::query(
        "SELECT id, event_type, actor_login, actor_is_bot, summary, url, source_at, observed_at
         FROM pr_events WHERE account_id = ?1 AND pr_id = ?2
           AND (?3 IS NULL OR source_at < ?3 OR (source_at = ?3 AND id < ?4))
         ORDER BY source_at DESC, id DESC LIMIT ?5",
    )
    .bind(account_id)
    .bind(pr_id)
    .bind(before_at)
    .bind(before_id)
    .bind(i64::from(limit) + 1)
    .fetch_all(conn)
    .await?;
    let page_len = usize::try_from(limit)?;
    let next_cursor = if rows.len() > page_len {
        let last = &rows[page_len - 1];
        Some(format!(
            "{}|{}",
            last.try_get::<String, _>("source_at")?,
            last.try_get::<String, _>("id")?
        ))
    } else {
        None
    };
    let items = rows
        .iter()
        .take(page_len)
        .map(|r| {
            Ok(TimelineEventItem {
                id: r.try_get("id")?,
                event_type: r.try_get("event_type")?,
                actor_login: r.try_get("actor_login")?,
                actor_is_bot: r.try_get("actor_is_bot")?,
                summary: r.try_get("summary")?,
                url: r.try_get("url")?,
                source_at: r.try_get("source_at")?,
                observed_at: r.try_get("observed_at")?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(TimelinePage { items, next_cursor })
}

pub async fn get_pr_checks(
    pool: &SqlitePool,
    account_id: &str,
    pr_id: &str,
) -> Result<ChecksResponse> {
    let mut tx = pool.begin().await?;
    let Some((head_sha, observable)) = visible_head(&mut tx, account_id, pr_id).await? else {
        return Ok(ChecksResponse {
            head_sha: None,
            state: CheckSummaryState::Unknown,
            items: Vec::new(),
            ci_details: crate::ci_timings::CiDetailsView::unknown(),
        });
    };
    let items = fetch_check_items(&mut tx, account_id, pr_id, head_sha.as_deref()).await?;
    let ci_details = get_pr_ci_details(
        &mut tx,
        account_id,
        pr_id,
        head_sha.as_deref(),
        &items,
        Utc::now(),
    )
    .await?;
    tx.commit().await?;
    let inputs: Vec<CheckInput> = items
        .iter()
        .map(|c| CheckInput {
            id: c.id.clone(),
            name: c.name.clone(),
            provider: c.provider.clone(),
            head_sha: c.head_sha.clone(),
            status: c.status.clone(),
            conclusion: c.conclusion.clone(),
            is_required: c.is_required,
            attempt: c.attempt,
            started_at: c.started_at,
            completed_at: c.completed_at,
            url: c.details_url.clone(),
        })
        .collect();
    let state = rollup_checks(&inputs, head_sha.as_deref(), observable).state;
    Ok(ChecksResponse {
        head_sha,
        state,
        items,
        ci_details,
    })
}

async fn fetch_check_items(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr_id: &str,
    head: Option<&str>,
) -> Result<Vec<CheckRunItem>> {
    let rows = sqlx::query(
        "SELECT id, head_sha, name, provider, status, conclusion, is_required, attempt,
                details_url, started_at, completed_at
         FROM check_runs WHERE account_id = ?1 AND pr_id = ?2
         ORDER BY started_at DESC, name, attempt DESC, id DESC",
    )
    .bind(account_id)
    .bind(pr_id)
    .fetch_all(conn)
    .await?;
    rows.iter()
        .map(|r| {
            let sha: String = r.try_get("head_sha")?;
            Ok(CheckRunItem {
                id: r.try_get("id")?,
                on_current_head: head == Some(sha.as_str()),
                head_sha: sha,
                name: r.try_get("name")?,
                provider: r.try_get("provider")?,
                status: r.try_get("status")?,
                conclusion: r.try_get("conclusion")?,
                is_required: r.try_get("is_required")?,
                attempt: r.try_get("attempt")?,
                details_url: r.try_get("details_url")?,
                started_at: r.try_get("started_at")?,
                completed_at: r.try_get("completed_at")?,
            })
        })
        .collect()
}

async fn get_reviews(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr_id: &str,
    head: Option<&str>,
) -> Result<Vec<ReviewItem>> {
    let rows = sqlx::query(
        "SELECT id, reviewer_login, reviewer_is_bot, state, commit_sha, body_excerpt, submitted_at
         FROM pr_reviews WHERE account_id = ?1 AND pr_id = ?2 ORDER BY submitted_at DESC",
    )
    .bind(account_id)
    .bind(pr_id)
    .fetch_all(conn)
    .await?;
    rows.iter()
        .map(|r| {
            let sha: Option<String> = r.try_get("commit_sha")?;
            Ok(ReviewItem {
                id: r.try_get("id")?,
                reviewer_login: r.try_get("reviewer_login")?,
                reviewer_is_bot: r.try_get("reviewer_is_bot")?,
                state: r.try_get("state")?,
                on_current_head: sha.is_some() && sha.as_deref() == head,
                commit_sha: sha,
                body_excerpt: r.try_get("body_excerpt")?,
                submitted_at: r.try_get("submitted_at")?,
            })
        })
        .collect()
}

async fn get_threads(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr_id: &str,
) -> Result<Vec<ReviewThreadItem>> {
    let rows = sqlx::query(
        "SELECT id, path, line, is_resolved, is_outdated, updated_at FROM review_threads
         WHERE account_id = ?1 AND pr_id = ?2 ORDER BY is_resolved, updated_at DESC",
    )
    .bind(account_id)
    .bind(pr_id)
    .fetch_all(conn)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(ReviewThreadItem {
                id: r.try_get("id")?,
                path: r.try_get("path")?,
                line: r.try_get("line")?,
                is_resolved: r.try_get("is_resolved")?,
                is_outdated: r.try_get("is_outdated")?,
                updated_at: r.try_get("updated_at")?,
            })
        })
        .collect()
}

async fn get_comments(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr_id: &str,
) -> Result<Vec<CommentItem>> {
    let rows = sqlx::query(
        "SELECT id, thread_id, kind, author_login, author_is_bot, body_excerpt, created_at
         FROM comments WHERE account_id = ?1 AND pr_id = ?2 ORDER BY created_at DESC LIMIT 200",
    )
    .bind(account_id)
    .bind(pr_id)
    .fetch_all(conn)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(CommentItem {
                id: r.try_get("id")?,
                thread_id: r.try_get("thread_id")?,
                kind: r.try_get("kind")?,
                author_login: r.try_get("author_login")?,
                author_is_bot: r.try_get("author_is_bot")?,
                body_excerpt: r.try_get("body_excerpt")?,
                created_at: r.try_get("created_at")?,
            })
        })
        .collect()
}

async fn get_artifacts(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr_id: &str,
    head: Option<&str>,
) -> Result<Vec<ArtifactVersionItem>> {
    let rows = sqlx::query(
        "SELECT artifact_id, version_id, number, name, artifact_type, commit_oid, actor_login,
                created_at, updated_at
         FROM pr_artifact_versions WHERE account_id = ?1 AND pr_id = ?2
         ORDER BY artifact_id, updated_at DESC",
    )
    .bind(account_id)
    .bind(pr_id)
    .fetch_all(conn)
    .await?;
    rows.iter()
        .map(|r| {
            let oid: Option<String> = r.try_get("commit_oid")?;
            let freshness = match (head, oid.as_deref()) {
                (None, _) => ArtifactFreshness::Unknown,
                (_, None) => ArtifactFreshness::Unbound,
                (Some(h), Some(o)) if h == o => ArtifactFreshness::Current,
                _ => ArtifactFreshness::Stale,
            };
            Ok(ArtifactVersionItem {
                artifact_id: r.try_get("artifact_id")?,
                version_id: r.try_get("version_id")?,
                number: r.try_get("number")?,
                name: r.try_get("name")?,
                artifact_type: r.try_get("artifact_type")?,
                commit_oid: oid,
                actor_login: r.try_get("actor_login")?,
                created_at: r.try_get("created_at")?,
                updated_at: r.try_get("updated_at")?,
                freshness,
            })
        })
        .collect()
}

async fn get_issues(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr_id: &str,
) -> Result<Vec<IssueRefItem>> {
    let rows = sqlx::query(
        "SELECT id, issue_repo, issue_number, title, state, link_kind, url, visible
         FROM issue_refs WHERE account_id = ?1 AND pr_id = ?2 AND visible = 1
         ORDER BY issue_number",
    )
    .bind(account_id)
    .bind(pr_id)
    .fetch_all(conn)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(IssueRefItem {
                id: r.try_get("id")?,
                issue_repo: r.try_get("issue_repo")?,
                issue_number: r.try_get("issue_number")?,
                title: r.try_get("title")?,
                state: r.try_get("state")?,
                link_kind: IssueLinkKind::from_wire(&r.try_get::<String, _>("link_kind")?),
                url: r.try_get("url")?,
                visible: r.try_get("visible")?,
            })
        })
        .collect()
}

/// Edges where the PR is the child, or the parent of a visible child.
/// An invisible parent is redacted.
async fn get_dependencies(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr_id: &str,
) -> Result<Vec<DependencyEdgeItem>> {
    let rows = sqlx::query(concat!(
        "SELECT e.id, e.pr_id, e.parent_pr_id, e.parent_label, e.kind, e.evidence,
           (e.parent_pr_id IS NULL OR EXISTS (SELECT 1 FROM pull_requests p
              WHERE p.account_id = e.account_id AND p.id = e.parent_pr_id AND ",
        visible_pr!(),
        ")) AS parent_visible
         FROM dependency_edges e
         WHERE e.account_id = ?1 AND (e.pr_id = ?2 OR (e.parent_pr_id = ?2
           AND EXISTS (SELECT 1 FROM pull_requests p
              WHERE p.account_id = e.account_id AND p.id = e.pr_id AND ",
        visible_pr!(),
        "))) ORDER BY e.id"
    ))
    .bind(account_id)
    .bind(pr_id)
    .fetch_all(conn)
    .await?;
    rows.iter()
        .map(|r| {
            let mut edge = DependencyEdgeItem {
                id: r.try_get("id")?,
                pr_id: r.try_get("pr_id")?,
                parent_pr_id: r.try_get("parent_pr_id")?,
                parent_label: r.try_get("parent_label")?,
                kind: DependencyKind::from_wire(&r.try_get::<String, _>("kind")?),
                evidence: r.try_get("evidence")?,
            };
            if !r.try_get::<bool, _>("parent_visible")? {
                edge.parent_pr_id = None;
                edge.kind = DependencyKind::InvisibleParent;
                "hidden pull request".clone_into(&mut edge.parent_label);
                "Parent is outside the visible scope".clone_into(&mut edge.evidence);
            }
            Ok(edge)
        })
        .collect()
}

/// Native stack layers of the stack containing `pr_id`, ordered by position.
async fn get_stack_layers(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr_id: &str,
) -> Result<Vec<PrStackLayerItem>> {
    let rows = sqlx::query(concat!(
        "SELECT e.position, e.pr_number, e.pr_id, e.state, lp.state, e.draft, e.head_ref,
                EXISTS (
                    SELECT 1 FROM pull_requests p
                    WHERE p.account_id = e.account_id AND p.id = e.pr_id AND ",
        visible_pr!(),
        "
                ) AS is_visible
         FROM pr_stacks s
         JOIN pr_stack_entries e ON e.account_id = s.account_id AND e.stack_id = s.id
         LEFT JOIN pull_requests lp ON lp.account_id = e.account_id AND lp.id = e.pr_id
         WHERE s.account_id = ?1
           AND s.is_open = 1
           AND s.id = (
               SELECT s2.id FROM pr_stacks s2
               JOIN pr_stack_entries e3 ON e3.account_id = s2.account_id
                   AND e3.stack_id = s2.id
               WHERE s2.account_id = ?1 AND s2.is_open = 1 AND e3.pr_id = ?2
               ORDER BY s2.stack_number ASC, s2.id ASC LIMIT 1
           )
         ORDER BY e.position"
    ))
    .bind(account_id)
    .bind(pr_id)
    .fetch_all(&mut *conn)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let position: i64 = row.try_get(0)?;
        let entry_state: &str = row.try_get(3)?;
        let live_state: Option<&str> = row.try_get(4)?;
        let is_visible: bool = row.try_get(7)?;
        out.push(PrStackLayerItem {
            position: u32::try_from(position).unwrap_or(0),
            pr_number: row.try_get(1)?,
            pr_id: if is_visible { row.try_get(2)? } else { None },
            state: effective_stack_state(entry_state, live_state),
            draft: row.try_get(5)?,
            head_ref: if is_visible { row.try_get(6)? } else { None },
        });
    }
    Ok(out)
}

/// The record and every child collection come from one read snapshot.
pub async fn get_pr_detail(
    pool: &SqlitePool,
    account_id: &str,
    pr_id: &str,
    view: RoleKind,
    now: DateTime<Utc>,
) -> Result<Option<PrDetailResponse>> {
    let selector = Selector {
        only_id: Some(pr_id),
        preferred: Some(view),
        ..Selector::default()
    };
    let mut tx = pool.begin().await?;
    let raw = fetch_records(&mut tx, account_id, selector).await?;
    let Some(record) = build_records(raw, selector, now)?.into_iter().next() else {
        return Ok(None);
    };
    let head = record.item.head_sha.as_deref();
    let reviews = get_reviews(&mut tx, account_id, pr_id, head).await?;
    let threads = get_threads(&mut tx, account_id, pr_id).await?;
    let comments = get_comments(&mut tx, account_id, pr_id).await?;
    let checks = fetch_check_items(&mut tx, account_id, pr_id, head).await?;
    let artifacts = get_artifacts(&mut tx, account_id, pr_id, head).await?;
    let issues = get_issues(&mut tx, account_id, pr_id).await?;
    let dependencies = get_dependencies(&mut tx, account_id, pr_id).await?;
    let stack_layers = get_stack_layers(&mut tx, account_id, pr_id).await?;
    let timeline = fetch_timeline(&mut tx, account_id, pr_id, None, 50).await?;
    tx.commit().await?;
    Ok(Some(PrDetailResponse {
        base_sha: record.base_sha,
        changed_since_seen: record.item.unread,
        reviews,
        threads,
        comments,
        checks,
        artifacts,
        issues,
        dependencies,
        stack_layers,
        timeline,
        pr: record.item,
    }))
}

fn aging(open: &[&Record], now: DateTime<Utc>) -> Vec<AgingBucket> {
    let limits = [
        ("<24h", 24),
        ("1-3d", 72),
        ("3-7d", 168),
        ("7-14d", 336),
        (">14d", i64::MAX),
    ];
    let mut buckets: Vec<AgingBucket> = limits
        .iter()
        .map(|(name, _)| AgingBucket {
            bucket: (*name).to_owned(),
            active: 0,
            waiting: 0,
            drafts: 0,
            pr_ids: Vec::new(),
        })
        .collect();
    for record in open {
        let item = &record.item;
        let hours = (now - item.created_at).num_hours();
        let index = limits
            .iter()
            .position(|(_, max)| hours < *max)
            .unwrap_or(limits.len() - 1);
        let bucket = &mut buckets[index];
        if item.is_draft {
            bucket.drafts += 1;
        } else if item.triage.attention_side == AttentionSide::WaitingOnOther {
            bucket.waiting += 1;
        } else {
            bucket.active += 1;
        }
        bucket.pr_ids.push(item.id.clone());
    }
    buckets
}

fn heatmap(open: &[&Record]) -> Vec<RepoBlockerCell> {
    let mut cells: BTreeMap<(&str, &str), RepoBlockerCell> = BTreeMap::new();
    for record in open {
        let item = &record.item;
        let blocker = item.triage.primary_blocker;
        let cell = cells
            .entry((item.repo_full_name.as_str(), blocker.as_str()))
            .or_insert_with(|| RepoBlockerCell {
                repo_full_name: item.repo_full_name.clone(),
                blocker,
                count: 0,
                maintainer_count: 0,
                mine_count: 0,
                pr_ids: Vec::new(),
            });
        cell.count += 1;
        if !item.snoozed {
            cell.maintainer_count += u32::from(item.roles.contains(&RoleKind::Maintainer));
            cell.mine_count += u32::from(item.roles.contains(&RoleKind::Authored));
        }
        cell.pr_ids.push(item.id.clone());
    }
    cells.into_values().collect()
}

fn percentile(sorted_minutes: &[i64], percent: usize) -> Option<f64> {
    let index = (sorted_minutes.len() * percent)
        .div_ceil(100)
        .saturating_sub(1);
    sorted_minutes
        .get(index)
        .map(|m| f64::from(i32::try_from(*m).unwrap_or(i32::MAX)) / 60.0)
}

/// Each pull request is counted once, even when it has both roles.
#[allow(clippy::too_many_lines)]
pub async fn get_analytics(
    pool: &SqlitePool,
    account_id: &str,
    days: u32,
    now: DateTime<Utc>,
) -> Result<AnalyticsResponse> {
    let days = days.clamp(1, 365);
    let start = now - Duration::days(i64::from(days));
    let records = load_records(pool, account_id, Selector::default(), now).await?;
    let open: Vec<&Record> = records
        .iter()
        .filter(|r| r.item.state == PrState::Open)
        .collect();

    let review_rows = sqlx::query(
        "SELECT v.pr_id, MIN(v.submitted_at) AS first_at FROM pr_reviews v
         JOIN pull_requests p ON p.account_id = v.account_id AND p.id = v.pr_id
         WHERE v.account_id = ?1 AND v.reviewer_is_bot = 0 AND v.reviewer_login <> p.author_login
         GROUP BY v.pr_id",
    )
    .bind(account_id)
    .fetch_all(pool)
    .await?;
    let mut first_reviews: HashMap<String, DateTime<Utc>> = HashMap::new();
    for row in &review_rows {
        first_reviews.insert(row.try_get("pr_id")?, row.try_get("first_at")?);
    }

    let reopen_rows = sqlx::query(
        "SELECT pr_id, source_at FROM pr_events
         WHERE account_id = ?1 AND event_type = 'reopened' AND source_at >= ?2",
    )
    .bind(account_id)
    .bind(start)
    .fetch_all(pool)
    .await?;
    let visible: HashSet<&str> = records.iter().map(|r| r.item.id.as_str()).collect();
    let mut reopened = Vec::new();
    for row in &reopen_rows {
        let pr_id: String = row.try_get("pr_id")?;
        if visible.contains(pr_id.as_str()) {
            reopened.push(row.try_get::<DateTime<Utc>, _>("source_at")?);
        }
    }

    // Limitation: `closed_unmerged` and `backlog_end` use only the current state and the
    // final close time. For reopened pull requests, earlier closed intervals are not
    // reconstructed, so those weekly values are approximate.
    let weeks = i64::from(days.div_ceil(7));
    let weekly_flow = (0..weeks)
        .map(|week| {
            let end = now - Duration::days(7 * (weeks - 1 - week));
            let begin = (end - Duration::days(7)).max(start);
            let within = |t: DateTime<Utc>| t > begin && t <= end;
            let tally =
                |f: &dyn Fn(&Record) -> bool| len_u32(records.iter().filter(|r| f(r)).count());
            WeeklyFlowPoint {
                week_start: begin,
                opened: tally(&|r| within(r.item.created_at)),
                merged: tally(&|r| r.merged_at.is_some_and(within)),
                closed_unmerged: tally(&|r| {
                    r.item.state == PrState::Closed && r.closed_at.is_some_and(within)
                }),
                reopened: len_u32(reopened.iter().filter(|t| within(**t)).count()),
                backlog_end: tally(&|r| {
                    r.item.created_at <= end && r.merged_at.or(r.closed_at).is_none_or(|t| t > end)
                }),
            }
        })
        .collect();

    let mut minutes = Vec::new();
    let mut fallback = 0;
    let mut open_without_review = 0;
    for record in records.iter().filter(|r| r.item.created_at >= start) {
        if let Some(first) = first_reviews.get(&record.item.id) {
            let from = record.ready_at.unwrap_or(record.item.created_at);
            fallback += u32::from(record.ready_at.is_none());
            minutes.push((*first - from).num_minutes().max(0));
        } else if record.item.state == PrState::Open {
            open_without_review += 1;
        }
    }
    minutes.sort_unstable();

    let mut merge_minutes: Vec<i64> = records
        .iter()
        .filter(|r| r.item.state == PrState::Merged)
        .filter_map(|r| {
            r.merged_at
                .filter(|merged| *merged >= start)
                .map(|merged| (merged - r.item.created_at).num_minutes().max(0))
        })
        .collect();
    merge_minutes.sort_unstable();

    let (_, coverage_complete) = account_sync(pool, account_id).await?;
    Ok(AnalyticsResponse {
        days,
        coverage_start: start,
        coverage_complete,
        open_total: len_u32(open.len()),
        aging: aging(&open, now),
        heatmap: heatmap(&open),
        weekly_flow,
        first_review: ReviewLatencyStats {
            p50_hours: percentile(&minutes, 50),
            p90_hours: percentile(&minutes, 90),
            sample_size: len_u32(minutes.len()),
            open_without_review,
            from_created_fallback: fallback,
        },
        merge_latency: MergeLatencyStats {
            p50_hours: percentile(&merge_minutes, 50),
            p90_hours: percentile(&merge_minutes, 90),
            sample_size: len_u32(merge_minutes.len()),
        },
    })
}

/// Marks a version as read. `seen_at` holds the pull request's own event watermark,
/// not the click time. A stale version does not advance it.
/// Returns `false` when the pull request is missing or not visible.
pub async fn mark_seen(
    pool: &SqlitePool,
    account_id: &str,
    pr_id: &str,
    version: i64,
    now: DateTime<Utc>,
) -> Result<bool> {
    let result = sqlx::query(concat!(
        "INSERT INTO local_preferences (account_id, pr_id, seen_version, seen_at)
         SELECT p.account_id, p.id, MIN(?3, p.version),
                CASE WHEN ?3 >= p.version
                     THEN COALESCE(p.last_meaningful_event_at, p.synced_at, ?4) END
         FROM pull_requests p WHERE p.account_id = ?1 AND p.id = ?2 AND ",
        visible_pr!(),
        " ON CONFLICT (account_id, pr_id) DO UPDATE SET
           seen_version = MAX(COALESCE(local_preferences.seen_version, 0), excluded.seen_version),
           seen_at = COALESCE(excluded.seen_at, local_preferences.seen_at)"
    ))
    .bind(account_id)
    .bind(pr_id)
    .bind(version)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Returns `false` when the pull request is missing or not visible.
pub async fn set_pin(
    pool: &SqlitePool,
    account_id: &str,
    pr_id: &str,
    pinned: bool,
) -> Result<bool> {
    let result = sqlx::query(concat!(
        "INSERT INTO local_preferences (account_id, pr_id, pinned)
         SELECT p.account_id, p.id, ?3 FROM pull_requests p
         WHERE p.account_id = ?1 AND p.id = ?2 AND ",
        visible_pr!(),
        " ON CONFLICT (account_id, pr_id) DO UPDATE SET pinned = excluded.pinned"
    ))
    .bind(account_id)
    .bind(pr_id)
    .bind(pinned)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Result of a version-checked write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteOutcome {
    Updated,
    NotFound,
    Conflict,
}

/// `until = None` removes the snooze regardless of the version. A new snooze requires
/// `current_version` to equal the stored pull request version.
pub async fn set_snooze(
    pool: &SqlitePool,
    account_id: &str,
    pr_id: &str,
    until: Option<DateTime<Utc>>,
    current_version: i64,
) -> Result<WriteOutcome> {
    let mut tx = pool.begin().await?;
    // The write comes first, so the follow-up read happens under the same write lock.
    let result = sqlx::query(concat!(
        "INSERT INTO local_preferences (account_id, pr_id, snoozed_until, snoozed_at_version)
         SELECT p.account_id, p.id, ?3, CASE WHEN ?3 IS NOT NULL THEN p.version END
         FROM pull_requests p
         WHERE p.account_id = ?1 AND p.id = ?2 AND (?3 IS NULL OR p.version = ?4) AND ",
        visible_pr!(),
        " ON CONFLICT (account_id, pr_id) DO UPDATE SET
           snoozed_until = excluded.snoozed_until,
           snoozed_at_version = excluded.snoozed_at_version"
    ))
    .bind(account_id)
    .bind(pr_id)
    .bind(until)
    .bind(current_version)
    .execute(&mut *tx)
    .await?;
    let outcome = if result.rows_affected() > 0 {
        WriteOutcome::Updated
    } else if visible_head(&mut tx, account_id, pr_id).await?.is_some() {
        WriteOutcome::Conflict
    } else {
        WriteOutcome::NotFound
    };
    tx.commit().await?;
    Ok(outcome)
}

#[path = "storage_p1.rs"]
mod p1;
pub use p1::*;

#[path = "storage_p2.rs"]
mod p2;
pub use p2::*;

#[path = "storage_selection.rs"]
mod selection;
pub use selection::*;

#[path = "storage_issues.rs"]
mod issue_storage;
pub use issue_storage::*;

#[path = "storage_ci.rs"]
mod ci_storage;
pub use ci_storage::*;
