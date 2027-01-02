//! P1 storage: credentials, sessions, `ETag`s, budgets, preferences and live-sync writes.
//! Every statement is scoped by `account_id`.
#![allow(clippy::similar_names, clippy::struct_excessive_bools)]

use std::collections::{HashMap, HashSet};
use std::fmt;

use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use sqlx::{Row, Sqlite, SqliteConnection, SqlitePool, Transaction};

use super::resolve_scope;
use crate::domain::{
    DependencyKind, IssueLinkKind, Mergeability, PrState, PreferencesPayload, RateBudgetView,
    RepoPermission,
};

const MAX_SAVED_VIEWS_BYTES: usize = 32_768;
/// Takes the write lock up front so read-then-write transactions cannot fail on lock upgrade.
const BEGIN_WRITE: &str = "BEGIN IMMEDIATE";

/// `(cursor, last_success_at, coverage_complete, error)`.
pub type SyncCursorRecord = (Option<String>, Option<DateTime<Utc>>, bool, Option<String>);

#[derive(Clone)]
pub struct EncryptedCredentialRecord {
    pub auth_mode: String,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
    pub access_expires_at: Option<DateTime<Utc>>,
    pub refresh_expires_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    pub generation: i64,
}

impl fmt::Debug for EncryptedCredentialRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EncryptedCredentialRecord")
            .field("auth_mode", &self.auth_mode)
            .field("updated_at", &self.updated_at)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct SessionRecord {
    pub id: String,
    pub csrf_hash: String,
    pub expires_at: DateTime<Utc>,
    pub auth_generation: Option<String>,
}

impl fmt::Debug for SessionRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionRecord")
            .field("id", &"[REDACTED]")
            .field("csrf_hash", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub struct DiscoveredRepoInput {
    pub id: String,
    pub owner: String,
    pub name: String,
    pub full_name: String,
    pub owner_type: String,
    pub visibility: String,
    pub is_archived: bool,
    pub is_fork: bool,
    pub permission: RepoPermission,
    pub permission_evidence: String,
    pub default_branch: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SyncedReviewInput {
    pub id: String,
    pub reviewer_login: String,
    pub reviewer_is_bot: bool,
    pub state: String,
    pub commit_sha: Option<String>,
    pub body_excerpt: Option<String>,
    pub submitted_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct SyncedThreadInput {
    pub id: String,
    pub path: Option<String>,
    pub line: Option<i64>,
    pub is_resolved: bool,
    pub is_outdated: bool,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct SyncedCommentInput {
    pub id: String,
    pub thread_id: Option<String>,
    pub kind: String,
    pub author_login: String,
    pub author_is_bot: bool,
    pub body_excerpt: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct SyncedCheckInput {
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
}

#[derive(Debug, Clone)]
pub struct SyncedIssueRefInput {
    pub id: String,
    pub issue_repo: String,
    pub issue_number: i64,
    pub title: Option<String>,
    pub state: Option<String>,
    pub link_kind: IssueLinkKind,
    pub url: String,
    pub visible: bool,
}

#[derive(Debug, Clone)]
pub struct SyncedDepEdgeInput {
    pub id: String,
    pub parent_pr_id: Option<String>,
    pub parent_label: String,
    pub kind: DependencyKind,
    pub evidence: String,
}

#[derive(Debug, Clone)]
pub struct SyncedEventInput {
    pub id: String,
    pub event_type: String,
    pub actor_login: Option<String>,
    pub actor_is_bot: bool,
    pub summary: String,
    pub url: Option<String>,
    pub source_at: DateTime<Utc>,
    pub observed_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct SyncedPrInput {
    pub id: String,
    pub base_repo_id: String,
    pub number: i64,
    pub author_id: String,
    pub author_login: String,
    pub author_is_bot: bool,
    pub title: String,
    pub state: PrState,
    pub is_draft: bool,
    pub head_repo_full_name: Option<String>,
    pub head_ref: String,
    pub head_sha: Option<String>,
    pub head_ref_deleted: bool,
    pub base_ref: String,
    pub base_sha: Option<String>,
    pub mergeable: Mergeability,
    pub in_merge_queue: bool,
    pub review_decision: Option<String>,
    pub checks_observable: bool,
    pub additions: i64,
    pub deletions: i64,
    pub changed_files: i64,
    pub commits: i64,
    pub labels: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub ready_at: Option<DateTime<Utc>>,
    pub closed_at: Option<DateTime<Utc>>,
    pub merged_at: Option<DateTime<Utc>>,
    pub last_human_activity_at: Option<DateTime<Utc>>,
    pub last_activity_at: Option<DateTime<Utc>>,
    pub role_maintainer: bool,
    pub role_authored: bool,
    pub reviews: Vec<SyncedReviewInput>,
    pub threads: Vec<SyncedThreadInput>,
    pub comments: Vec<SyncedCommentInput>,
    pub checks: Vec<SyncedCheckInput>,
    pub issues: Vec<SyncedIssueRefInput>,
    pub dependencies: Vec<SyncedDepEdgeInput>,
    pub events: Vec<SyncedEventInput>,
    /// Set when the reviews were read completely, so stored ones may be replaced.
    pub replace_reviews: bool,
    /// Same for review threads and their comments.
    pub replace_threads: bool,
    /// Same for closing issue links.
    pub replace_issues: bool,
    /// Same for cross-reference issue links, which come from the timeline preview.
    pub replace_cross_refs: bool,
    /// Set when the current-head checks were read completely.
    pub replace_checks: bool,
    /// Set only by complete repository scans; otherwise dependency edges are only added.
    pub replace_dependencies: bool,
}

async fn read_generation(conn: &mut SqliteConnection, account_id: &str) -> Result<i64> {
    let generation: Option<i64> =
        sqlx::query_scalar("SELECT connection_generation FROM accounts WHERE id = ?1")
            .bind(account_id)
            .fetch_optional(conn)
            .await?;
    Ok(generation.unwrap_or(0))
}

/// Opens a write transaction only if the connection is still the one the caller started with.
pub(super) async fn begin_guarded(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
) -> Result<Option<Transaction<'static, Sqlite>>> {
    let mut tx = pool.begin_with(BEGIN_WRITE).await?;
    if read_generation(&mut tx, account_id).await? != expected_generation {
        tx.rollback().await?;
        return Ok(None);
    }
    Ok(Some(tx))
}

pub async fn get_connection_generation(pool: &SqlitePool, account_id: &str) -> Result<i64> {
    let mut conn = pool.acquire().await?;
    read_generation(&mut conn, account_id).await
}

pub async fn is_bootstrap_suppressed(pool: &SqlitePool, account_id: &str) -> Result<bool> {
    let suppressed: Option<bool> =
        sqlx::query_scalar("SELECT bootstrap_suppressed FROM accounts WHERE id = ?1")
            .bind(account_id)
            .fetch_optional(pool)
            .await?;
    Ok(suppressed.unwrap_or(false))
}

#[allow(clippy::too_many_arguments)]
pub async fn upsert_account(
    pool: &SqlitePool,
    account_id: &str,
    github_node_id: &str,
    login: &str,
    name: Option<&str>,
    avatar_url: Option<&str>,
    auth_mode: &str,
    now: DateTime<Utc>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO accounts (id, github_node_id, login, name, avatar_url, auth_mode, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(id) DO UPDATE SET
           github_node_id = excluded.github_node_id, login = excluded.login,
           name = excluded.name, avatar_url = excluded.avatar_url,
           auth_mode = excluded.auth_mode",
    )
    .bind(account_id)
    .bind(github_node_id)
    .bind(login)
    .bind(name)
    .bind(avatar_url)
    .bind(auth_mode)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// Refreshes the identity of an existing account only if the connection is unchanged.
#[allow(clippy::too_many_arguments)]
pub async fn update_account_identity_guarded(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
    github_node_id: &str,
    login: &str,
    name: Option<&str>,
    avatar_url: Option<&str>,
    auth_mode: &str,
) -> Result<bool> {
    let Some(mut tx) = begin_guarded(pool, account_id, expected_generation).await? else {
        return Ok(false);
    };
    let result = sqlx::query(
        "UPDATE accounts SET github_node_id = ?3, login = ?4, name = ?5, avatar_url = ?6,
           auth_mode = ?7
         WHERE id = ?1 AND connection_generation = ?2",
    )
    .bind(account_id)
    .bind(expected_generation)
    .bind(github_node_id)
    .bind(login)
    .bind(name)
    .bind(avatar_url)
    .bind(auth_mode)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(result.rows_affected() == 1)
}

async fn write_credentials(
    conn: &mut SqliteConnection,
    account_id: &str,
    rec: &EncryptedCredentialRecord,
    generation: i64,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO encrypted_credentials (account_id, auth_mode, nonce_b64, ciphertext_b64,
           access_expires_at, refresh_expires_at, updated_at, generation)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(account_id) DO UPDATE SET
           auth_mode = excluded.auth_mode, nonce_b64 = excluded.nonce_b64,
           ciphertext_b64 = excluded.ciphertext_b64,
           access_expires_at = excluded.access_expires_at,
           refresh_expires_at = excluded.refresh_expires_at, updated_at = excluded.updated_at,
           generation = excluded.generation",
    )
    .bind(account_id)
    .bind(&rec.auth_mode)
    .bind(&rec.nonce_b64)
    .bind(&rec.ciphertext_b64)
    .bind(rec.access_expires_at)
    .bind(rec.refresh_expires_at)
    .bind(rec.updated_at)
    .bind(generation)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn save_encrypted_credentials(
    pool: &SqlitePool,
    account_id: &str,
    rec: &EncryptedCredentialRecord,
) -> Result<()> {
    let mut conn = pool.acquire().await?;
    write_credentials(&mut conn, account_id, rec, rec.generation).await
}

pub async fn load_encrypted_credentials(
    pool: &SqlitePool,
    account_id: &str,
) -> Result<Option<EncryptedCredentialRecord>> {
    let row = sqlx::query(
        "SELECT auth_mode, nonce_b64, ciphertext_b64, access_expires_at, refresh_expires_at,
           updated_at, generation
         FROM encrypted_credentials WHERE account_id = ?1",
    )
    .bind(account_id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    Ok(Some(EncryptedCredentialRecord {
        auth_mode: r.try_get("auth_mode")?,
        nonce_b64: r.try_get("nonce_b64")?,
        ciphertext_b64: r.try_get("ciphertext_b64")?,
        access_expires_at: r.try_get("access_expires_at")?,
        refresh_expires_at: r.try_get("refresh_expires_at")?,
        updated_at: r.try_get("updated_at")?,
        generation: r.try_get("generation")?,
    }))
}

/// Stores refreshed tokens only if the connection they belong to still exists.
pub async fn rotate_encrypted_credentials(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
    cred: &EncryptedCredentialRecord,
) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE encrypted_credentials SET nonce_b64 = ?3, ciphertext_b64 = ?4,
           access_expires_at = ?5, refresh_expires_at = ?6, updated_at = ?7
         WHERE account_id = ?1 AND generation = ?2",
    )
    .bind(account_id)
    .bind(expected_generation)
    .bind(&cred.nonce_b64)
    .bind(&cred.ciphertext_b64)
    .bind(cred.access_expires_at)
    .bind(cred.refresh_expires_at)
    .bind(cred.updated_at)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn delete_encrypted_credentials(pool: &SqlitePool, account_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM encrypted_credentials WHERE account_id = ?1")
        .bind(account_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Drops unusable credentials and requires a new login, keeping all synced data and views.
/// Automatic reconnection at startup stays suppressed, as after a disconnect.
pub async fn clear_credentials_mark_reauth_if_generation(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
) -> Result<bool> {
    let Some(mut tx) = begin_guarded(pool, account_id, expected_generation).await? else {
        return Ok(false);
    };
    sqlx::query("DELETE FROM encrypted_credentials WHERE account_id = ?1")
        .bind(account_id)
        .execute(&mut *tx)
        .await?;
    let result = sqlx::query(
        "UPDATE accounts SET auth_mode = 'unconfigured', coverage_complete = 0,
           connection_generation = connection_generation + 1, bootstrap_suppressed = 1
         WHERE id = ?1",
    )
    .bind(account_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(result.rows_affected() == 1)
}

/// Removes everything derived from the connected GitHub identity, except credentials.
async fn delete_github_data(conn: &mut SqliteConnection, account_id: &str) -> Result<()> {
    for sql in [
        "DELETE FROM repositories WHERE account_id = ?1",
        "DELETE FROM selected_repositories WHERE account_id = ?1",
        "DELETE FROM sync_cursors WHERE account_id = ?1",
        "DELETE FROM http_etags WHERE account_id = ?1",
        "DELETE FROM rate_budgets WHERE account_id = ?1",
        "DELETE FROM local_preferences WHERE account_id = ?1 AND pr_id IS NULL",
    ] {
        sqlx::query(sql)
            .bind(account_id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

async fn disconnect_account(
    conn: &mut SqliteConnection,
    account_id: &str,
    suppress_bootstrap: bool,
) -> Result<()> {
    sqlx::query("DELETE FROM encrypted_credentials WHERE account_id = ?1")
        .bind(account_id)
        .execute(&mut *conn)
        .await?;
    delete_github_data(conn, account_id).await?;
    sqlx::query(
        "UPDATE accounts SET github_node_id = '', login = '', name = NULL, avatar_url = NULL,
           auth_mode = 'unconfigured', coverage_complete = 0, issues_complete = 0, last_sync_at = NULL,
           credential_ref = NULL, connection_generation = connection_generation + 1,
           bootstrap_suppressed = ?2, repository_mode = 'pending'
         WHERE id = ?1",
    )
    .bind(account_id)
    .bind(suppress_bootstrap)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Atomically switches the account to a new connection and returns its generation.
#[allow(clippy::too_many_arguments)]
pub async fn connect_github_account(
    pool: &SqlitePool,
    account_id: &str,
    viewer_id: &str,
    login: &str,
    name: Option<&str>,
    avatar_url: Option<&str>,
    cred: &EncryptedCredentialRecord,
    budget: &RateBudgetView,
    bootstrap_suppressed: bool,
    now: DateTime<Utc>,
) -> Result<i64> {
    let mut tx = pool.begin_with(BEGIN_WRITE).await?;
    let previous: Option<Option<String>> =
        sqlx::query_scalar("SELECT github_node_id FROM accounts WHERE id = ?1")
            .bind(account_id)
            .fetch_optional(&mut *tx)
            .await?;
    let same_viewer = previous.as_ref().and_then(Option::as_deref) == Some(viewer_id);
    if previous.flatten().is_some_and(|old| old != viewer_id) {
        delete_github_data(&mut tx, account_id).await?;
    }
    // A replacement token can expose a different repository set for the same viewer.
    sqlx::query("DELETE FROM http_etags WHERE account_id = ?1")
        .bind(account_id)
        .execute(&mut *tx)
        .await?;
    let generation: i64 = sqlx::query_scalar(
        "INSERT INTO accounts (id, github_node_id, login, name, avatar_url, auth_mode,
           created_at, connection_generation, coverage_complete, last_sync_at,
           bootstrap_suppressed, repository_mode)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, 0, NULL, ?8, 'pending')
         ON CONFLICT(id) DO UPDATE SET
           github_node_id = excluded.github_node_id, login = excluded.login,
           name = excluded.name, avatar_url = excluded.avatar_url,
           auth_mode = excluded.auth_mode,
           connection_generation = connection_generation + 1,
           coverage_complete = 0, issues_complete = 0, last_sync_at = NULL,
           bootstrap_suppressed = ?8,
           repository_mode = CASE WHEN ?9 THEN accounts.repository_mode ELSE 'pending' END
         RETURNING connection_generation",
    )
    .bind(account_id)
    .bind(viewer_id)
    .bind(login)
    .bind(name)
    .bind(avatar_url)
    .bind(&cred.auth_mode)
    .bind(now)
    .bind(bootstrap_suppressed)
    .bind(same_viewer)
    .fetch_one(&mut *tx)
    .await?;
    write_credentials(&mut tx, account_id, cred, generation).await?;
    write_rate_budget(&mut tx, account_id, budget).await?;
    tx.commit().await?;
    Ok(generation)
}

/// Purges only if no newer connection has replaced the one the caller observed.
pub async fn purge_account_github_data_if_generation(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
    suppress_bootstrap: bool,
) -> Result<bool> {
    let Some(mut tx) = begin_guarded(pool, account_id, expected_generation).await? else {
        return Ok(false);
    };
    disconnect_account(&mut tx, account_id, suppress_bootstrap).await?;
    tx.commit().await?;
    Ok(true)
}

/// Explicit disconnect: unconditional, and prevents automatic reconnection at startup.
pub async fn purge_account_github_data(pool: &SqlitePool, account_id: &str) -> Result<()> {
    let mut tx = pool.begin_with(BEGIN_WRITE).await?;
    disconnect_account(&mut tx, account_id, true).await?;
    tx.commit().await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn create_session(
    pool: &SqlitePool,
    account_id: &str,
    id: &str,
    token_hash: &str,
    csrf_hash: &str,
    auth_generation: Option<&str>,
    now: DateTime<Utc>,
    expires_at: DateTime<Utc>,
) -> Result<()> {
    let mut tx = pool.begin_with(BEGIN_WRITE).await?;
    sqlx::query("DELETE FROM sessions WHERE account_id = ?1 AND expires_at <= ?2")
        .bind(account_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO sessions (account_id, id, token_hash, csrf_hash, created_at, expires_at,
           auth_generation)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )
    .bind(account_id)
    .bind(id)
    .bind(token_hash)
    .bind(csrf_hash)
    .bind(now)
    .bind(expires_at)
    .bind(auth_generation)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn find_session_by_token_hash(
    pool: &SqlitePool,
    account_id: &str,
    token_hash: &str,
    expected_auth_gen: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Option<SessionRecord>> {
    let row = sqlx::query(
        "SELECT id, csrf_hash, expires_at, auth_generation FROM sessions
         WHERE account_id = ?1 AND token_hash = ?2",
    )
    .bind(account_id)
    .bind(token_hash)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let expires_at: DateTime<Utc> = r.try_get("expires_at")?;
    let auth_generation: Option<String> = r.try_get("auth_generation")?;
    if expires_at <= now || auth_generation.as_deref() != expected_auth_gen {
        return Ok(None);
    }
    Ok(Some(SessionRecord {
        id: r.try_get("id")?,
        csrf_hash: r.try_get("csrf_hash")?,
        expires_at,
        auth_generation,
    }))
}

pub async fn delete_session(pool: &SqlitePool, account_id: &str, session_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM sessions WHERE account_id = ?1 AND id = ?2")
        .bind(account_id)
        .bind(session_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_all_sessions(pool: &SqlitePool, account_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM sessions WHERE account_id = ?1")
        .bind(account_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn get_etag(
    pool: &SqlitePool,
    account_id: &str,
    resource_key: &str,
) -> Result<Option<String>> {
    let row =
        sqlx::query("SELECT etag FROM http_etags WHERE account_id = ?1 AND resource_key = ?2")
            .bind(account_id)
            .bind(resource_key)
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|r| r.try_get("etag")).transpose()?)
}

async fn write_etag(
    conn: &mut SqliteConnection,
    account_id: &str,
    resource_key: &str,
    etag: &str,
    now: DateTime<Utc>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO http_etags (account_id, resource_key, etag, checked_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(account_id, resource_key) DO UPDATE SET
           etag = excluded.etag, checked_at = excluded.checked_at",
    )
    .bind(account_id)
    .bind(resource_key)
    .bind(etag)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn put_etag(
    pool: &SqlitePool,
    account_id: &str,
    resource_key: &str,
    etag: &str,
    now: DateTime<Utc>,
) -> Result<()> {
    let mut conn = pool.acquire().await?;
    write_etag(&mut conn, account_id, resource_key, etag, now).await
}

pub async fn get_rate_budget(
    pool: &SqlitePool,
    account_id: &str,
) -> Result<Option<RateBudgetView>> {
    let row = sqlx::query(
        "SELECT rest_remaining, rest_limit, rest_reset_at, graphql_remaining, graphql_limit,
           graphql_cost_last, graphql_reset_at, backoff_until, updated_at
         FROM rate_budgets WHERE account_id = ?1",
    )
    .bind(account_id)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    Ok(Some(RateBudgetView {
        rest_remaining: r.try_get("rest_remaining")?,
        rest_limit: r.try_get("rest_limit")?,
        rest_reset_at: r.try_get("rest_reset_at")?,
        graphql_remaining: r.try_get("graphql_remaining")?,
        graphql_limit: r.try_get("graphql_limit")?,
        graphql_cost_last: r.try_get("graphql_cost_last")?,
        graphql_reset_at: r.try_get("graphql_reset_at")?,
        backoff_until: r.try_get("backoff_until")?,
        updated_at: r.try_get("updated_at")?,
    }))
}

async fn write_rate_budget(
    conn: &mut SqliteConnection,
    account_id: &str,
    budget: &RateBudgetView,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO rate_budgets (account_id, rest_remaining, rest_limit, rest_reset_at,
           graphql_remaining, graphql_limit, graphql_cost_last, graphql_reset_at, backoff_until,
           updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(account_id) DO UPDATE SET
           rest_remaining = excluded.rest_remaining, rest_limit = excluded.rest_limit,
           rest_reset_at = excluded.rest_reset_at,
           graphql_remaining = excluded.graphql_remaining,
           graphql_limit = excluded.graphql_limit,
           graphql_cost_last = excluded.graphql_cost_last,
           graphql_reset_at = excluded.graphql_reset_at,
           backoff_until = excluded.backoff_until, updated_at = excluded.updated_at",
    )
    .bind(account_id)
    .bind(budget.rest_remaining)
    .bind(budget.rest_limit)
    .bind(budget.rest_reset_at)
    .bind(budget.graphql_remaining)
    .bind(budget.graphql_limit)
    .bind(budget.graphql_cost_last)
    .bind(budget.graphql_reset_at)
    .bind(budget.backoff_until)
    .bind(budget.updated_at)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn upsert_rate_budget(
    pool: &SqlitePool,
    account_id: &str,
    budget: &RateBudgetView,
) -> Result<()> {
    let mut conn = pool.acquire().await?;
    write_rate_budget(&mut conn, account_id, budget).await
}

pub async fn upsert_rate_budget_guarded(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
    budget: &RateBudgetView,
) -> Result<bool> {
    let Some(mut tx) = begin_guarded(pool, account_id, expected_generation).await? else {
        return Ok(false);
    };
    write_rate_budget(&mut tx, account_id, budget).await?;
    tx.commit().await?;
    Ok(true)
}

/// Updates only REST rate-limit columns without touching GraphQL budget or backoff fields.
pub async fn update_rest_rate_budget_guarded(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
    budget: &RateBudgetView,
) -> Result<bool> {
    let Some(mut tx) = begin_guarded(pool, account_id, expected_generation).await? else {
        return Ok(false);
    };
    sqlx::query(
        "INSERT INTO rate_budgets (account_id, rest_remaining, rest_limit, rest_reset_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(account_id) DO UPDATE SET
           rest_remaining = coalesce(excluded.rest_remaining, rate_budgets.rest_remaining),
           rest_limit = coalesce(excluded.rest_limit, rate_budgets.rest_limit),
           rest_reset_at = coalesce(excluded.rest_reset_at, rate_budgets.rest_reset_at),
           updated_at = excluded.updated_at",
    )
    .bind(account_id)
    .bind(budget.rest_remaining)
    .bind(budget.rest_limit)
    .bind(budget.rest_reset_at)
    .bind(chrono::Utc::now())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn get_preferences(pool: &SqlitePool, account_id: &str) -> Result<PreferencesPayload> {
    let row = sqlx::query(
        "SELECT saved_views_json FROM local_preferences
         WHERE account_id = ?1 AND pr_id IS NULL",
    )
    .bind(account_id)
    .fetch_optional(pool)
    .await?;
    let raw: Option<String> = match row {
        Some(r) => r.try_get("saved_views_json")?,
        None => None,
    };
    let saved_views = match raw {
        Some(text) => serde_json::from_str(&text)?,
        None => serde_json::Value::Array(Vec::new()),
    };
    Ok(PreferencesPayload { saved_views })
}

pub async fn save_preferences(
    pool: &SqlitePool,
    account_id: &str,
    saved_views: &serde_json::Value,
) -> Result<()> {
    let text = serde_json::to_string(saved_views)?;
    if text.len() > MAX_SAVED_VIEWS_BYTES {
        bail!("saved views exceed {MAX_SAVED_VIEWS_BYTES} bytes");
    }
    sqlx::query(
        "INSERT INTO local_preferences (account_id, pr_id, saved_views_json)
         VALUES (?1, NULL, ?2)
         ON CONFLICT(account_id) WHERE pr_id IS NULL
         DO UPDATE SET saved_views_json = excluded.saved_views_json",
    )
    .bind(account_id)
    .bind(text)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn get_sync_cursor(
    pool: &SqlitePool,
    account_id: &str,
    scope: &str,
) -> Result<Option<SyncCursorRecord>> {
    let row = sqlx::query(
        "SELECT cursor, last_success_at, coverage_complete, error FROM sync_cursors
         WHERE account_id = ?1 AND scope = ?2",
    )
    .bind(account_id)
    .bind(scope)
    .fetch_optional(pool)
    .await?;
    let Some(r) = row else { return Ok(None) };
    Ok(Some((
        r.try_get("cursor")?,
        r.try_get("last_success_at")?,
        r.try_get("coverage_complete")?,
        r.try_get("error")?,
    )))
}

async fn write_sync_cursor(
    conn: &mut SqliteConnection,
    account_id: &str,
    scope: &str,
    cursor: Option<&str>,
    last_success_at: Option<DateTime<Utc>>,
    coverage_complete: bool,
    error: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO sync_cursors (account_id, scope, cursor, last_success_at,
           coverage_complete, error)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(account_id, scope) DO UPDATE SET
           cursor = excluded.cursor, last_success_at = excluded.last_success_at,
           coverage_complete = excluded.coverage_complete, error = excluded.error",
    )
    .bind(account_id)
    .bind(scope)
    .bind(cursor)
    .bind(last_success_at)
    .bind(coverage_complete)
    .bind(error)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn upsert_sync_cursor(
    pool: &SqlitePool,
    account_id: &str,
    scope: &str,
    cursor: Option<&str>,
    last_success_at: Option<DateTime<Utc>>,
    coverage_complete: bool,
    error: Option<&str>,
) -> Result<()> {
    let mut conn = pool.acquire().await?;
    write_sync_cursor(
        &mut conn,
        account_id,
        scope,
        cursor,
        last_success_at,
        coverage_complete,
        error,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn upsert_sync_cursor_guarded(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
    scope: &str,
    cursor: Option<&str>,
    last_success_at: Option<DateTime<Utc>>,
    coverage_complete: bool,
    error: Option<&str>,
) -> Result<bool> {
    let Some(mut tx) = begin_guarded(pool, account_id, expected_generation).await? else {
        return Ok(false);
    };
    write_sync_cursor(
        &mut tx,
        account_id,
        scope,
        cursor,
        last_success_at,
        coverage_complete,
        error,
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Frees `full_name` when it is still held by a different repository ID (rename or re-creation).
/// The old row is kept until it is rediscovered or purged.
async fn release_full_name(
    conn: &mut SqliteConnection,
    account_id: &str,
    repo: &DiscoveredRepoInput,
) -> Result<()> {
    sqlx::query(
        "UPDATE repositories SET full_name = full_name || '#' || id
         WHERE account_id = ?1 AND full_name = ?2 AND id <> ?3",
    )
    .bind(account_id)
    .bind(&repo.full_name)
    .bind(&repo.id)
    .execute(conn)
    .await?;
    Ok(())
}

/// Stored `(manual_override, write_opt_in)` of a repository scope.
type ScopeChoice = (Option<bool>, bool);

async fn write_repo_and_scope(
    conn: &mut SqliteConnection,
    account_id: &str,
    viewer_login: &str,
    repo: &DiscoveredRepoInput,
    choice: ScopeChoice,
    automatic: bool,
    now: DateTime<Utc>,
) -> Result<()> {
    release_full_name(conn, account_id, repo).await?;
    sqlx::query(
        "INSERT INTO repositories (account_id, id, owner, name, full_name, owner_type,
           visibility, is_archived, is_fork, permission, last_auth_check, default_branch)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(account_id, id) DO UPDATE SET
           owner = excluded.owner, name = excluded.name, full_name = excluded.full_name,
           owner_type = excluded.owner_type, visibility = excluded.visibility,
           is_archived = excluded.is_archived, is_fork = excluded.is_fork,
           permission = excluded.permission, last_auth_check = excluded.last_auth_check,
           missing_discovery_count = 0, default_branch = excluded.default_branch",
    )
    .bind(account_id)
    .bind(&repo.id)
    .bind(&repo.owner)
    .bind(&repo.name)
    .bind(&repo.full_name)
    .bind(&repo.owner_type)
    .bind(&repo.visibility)
    .bind(repo.is_archived)
    .bind(repo.is_fork)
    .bind(repo.permission.as_str())
    .bind(now)
    .bind(&repo.default_branch)
    .execute(&mut *conn)
    .await?;

    let (manual, write_opt_in) = choice;
    let owned = repo.owner.eq_ignore_ascii_case(viewer_login);
    let (included, reason) = if automatic || manual == Some(true) {
        resolve_scope(repo.permission, owned, write_opt_in, manual)
    } else {
        (false, crate::domain::ScopeReason::Excluded)
    };
    sqlx::query(
        "INSERT INTO repo_scopes (account_id, repo_id, included, reason, manual_override,
           write_opt_in, permission_evidence, checked_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(account_id, repo_id) DO UPDATE SET
           included = excluded.included, reason = excluded.reason,
           manual_override = excluded.manual_override,
           permission_evidence = excluded.permission_evidence,
           checked_at = excluded.checked_at",
    )
    .bind(account_id)
    .bind(&repo.id)
    .bind(included)
    .bind(reason.as_str())
    .bind(manual)
    .bind(write_opt_in)
    .bind(&repo.permission_evidence)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Deletes repositories missing from two complete discoveries in a row. Only public and
/// internal placeholders holding authored pull requests or issues are exempt; private ones never are.
async fn purge_missing_repos(
    conn: &mut SqliteConnection,
    account_id: &str,
    repos: &[DiscoveredRepoInput],
    automatic: bool,
) -> Result<usize> {
    let discovered: HashSet<&str> = repos.iter().map(|r| r.id.as_str()).collect();
    let rows = sqlx::query(
        "SELECT r.id FROM repositories r
         WHERE r.account_id = ?1 AND NOT (
           r.permission = 'unknown' AND lower(r.visibility) IN ('public', 'internal')
           AND (EXISTS (SELECT 1 FROM pull_requests p
             JOIN pr_roles x ON x.account_id = p.account_id AND x.pr_id = p.id
             WHERE p.account_id = r.account_id AND p.base_repo_id = r.id
               AND x.role = 'authored')
             OR EXISTS (SELECT 1 FROM issues i WHERE i.account_id = r.account_id
               AND i.repo_id = r.id AND i.authored))
           AND (?2 OR NOT EXISTS (SELECT 1 FROM selected_repositories chosen
             WHERE chosen.account_id = r.account_id AND chosen.repo_id = r.id)))",
    )
    .bind(account_id)
    .bind(automatic)
    .fetch_all(&mut *conn)
    .await?;
    let mut purged = 0;
    for r in rows {
        let id: String = r.try_get("id")?;
        if discovered.contains(id.as_str()) {
            continue;
        }
        sqlx::query(
            "UPDATE repositories SET missing_discovery_count = missing_discovery_count + 1
             WHERE account_id = ?1 AND id = ?2",
        )
        .bind(account_id)
        .bind(&id)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE repo_scopes SET included = 0, reason = 'excluded'
             WHERE account_id = ?1 AND repo_id = ?2",
        )
        .bind(account_id)
        .bind(&id)
        .execute(&mut *conn)
        .await?;
        let result = sqlx::query(
            "DELETE FROM repositories
             WHERE account_id = ?1 AND id = ?2 AND missing_discovery_count >= 2",
        )
        .bind(account_id)
        .bind(id)
        .execute(&mut *conn)
        .await?;
        if result.rows_affected() > 0 {
            purged += 1;
        }
    }
    Ok(purged)
}

async fn write_discovered_repos(
    conn: &mut SqliteConnection,
    account_id: &str,
    viewer_login: &str,
    repos: &[DiscoveredRepoInput],
    discovery_complete: bool,
    now: DateTime<Utc>,
) -> Result<usize> {
    let automatic: bool =
        sqlx::query_scalar("SELECT repository_mode = 'automatic' FROM accounts WHERE id = ?1")
            .bind(account_id)
            .fetch_one(&mut *conn)
            .await?;
    let mut existing: HashMap<String, ScopeChoice> = HashMap::new();
    let rows = sqlx::query(
        "SELECT repo_id, manual_override, write_opt_in FROM repo_scopes WHERE account_id = ?1",
    )
    .bind(account_id)
    .fetch_all(&mut *conn)
    .await?;
    for r in rows {
        existing.insert(
            r.try_get("repo_id")?,
            (r.try_get("manual_override")?, r.try_get("write_opt_in")?),
        );
    }

    let selected: HashSet<String> =
        sqlx::query_scalar("SELECT repo_id FROM selected_repositories WHERE account_id = ?1")
            .bind(account_id)
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .collect();

    // A fresh REST response supersedes branch metadata, including on partial discovery.
    // Repositories absent from this pass must not supply a stale branch to the graph.
    sqlx::query("UPDATE repositories SET default_branch = NULL WHERE account_id = ?1 AND default_branch IS NOT NULL")
        .bind(account_id).execute(&mut *conn).await?;
    for repo in repos {
        let mut choice = existing.get(&repo.id).copied().unwrap_or((None, false));
        if !automatic {
            choice.0 = selected.contains(&repo.id).then_some(true);
        }
        write_repo_and_scope(conn, account_id, viewer_login, repo, choice, automatic, now).await?;
    }

    if discovery_complete {
        purge_missing_repos(conn, account_id, repos, automatic).await
    } else {
        Ok(0)
    }
}

/// Stores discovered repositories. After a complete discovery, purges the ones that
/// were also missing from the previous one and returns their number.
///
/// Public and internal placeholders that hold authored pull requests or issues are not part of
/// discovery and are kept; their access loss is handled by node reconciliation through
/// `delete_pr`.
pub async fn upsert_discovered_repos(
    pool: &SqlitePool,
    account_id: &str,
    viewer_login: &str,
    repos: &[DiscoveredRepoInput],
    discovery_complete: bool,
    now: DateTime<Utc>,
) -> Result<usize> {
    let mut tx = pool.begin_with(BEGIN_WRITE).await?;
    let purged = write_discovered_repos(
        &mut tx,
        account_id,
        viewer_login,
        repos,
        discovery_complete,
        now,
    )
    .await?;
    tx.commit().await?;
    Ok(purged)
}

/// Generation-guarded discovery write. The `ETag` is stored (or removed when `new_etag` is
/// `None`) in the same transaction as the data it describes.
#[allow(clippy::too_many_arguments)]
pub async fn upsert_discovered_repos_guarded(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
    viewer_login: &str,
    repos: &[DiscoveredRepoInput],
    discovery_complete: bool,
    etag_key: &str,
    new_etag: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Option<usize>> {
    let Some(mut tx) = begin_guarded(pool, account_id, expected_generation).await? else {
        return Ok(None);
    };
    let purged = write_discovered_repos(
        &mut tx,
        account_id,
        viewer_login,
        repos,
        discovery_complete,
        now,
    )
    .await?;
    // A repository missed once must be listed again, which a `304` would prevent.
    let awaiting_purge: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM repositories
         WHERE account_id = ?1 AND missing_discovery_count > 0)",
    )
    .bind(account_id)
    .fetch_one(&mut *tx)
    .await?;
    if let Some(etag) = new_etag.filter(|_| !awaiting_purge) {
        write_etag(&mut tx, account_id, etag_key, etag, now).await?;
    } else {
        sqlx::query("DELETE FROM http_etags WHERE account_id = ?1 AND resource_key = ?2")
            .bind(account_id)
            .bind(etag_key)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Some(purged))
}

pub async fn list_open_pr_ids_for_repo(
    pool: &SqlitePool,
    account_id: &str,
    repo_id: &str,
) -> Result<Vec<String>> {
    let rows = sqlx::query(
        "SELECT id FROM pull_requests
         WHERE account_id = ?1 AND base_repo_id = ?2 AND state = 'open' ORDER BY id",
    )
    .bind(account_id)
    .bind(repo_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|r| r.try_get("id").map_err(Into::into))
        .collect()
}

/// An open-only scan lacks the closed parent that supplied a deleted-branch edge.
pub(crate) async fn carry_deleted_branches(
    pool: &SqlitePool,
    account_id: &str,
    repo_id: &str,
    default_branch: &str,
    prs: &mut [SyncedPrInput],
) -> Result<()> {
    let mut candidates: HashMap<_, _> = prs
        .iter_mut()
        .filter(|pr| {
            pr.replace_dependencies
                && pr.state == PrState::Open
                && pr.base_ref != default_branch
                && !pr
                    .dependencies
                    .iter()
                    .any(|edge| edge.parent_pr_id.is_some())
        })
        .map(|pr| (pr.id.clone(), pr))
        .collect();
    if candidates.is_empty() {
        return Ok(());
    }
    let rows = sqlx::query(
        "SELECT d.pr_id, d.id, d.parent_pr_id, d.parent_label, d.evidence, p.base_ref
         FROM dependency_edges d
         JOIN pull_requests p ON p.account_id = d.account_id AND p.id = d.pr_id
         JOIN pull_requests h ON h.account_id = d.account_id AND h.id = d.parent_pr_id
         WHERE d.account_id = ?1 AND p.base_repo_id = ?2 AND h.base_repo_id = ?2
           AND d.kind = 'deleted_branch' AND h.head_ref_deleted = 1
           AND h.state != 'open' AND h.head_ref = p.base_ref",
    )
    .bind(account_id)
    .bind(repo_id)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let Some(pr) = candidates.get_mut(row.try_get::<&str, _>("pr_id")?) else {
            continue;
        };
        if pr.base_ref == row.try_get::<&str, _>("base_ref")? {
            pr.dependencies.clear();
            pr.dependencies.push(SyncedDepEdgeInput {
                id: row.try_get("id")?,
                parent_pr_id: row.try_get("parent_pr_id")?,
                parent_label: row.try_get("parent_label")?,
                kind: DependencyKind::DeletedBranch,
                evidence: row.try_get("evidence")?,
            });
        }
    }
    Ok(())
}

pub async fn list_open_authored_pr_ids(pool: &SqlitePool, account_id: &str) -> Result<Vec<String>> {
    let rows = sqlx::query(
        "SELECT p.id FROM pull_requests p
         JOIN pr_roles x ON x.account_id = p.account_id AND x.pr_id = p.id
         WHERE p.account_id = ?1 AND p.state = 'open' AND x.role = 'authored' ORDER BY p.id",
    )
    .bind(account_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|r| r.try_get("id").map_err(Into::into))
        .collect()
}

async fn remove_pr(conn: &mut SqliteConnection, account_id: &str, pr_id: &str) -> Result<bool> {
    let result = sqlx::query("DELETE FROM pull_requests WHERE account_id = ?1 AND id = ?2")
        .bind(account_id)
        .bind(pr_id)
        .execute(conn)
        .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn delete_pr(pool: &SqlitePool, account_id: &str, pr_id: &str) -> Result<bool> {
    let mut conn = pool.acquire().await?;
    remove_pr(&mut conn, account_id, pr_id).await
}

/// False when the generation is stale or there was nothing to delete.
pub async fn delete_pr_guarded(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
    pr_id: &str,
) -> Result<bool> {
    let Some(mut tx) = begin_guarded(pool, account_id, expected_generation).await? else {
        return Ok(false);
    };
    let deleted = remove_pr(&mut tx, account_id, pr_id).await?;
    tx.commit().await?;
    Ok(deleted)
}

#[allow(clippy::too_many_lines)]
async fn upsert_pr_row(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr: &SyncedPrInput,
    now: DateTime<Utc>,
) -> Result<()> {
    let old = sqlx::query(
        "SELECT state, is_draft, head_sha, base_sha, mergeable, review_decision, updated_at,
           version, last_meaningful_event_at, in_merge_queue, checks_observable
         FROM pull_requests WHERE account_id = ?1 AND id = ?2",
    )
    .bind(account_id)
    .bind(&pr.id)
    .fetch_optional(&mut *conn)
    .await?;

    let mut mergeable = pr.mergeable.as_str().to_owned();
    let (version, meaningful_at) = match old {
        None => (1_i64, Some(pr.updated_at)),
        Some(r) => {
            let state: String = r.try_get("state")?;
            let is_draft: bool = r.try_get("is_draft")?;
            let head_sha: Option<String> = r.try_get("head_sha")?;
            let base_sha: Option<String> = r.try_get("base_sha")?;
            let old_mergeable: String = r.try_get("mergeable")?;
            let review_decision: Option<String> = r.try_get("review_decision")?;
            let updated_at: DateTime<Utc> = r.try_get("updated_at")?;
            let version: i64 = r.try_get("version")?;
            let meaningful_at: Option<DateTime<Utc>> = r.try_get("last_meaningful_event_at")?;
            let in_merge_queue: bool = r.try_get("in_merge_queue")?;
            let checks_observable: bool = r.try_get("checks_observable")?;

            // GitHub reports `unknown` while recomputing. For unchanged commits only a known
            // conflict is kept; a stale "mergeable" must never be shown.
            if pr.mergeable == Mergeability::Unknown
                && head_sha == pr.head_sha
                && base_sha == pr.base_sha
                && old_mergeable == "conflicting"
            {
                mergeable.clone_from(&old_mergeable);
            }
            let changed = state != pr.state.as_str()
                || is_draft != pr.is_draft
                || head_sha != pr.head_sha
                || base_sha != pr.base_sha
                || old_mergeable != mergeable
                || review_decision != pr.review_decision
                || in_merge_queue != pr.in_merge_queue
                || checks_observable != pr.checks_observable
                || updated_at != pr.updated_at;
            if changed {
                let at = if updated_at == pr.updated_at {
                    now
                } else {
                    pr.updated_at
                };
                (version + 1, Some(at))
            } else {
                (version, meaningful_at)
            }
        }
    };

    let labels = serde_json::to_string(&pr.labels)?;
    sqlx::query(
        "INSERT INTO pull_requests (account_id, id, base_repo_id, number, author_id,
           author_login, author_is_bot, title, state, is_draft, head_repo_full_name, head_ref,
           head_sha, head_ref_deleted, base_ref, base_sha, mergeable, in_merge_queue,
           review_decision, checks_observable, additions, deletions, changed_files, commits,
           labels_json, created_at, updated_at, ready_at, closed_at, merged_at,
           last_human_activity_at, last_activity_at, last_meaningful_event_at, version,
           synced_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
           ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33,
           ?34, ?35)
         ON CONFLICT(account_id, id) DO UPDATE SET
           base_repo_id = excluded.base_repo_id, number = excluded.number,
           author_id = excluded.author_id, author_login = excluded.author_login,
           author_is_bot = excluded.author_is_bot, title = excluded.title,
           state = excluded.state, is_draft = excluded.is_draft,
           head_repo_full_name = excluded.head_repo_full_name, head_ref = excluded.head_ref,
           head_sha = excluded.head_sha, head_ref_deleted = excluded.head_ref_deleted,
           base_ref = excluded.base_ref, base_sha = excluded.base_sha,
           mergeable = excluded.mergeable, in_merge_queue = excluded.in_merge_queue,
           review_decision = excluded.review_decision,
           checks_observable = excluded.checks_observable, additions = excluded.additions,
           deletions = excluded.deletions, changed_files = excluded.changed_files,
           commits = excluded.commits, labels_json = excluded.labels_json,
           created_at = excluded.created_at, updated_at = excluded.updated_at,
           ready_at = COALESCE(excluded.ready_at, pull_requests.ready_at),
           closed_at = excluded.closed_at,
           merged_at = excluded.merged_at,
           last_human_activity_at = excluded.last_human_activity_at,
           last_activity_at = excluded.last_activity_at,
           last_meaningful_event_at = excluded.last_meaningful_event_at,
           artifact_coverage_complete = CASE
             WHEN pull_requests.head_sha IS excluded.head_sha
             THEN pull_requests.artifact_coverage_complete ELSE 0 END,
           artifact_checked_at = CASE
             WHEN pull_requests.head_sha IS excluded.head_sha
             THEN pull_requests.artifact_checked_at ELSE NULL END,
           version = excluded.version, synced_at = excluded.synced_at",
    )
    .bind(account_id)
    .bind(&pr.id)
    .bind(&pr.base_repo_id)
    .bind(pr.number)
    .bind(&pr.author_id)
    .bind(&pr.author_login)
    .bind(pr.author_is_bot)
    .bind(&pr.title)
    .bind(pr.state.as_str())
    .bind(pr.is_draft)
    .bind(pr.head_repo_full_name.as_deref())
    .bind(&pr.head_ref)
    .bind(pr.head_sha.as_deref())
    .bind(pr.head_ref_deleted)
    .bind(&pr.base_ref)
    .bind(pr.base_sha.as_deref())
    .bind(mergeable)
    .bind(pr.in_merge_queue)
    .bind(pr.review_decision.as_deref())
    .bind(pr.checks_observable)
    .bind(pr.additions)
    .bind(pr.deletions)
    .bind(pr.changed_files)
    .bind(pr.commits)
    .bind(labels)
    .bind(pr.created_at)
    .bind(pr.updated_at)
    .bind(pr.ready_at)
    .bind(pr.closed_at)
    .bind(pr.merged_at)
    .bind(pr.last_human_activity_at)
    .bind(pr.last_activity_at)
    .bind(meaningful_at)
    .bind(version)
    .bind(now)
    .execute(&mut *conn)
    .await?;

    // Roles are only added: each scan sees one side of a dual-role pull request.
    for (asserted, role) in [
        (pr.role_maintainer, "maintainer"),
        (pr.role_authored, "authored"),
    ] {
        if asserted {
            sqlx::query(
                "INSERT INTO pr_roles (account_id, pr_id, role) VALUES (?1, ?2, ?3)
                 ON CONFLICT DO NOTHING",
            )
            .bind(account_id)
            .bind(&pr.id)
            .bind(role)
            .execute(&mut *conn)
            .await?;
        }
    }
    Ok(())
}

/// Drops only the child collections that were read completely. Checks are handled under
/// `replace_checks`, dependency edges under `replace_dependencies`.
async fn clear_complete_children(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr: &SyncedPrInput,
) -> Result<()> {
    // Comments go before the threads they reference.
    for (replace, sql) in [
        (
            pr.replace_threads,
            "DELETE FROM comments WHERE account_id = ?1 AND pr_id = ?2",
        ),
        (
            pr.replace_threads,
            "DELETE FROM review_threads WHERE account_id = ?1 AND pr_id = ?2",
        ),
        (
            pr.replace_reviews,
            "DELETE FROM pr_reviews WHERE account_id = ?1 AND pr_id = ?2",
        ),
        (
            pr.replace_issues,
            "DELETE FROM issue_refs
             WHERE account_id = ?1 AND pr_id = ?2 AND link_kind = 'closing'",
        ),
        (
            pr.replace_cross_refs,
            "DELETE FROM issue_refs
             WHERE account_id = ?1 AND pr_id = ?2 AND link_kind = 'cross_reference'",
        ),
    ] {
        if replace {
            sqlx::query(sql)
                .bind(account_id)
                .bind(&pr.id)
                .execute(&mut *conn)
                .await?;
        }
    }
    Ok(())
}

async fn insert_discussion(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr: &SyncedPrInput,
) -> Result<()> {
    for review in &pr.reviews {
        sqlx::query(
            "INSERT INTO pr_reviews (account_id, id, pr_id, reviewer_login, reviewer_is_bot,
               state, commit_sha, body_excerpt, submitted_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(account_id, id) DO UPDATE SET
               reviewer_login = excluded.reviewer_login,
               reviewer_is_bot = excluded.reviewer_is_bot, state = excluded.state,
               commit_sha = excluded.commit_sha, body_excerpt = excluded.body_excerpt,
               submitted_at = excluded.submitted_at",
        )
        .bind(account_id)
        .bind(&review.id)
        .bind(&pr.id)
        .bind(&review.reviewer_login)
        .bind(review.reviewer_is_bot)
        .bind(&review.state)
        .bind(review.commit_sha.as_deref())
        .bind(review.body_excerpt.as_deref())
        .bind(review.submitted_at)
        .execute(&mut *conn)
        .await?;
    }
    // Threads go first: comments reference them through a composite foreign key.
    for thread in &pr.threads {
        sqlx::query(
            "INSERT INTO review_threads (account_id, id, pr_id, path, line, is_resolved,
               is_outdated, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(account_id, id) DO UPDATE SET
               path = excluded.path, line = excluded.line, is_resolved = excluded.is_resolved,
               is_outdated = excluded.is_outdated, updated_at = excluded.updated_at",
        )
        .bind(account_id)
        .bind(&thread.id)
        .bind(&pr.id)
        .bind(thread.path.as_deref())
        .bind(thread.line)
        .bind(thread.is_resolved)
        .bind(thread.is_outdated)
        .bind(thread.updated_at)
        .execute(&mut *conn)
        .await?;
    }
    for comment in &pr.comments {
        sqlx::query(
            "INSERT INTO comments (account_id, id, pr_id, thread_id, kind, author_login,
               author_is_bot, body_excerpt, created_at)
             VALUES (?1, ?2, ?3,
               (SELECT id FROM review_threads
                 WHERE account_id = ?1 AND pr_id = ?3 AND id = ?4),
               ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(account_id, id) DO UPDATE SET
               thread_id = excluded.thread_id, body_excerpt = excluded.body_excerpt",
        )
        .bind(account_id)
        .bind(&comment.id)
        .bind(&pr.id)
        .bind(comment.thread_id.as_deref())
        .bind(&comment.kind)
        .bind(&comment.author_login)
        .bind(comment.author_is_bot)
        .bind(comment.body_excerpt.as_deref())
        .bind(comment.created_at)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Update the current head's checks. Only a complete snapshot replaces the whole set.
async fn upsert_head_checks(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr: &SyncedPrInput,
) -> Result<()> {
    // A partial page cannot prove that a previously observed check disappeared.
    if pr.replace_checks {
        sqlx::query(
            "DELETE FROM check_runs WHERE account_id = ?1 AND pr_id = ?2 AND head_sha = ?3",
        )
        .bind(account_id)
        .bind(&pr.id)
        .bind(pr.head_sha.as_deref())
        .execute(&mut *conn)
        .await?;
    }
    let status_prefix = format!("{}:status:", pr.id);
    for check in &pr.checks {
        // A commit status can get a new ID for the same context. A CheckRun
        // with that name is independent, even when its app slug is "status".
        if !pr.replace_checks && check.id.starts_with(&status_prefix) {
            sqlx::query(
                "DELETE FROM check_runs
                 WHERE account_id = ?1 AND pr_id = ?2 AND head_sha = ?3
                   AND name = ?4 COLLATE NOCASE
                   AND instr(id, ?5) = 1 AND id <> ?6",
            )
            .bind(account_id)
            .bind(&pr.id)
            .bind(&check.head_sha)
            .bind(&check.name)
            .bind(&status_prefix)
            .bind(&check.id)
            .execute(&mut *conn)
            .await?;
        }
        sqlx::query(
            "INSERT INTO check_runs (account_id, id, pr_id, head_sha, name, provider, status,
               conclusion, is_required, attempt, details_url, started_at, completed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(account_id, id) DO UPDATE SET
               pr_id = excluded.pr_id, head_sha = excluded.head_sha, name = excluded.name,
               provider = excluded.provider, status = excluded.status,
               conclusion = excluded.conclusion, is_required = excluded.is_required,
               attempt = excluded.attempt, details_url = excluded.details_url,
               started_at = excluded.started_at, completed_at = excluded.completed_at",
        )
        .bind(account_id)
        .bind(&check.id)
        .bind(&pr.id)
        .bind(&check.head_sha)
        .bind(&check.name)
        .bind(&check.provider)
        .bind(&check.status)
        .bind(check.conclusion.as_deref())
        .bind(check.is_required)
        .bind(check.attempt)
        .bind(check.details_url.as_deref())
        .bind(check.started_at)
        .bind(check.completed_at)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn insert_links_and_events(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr: &SyncedPrInput,
) -> Result<()> {
    for issue in &pr.issues {
        sqlx::query(
            "INSERT INTO issue_refs (account_id, id, pr_id, issue_repo, issue_number, title,
               state, link_kind, url, visible)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(account_id, id) DO UPDATE SET
               title = excluded.title, state = excluded.state, url = excluded.url,
               visible = excluded.visible,
               link_kind = CASE WHEN issue_refs.link_kind = 'closing' THEN 'closing'
                 ELSE excluded.link_kind END",
        )
        .bind(account_id)
        .bind(&issue.id)
        .bind(&pr.id)
        .bind(&issue.issue_repo)
        .bind(issue.issue_number)
        .bind(issue.title.as_deref())
        .bind(issue.state.as_deref())
        .bind(issue.link_kind.as_str())
        .bind(&issue.url)
        .bind(issue.visible)
        .execute(&mut *conn)
        .await?;
    }
    for event in &pr.events {
        sqlx::query(
            "INSERT INTO pr_events (account_id, id, pr_id, event_type, actor_login,
               actor_is_bot, summary, url, source_at, observed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(account_id, id) DO NOTHING",
        )
        .bind(account_id)
        .bind(&event.id)
        .bind(&pr.id)
        .bind(&event.event_type)
        .bind(event.actor_login.as_deref())
        .bind(event.actor_is_bot)
        .bind(&event.summary)
        .bind(event.url.as_deref())
        .bind(event.source_at)
        .bind(event.observed_at)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// True when at least one native stack is stored for this repository.
pub async fn repo_has_stored_stacks(
    pool: &SqlitePool,
    account_id: &str,
    repo_id: &str,
) -> Result<bool> {
    let stored: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pr_stacks WHERE account_id = ?1 AND repo_id = ?2)",
    )
    .bind(account_id)
    .bind(repo_id)
    .fetch_one(pool)
    .await?;
    Ok(stored)
}

/// Recomputes every stack-owned edge of one repository from the stored stacks. A repository
/// without stored stacks costs a single existence check and nothing else.
#[allow(clippy::too_many_lines)]
async fn rebuild_repo_native_stack_edges(
    conn: &mut SqliteConnection,
    account_id: &str,
    repo_id: &str,
) -> Result<()> {
    let has_stacks: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pr_stacks WHERE account_id = ?1 AND repo_id = ?2)",
    )
    .bind(account_id)
    .bind(repo_id)
    .fetch_one(&mut *conn)
    .await?;
    if !has_stacks {
        return Ok(());
    }
    // Stack entries can be stored before the PR rows of a batch exist; one set-based pass binds
    // them to the rows that are present now.
    sqlx::query(
        "UPDATE pr_stack_entries SET pr_id = (SELECT p.id FROM pull_requests p
              WHERE p.account_id = pr_stack_entries.account_id
                AND p.base_repo_id = ?2 AND p.number = pr_stack_entries.pr_number)
          WHERE account_id = ?1
            AND stack_id IN (SELECT id FROM pr_stacks WHERE account_id = ?1 AND repo_id = ?2)",
    )
    .bind(account_id)
    .bind(repo_id)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM dependency_edges
          WHERE account_id = ?1 AND kind IN ('native_stack', 'closed_parent')
            AND pr_id IN (SELECT id FROM pull_requests
                          WHERE account_id = ?1 AND base_repo_id = ?2)",
    )
    .bind(account_id)
    .bind(repo_id)
    .execute(&mut *conn)
    .await?;
    let live: std::collections::HashMap<i64, (String, String, String, Option<String>)> =
        sqlx::query_as::<_, (i64, String, String, String, Option<String>)>(
            "SELECT number, id, state, base_ref, head_ref FROM pull_requests
              WHERE account_id = ?1 AND base_repo_id = ?2",
        )
        .bind(account_id)
        .bind(repo_id)
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|(number, id, state, base_ref, head_ref)| (number, (id, state, base_ref, head_ref)))
        .collect();
    let stored_stacks: Vec<(String, i64, String)> = sqlx::query_as(
        "SELECT id, stack_number, trunk_ref FROM pr_stacks
          WHERE account_id = ?1 AND repo_id = ?2 AND is_open = 1
          ORDER BY stack_number ASC, id ASC",
    )
    .bind(account_id)
    .bind(repo_id)
    .fetch_all(&mut *conn)
    .await?;
    // First stack wins across stacks: a PR that already received a native_stack edge in an
    // earlier (lower-numbered) open stack is not re-parented by a later one.
    let mut seen_pr_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (stack_id, stack_number, trunk_ref) in stored_stacks {
        let stored_entries: Vec<(i64, i64, String, Option<String>)> = sqlx::query_as(
            "SELECT position, pr_number, state, head_ref FROM pr_stack_entries
              WHERE account_id = ?1 AND stack_id = ?2
              ORDER BY position ASC",
        )
        .bind(account_id)
        .bind(&stack_id)
        .fetch_all(&mut *conn)
        .await?;
        let mut member_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut lower_labels: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut lower_heads: Vec<String> = Vec::new();
        for (index, entry) in stored_entries.iter().enumerate() {
            let (position, pr_number, _state, head_ref) = entry;
            let resolved = live.get(pr_number);
            let child_id = resolved.map(|(id, _, _, _)| id.clone());
            if index > 0
                && let Some((child_id, _, child_base_ref, _)) = resolved
                && let Some(prev) = stored_entries.get(index - 1)
            {
                // Only a branch deleted from a lower layer is described by the stack; the trunk
                // branch itself may be owned by an external PR outside the stack.
                let deleted_branch_hit = lower_heads.iter().any(|head| head == child_base_ref);
                if !member_ids.is_empty() || !lower_labels.is_empty() || deleted_branch_hit {
                    let mut qb: sqlx::QueryBuilder<Sqlite> =
                        sqlx::QueryBuilder::new("DELETE FROM dependency_edges WHERE account_id = ");
                    qb.push_bind(account_id);
                    qb.push(" AND pr_id = ");
                    qb.push_bind(child_id.as_str());
                    qb.push(" AND kind NOT IN ('native_stack', 'closed_parent') AND (");
                    let mut first = true;
                    if !member_ids.is_empty() {
                        qb.push("parent_pr_id IN (");
                        let mut sep = qb.separated(", ");
                        for id in &member_ids {
                            sep.push_bind(id.as_str());
                        }
                        sep.push_unseparated(")");
                        first = false;
                    }
                    if !lower_labels.is_empty() {
                        if !first {
                            qb.push(" OR ");
                        }
                        qb.push("parent_label IN (");
                        let mut sep = qb.separated(", ");
                        for label in &lower_labels {
                            sep.push_bind(label.as_str());
                        }
                        sep.push_unseparated(")");
                        first = false;
                    }
                    if deleted_branch_hit {
                        if !first {
                            qb.push(" OR ");
                        }
                        qb.push("kind = 'deleted_branch'");
                    }
                    qb.push(")");
                    qb.build().execute(&mut *conn).await?;
                }
                let prev_state = prev.2.as_str();
                let prev_live_state = live.get(&prev.1).map(|(_, state, _, _)| state.as_str());
                // A live row wins over the stored state, so a reopened PR is `open` at once.
                let prev_effective_state =
                    if prev_state == "merged" || prev_live_state == Some("merged") {
                        "merged"
                    } else if let Some(live_state) = prev_live_state {
                        live_state
                    } else {
                        prev_state
                    };
                let prev_pr_id = live.get(&prev.1).map(|(id, _, _, _)| id.as_str());
                let (kind, evidence) = if prev_effective_state == "closed" {
                    (
                        DependencyKind::ClosedParent,
                        format!(
                            "GitHub stack #{stack_number} (trunk {trunk_ref}): parent #{} is closed without merge",
                            prev.1
                        ),
                    )
                } else {
                    (
                        DependencyKind::NativeStack,
                        format!(
                            "GitHub stack #{stack_number} (trunk {trunk_ref}): layer {position} depends on #{}",
                            prev.1
                        ),
                    )
                };
                let edge_id = format!("{child_id}:native_stack:{stack_id}:{}", prev.1);
                if seen_pr_ids.insert(child_id.clone()) {
                    sqlx::query(
                        "INSERT INTO dependency_edges (account_id, id, pr_id, parent_pr_id,
                               parent_label, kind, evidence)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                         ON CONFLICT(account_id, id) DO UPDATE SET
                           parent_pr_id = excluded.parent_pr_id,
                           parent_label = excluded.parent_label,
                           kind = excluded.kind,
                           evidence = excluded.evidence",
                    )
                    .bind(account_id)
                    .bind(&edge_id)
                    .bind(child_id.as_str())
                    .bind(prev_pr_id)
                    .bind(format!("#{}", prev.1))
                    .bind(kind.as_str())
                    .bind(&evidence)
                    .execute(&mut *conn)
                    .await?;
                }
            }
            // The layers below keep their labels and heads for the layers above.
            lower_labels.insert(format!("#{pr_number}"));
            if let Some(head_ref) = head_ref
                && !head_ref.is_empty()
            {
                lower_labels.insert(head_ref.clone());
                lower_heads.push(head_ref.clone());
            }
            if let Some(child_id) = &child_id {
                member_ids.insert(child_id.clone());
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
async fn insert_dependencies(
    conn: &mut SqliteConnection,
    account_id: &str,
    pr: &SyncedPrInput,
) -> Result<()> {
    if pr
        .dependencies
        .iter()
        .any(|edge| edge.parent_pr_id.is_some())
    {
        sqlx::query(
            "DELETE FROM dependency_edges
             WHERE account_id = ?1 AND pr_id = ?2 AND parent_pr_id IS NULL
               AND kind NOT IN ('native_stack', 'closed_parent')",
        )
        .bind(account_id)
        .bind(&pr.id)
        .execute(&mut *conn)
        .await?;
    }
    // A PR that already sits inside a stored *open* native stack must not collect heuristic edges
    // the stack itself describes; those are owned by rebuild_repo_native_stack_edges.
    let stack_hit = sqlx::query_as::<_, (String, String, i64)>(
        "SELECT s.trunk_ref, s.id, e.position FROM pr_stack_entries e JOIN pr_stacks s
             ON s.account_id = e.account_id AND s.id = e.stack_id
            WHERE e.account_id = ?1 AND e.pr_id = ?2 AND s.is_open = 1
            ORDER BY s.stack_number ASC, s.id ASC
            LIMIT 1",
    )
    .bind(account_id)
    .bind(&pr.id)
    .fetch_optional(&mut *conn)
    .await?;
    let mut in_open_stack = false;
    let mut stack_members: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut stack_labels: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut stack_lower_heads: Vec<String> = Vec::new();
    if let Some((_trunk_ref, stack_id, position)) = stack_hit {
        in_open_stack = true;
        // Only the strictly lower layers of the stack belong to this PR.
        for row in sqlx::query(
            "SELECT pr_id, pr_number, head_ref FROM pr_stack_entries
              WHERE account_id = ?1 AND stack_id = ?2 AND position < ?3",
        )
        .bind(account_id)
        .bind(&stack_id)
        .bind(position)
        .fetch_all(&mut *conn)
        .await?
        {
            if let Ok(Some(member)) = row.try_get::<Option<String>, _>("pr_id") {
                stack_members.insert(member);
            }
            if let Ok(number) = row.try_get::<i64, _>("pr_number") {
                stack_labels.insert(format!("#{number}"));
            }
            if let Ok(Some(head_ref)) = row.try_get::<Option<String>, _>("head_ref")
                && !head_ref.is_empty()
            {
                stack_labels.insert(head_ref.clone());
                stack_lower_heads.push(head_ref);
            }
        }
    }
    for edge in &pr.dependencies {
        let native = matches!(
            edge.kind,
            DependencyKind::NativeStack | DependencyKind::ClosedParent
        );
        if !native && in_open_stack {
            let member_parent = edge
                .parent_pr_id
                .as_deref()
                .is_some_and(|parent| stack_members.contains(parent));
            let label_parent = stack_labels.contains(&edge.parent_label);
            // A lower layer whose branch was deleted.
            let deleted_on_lower = matches!(edge.kind, DependencyKind::DeletedBranch)
                && stack_lower_heads.iter().any(|head| head == &pr.base_ref);
            if member_parent || label_parent || deleted_on_lower {
                continue;
            }
        }
        sqlx::query(
            "INSERT INTO dependency_edges (account_id, id, pr_id, parent_pr_id, parent_label,
               kind, evidence)
             VALUES (?1, ?2, ?3,
               (SELECT id FROM pull_requests WHERE account_id = ?1 AND id = ?4),
               ?5, ?6, ?7)
             ON CONFLICT(account_id, id) DO UPDATE SET
               parent_pr_id = excluded.parent_pr_id,
               parent_label = excluded.parent_label,
               kind = excluded.kind,
               evidence = excluded.evidence",
        )
        .bind(account_id)
        .bind(&edge.id)
        .bind(&pr.id)
        .bind(edge.parent_pr_id.as_deref())
        .bind(&edge.parent_label)
        .bind(edge.kind.as_str())
        .bind(&edge.evidence)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn write_pr_batch(
    conn: &mut SqliteConnection,
    account_id: &str,
    prs: &[SyncedPrInput],
    now: DateTime<Utc>,
) -> Result<()> {
    for pr in prs {
        let old_base: Option<String> = sqlx::query_scalar(
            "SELECT base_ref FROM pull_requests WHERE account_id = ?1 AND id = ?2",
        )
        .bind(account_id)
        .bind(&pr.id)
        .fetch_optional(&mut *conn)
        .await?;
        if old_base.is_some_and(|old| old != pr.base_ref) {
            sqlx::query(
                "DELETE FROM dependency_edges
                  WHERE account_id = ?1 AND pr_id = ?2
                    AND kind NOT IN ('native_stack', 'closed_parent')",
            )
            .bind(account_id)
            .bind(&pr.id)
            .execute(&mut *conn)
            .await?;
        }
        upsert_pr_row(conn, account_id, pr, now).await?;
        clear_complete_children(conn, account_id, pr).await?;
        insert_discussion(conn, account_id, pr).await?;
        insert_links_and_events(conn, account_id, pr).await?;
        upsert_head_checks(conn, account_id, pr).await?;
        if pr.replace_dependencies {
            sqlx::query(
                "DELETE FROM dependency_edges
                  WHERE account_id = ?1 AND pr_id = ?2
                    AND kind NOT IN ('native_stack', 'closed_parent')",
            )
            .bind(account_id)
            .bind(&pr.id)
            .execute(&mut *conn)
            .await?;
        }
    }
    // Stack entries and stack edges can be stored before the PR rows of this batch exist; one
    // set-based rebuild per repository binds them to the rows that are present now.
    let mut rebuilt: Vec<&str> = Vec::new();
    for pr in prs {
        if !rebuilt.contains(&pr.base_repo_id.as_str()) {
            rebuilt.push(pr.base_repo_id.as_str());
            rebuild_repo_native_stack_edges(conn, account_id, &pr.base_repo_id).await?;
        }
    }
    // Second pass, so a parent that appears later in the batch already exists.
    for pr in prs.iter().filter(|pr| !pr.dependencies.is_empty()) {
        insert_dependencies(conn, account_id, pr).await?;
    }
    Ok(())
}

/// Replace every native stack of one repository with a freshly fetched set. Truncated
/// pagination only marks the stored stacks incomplete: confirmed stacks are never wiped.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub async fn replace_repo_stacks_guarded(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
    repo_id: &str,
    stacks: &[crate::github::NativeStack],
    etag_key: &str,
    new_etag: Option<&str>,
    complete: bool,
    now: DateTime<Utc>,
) -> Result<Option<()>> {
    let Some(mut tx) = begin_guarded(pool, account_id, expected_generation).await? else {
        return Ok(None);
    };
    if !complete {
        sqlx::query("DELETE FROM http_etags WHERE account_id = ?1 AND resource_key = ?2")
            .bind(account_id)
            .bind(etag_key)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE pr_stacks SET incomplete = 1 WHERE account_id = ?1 AND repo_id = ?2")
            .bind(account_id)
            .bind(repo_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(Some(()));
    }
    match new_etag {
        Some(etag) => write_etag(&mut tx, account_id, etag_key, etag, now).await?,
        None => {
            sqlx::query("DELETE FROM http_etags WHERE account_id = ?1 AND resource_key = ?2")
                .bind(account_id)
                .bind(etag_key)
                .execute(&mut *tx)
                .await?;
        }
    }
    // Stack-owned edges of this repository are recomputed below.
    sqlx::query(
        "DELETE FROM dependency_edges
          WHERE account_id = ?1
            AND kind IN ('native_stack', 'closed_parent')
            AND pr_id IN (SELECT id FROM pull_requests
                           WHERE account_id = ?1 AND base_repo_id = ?2)",
    )
    .bind(account_id)
    .bind(repo_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM pr_stacks WHERE account_id = ?1 AND repo_id = ?2")
        .bind(account_id)
        .bind(repo_id)
        .execute(&mut *tx)
        .await?;
    let live: std::collections::HashMap<i64, (String, String, String)> =
        sqlx::query_as::<_, (i64, String, String, String)>(
            "SELECT number, id, state, base_ref FROM pull_requests
              WHERE account_id = ?1 AND base_repo_id = ?2",
        )
        .bind(account_id)
        .bind(repo_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|(number, id, state, base_ref)| (number, (id, state, base_ref)))
        .collect();
    for stack in stacks {
        sqlx::query(
            "INSERT INTO pr_stacks (account_id, id, repo_id, stack_number, trunk_ref, is_open,
                   incomplete, synced_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)
             ON CONFLICT(account_id, id) DO UPDATE SET
               repo_id = excluded.repo_id,
               stack_number = excluded.stack_number,
               trunk_ref = excluded.trunk_ref,
               is_open = excluded.is_open,
               incomplete = excluded.incomplete,
               synced_at = excluded.synced_at",
        )
        .bind(account_id)
        .bind(&stack.id)
        .bind(repo_id)
        .bind(stack.number)
        .bind(&stack.trunk_ref)
        .bind(stack.is_open)
        .bind(now.to_rfc3339())
        .execute(&mut *tx)
        .await?;
        let mut ordered: Vec<&crate::github::NativeStackEntry> = stack.entries.iter().collect();
        ordered.sort_by_key(|entry| entry.position);
        for entry in &ordered {
            let resolved = live.get(&entry.pr_number).map(|(id, _, _)| id);
            sqlx::query(
                "INSERT INTO pr_stack_entries (account_id, stack_id, position, pr_number, pr_id,
                       state, draft, head_ref, head_sha)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(account_id, stack_id, position) DO UPDATE SET
                   pr_number = excluded.pr_number,
                   pr_id = excluded.pr_id,
                   state = excluded.state,
                   draft = excluded.draft,
                   head_ref = excluded.head_ref,
                   head_sha = excluded.head_sha",
            )
            .bind(account_id)
            .bind(&stack.id)
            .bind(i64::from(entry.position))
            .bind(entry.pr_number)
            .bind(resolved)
            .bind(&entry.state)
            .bind(entry.draft)
            .bind(entry.head_ref.as_deref())
            .bind(entry.head_sha.as_deref())
            .execute(&mut *tx)
            .await?;
        }
    }
    // Every stored stack row is in place; the repository's stack-owned edges are recomputed once
    // for the whole repository instead of once per entry.
    rebuild_repo_native_stack_edges(&mut tx, account_id, repo_id).await?;
    tx.commit().await?;
    Ok(Some(()))
}

/// Mark every stored stack of one repository as incomplete. The stored stacks etag is kept.
pub async fn mark_repo_stacks_incomplete_guarded(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
    repo_id: &str,
    _etag_key: &str,
) -> Result<bool> {
    let Some(mut tx) = begin_guarded(pool, account_id, expected_generation).await? else {
        return Ok(false);
    };
    sqlx::query("UPDATE pr_stacks SET incomplete = 1 WHERE account_id = ?1 AND repo_id = ?2")
        .bind(account_id)
        .bind(repo_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

/// An unchanged stacks payload confirms the stored stacks again.
pub async fn reconcile_repo_stacks_not_modified_guarded(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
    repo_id: &str,
) -> Result<bool> {
    let Some(mut tx) = begin_guarded(pool, account_id, expected_generation).await? else {
        return Ok(false);
    };

    sqlx::query("UPDATE pr_stacks SET incomplete = 0 WHERE account_id = ?1 AND repo_id = ?2")
        .bind(account_id)
        .bind(repo_id)
        .execute(&mut *tx)
        .await?;
    rebuild_repo_native_stack_edges(&mut tx, account_id, repo_id).await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn upsert_synced_pr_batch(
    pool: &SqlitePool,
    account_id: &str,
    prs: &[SyncedPrInput],
    now: DateTime<Utc>,
) -> Result<usize> {
    let mut tx = pool.begin_with(BEGIN_WRITE).await?;
    write_pr_batch(&mut tx, account_id, prs, now).await?;
    tx.commit().await?;
    Ok(prs.len())
}

pub async fn upsert_synced_pr_batch_guarded(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
    prs: &[SyncedPrInput],
    now: DateTime<Utc>,
) -> Result<Option<usize>> {
    let Some(mut tx) = begin_guarded(pool, account_id, expected_generation).await? else {
        return Ok(None);
    };
    write_pr_batch(&mut tx, account_id, prs, now).await?;
    tx.commit().await?;
    Ok(Some(prs.len()))
}

pub async fn update_account_sync_status(
    pool: &SqlitePool,
    account_id: &str,
    last_sync_at: DateTime<Utc>,
    coverage_complete: bool,
) -> Result<()> {
    sqlx::query("UPDATE accounts SET last_sync_at = ?2, coverage_complete = ?3 WHERE id = ?1")
        .bind(account_id)
        .bind(last_sync_at)
        .bind(coverage_complete)
        .execute(pool)
        .await?;
    Ok(())
}

/// `last_sync_at = None` keeps the stored time and updates only coverage.
pub async fn update_account_sync_status_guarded(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
    last_sync_at: Option<DateTime<Utc>>,
    coverage_complete: bool,
) -> Result<bool> {
    let Some(mut tx) = begin_guarded(pool, account_id, expected_generation).await? else {
        return Ok(false);
    };
    sqlx::query(
        "UPDATE accounts SET last_sync_at = COALESCE(?2, last_sync_at), coverage_complete = ?3
         WHERE id = ?1",
    )
    .bind(account_id)
    .bind(last_sync_at)
    .bind(coverage_complete)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Inserts an excluded placeholder, or refreshes the identity and visibility of a known
/// repository without touching its permission or scope.
pub(super) async fn write_repo_placeholder(
    conn: &mut SqliteConnection,
    account_id: &str,
    repo: &DiscoveredRepoInput,
    now: DateTime<Utc>,
) -> Result<()> {
    release_full_name(conn, account_id, repo).await?;
    sqlx::query(
        "INSERT INTO repositories (account_id, id, owner, name, full_name, owner_type,
           visibility, is_archived, is_fork, permission, last_auth_check)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'unknown', ?10)
         ON CONFLICT(account_id, id) DO UPDATE SET
           owner = excluded.owner, name = excluded.name, full_name = excluded.full_name,
           owner_type = excluded.owner_type, visibility = excluded.visibility,
           is_archived = excluded.is_archived, is_fork = excluded.is_fork,
           last_auth_check = excluded.last_auth_check,
           missing_discovery_count = CASE
             WHEN repositories.permission = 'unknown' AND lower(repositories.visibility) = 'public'
              AND lower(excluded.visibility) = 'public' THEN 0
             ELSE repositories.missing_discovery_count END",
    )
    .bind(account_id)
    .bind(&repo.id)
    .bind(&repo.owner)
    .bind(&repo.name)
    .bind(&repo.full_name)
    .bind(&repo.owner_type)
    .bind(&repo.visibility)
    .bind(repo.is_archived)
    .bind(repo.is_fork)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO repo_scopes (account_id, repo_id, included, reason, manual_override,
           write_opt_in, permission_evidence, checked_at)
         VALUES (?1, ?2, 0, 'excluded', NULL, 0, ?3, ?4)
         ON CONFLICT(account_id, repo_id) DO NOTHING",
    )
    .bind(account_id)
    .bind(&repo.id)
    .bind(&repo.permission_evidence)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Satisfies the base repository foreign key for an authored pull request in an external
/// repository, without adding it to the maintainer view.
pub async fn ensure_repo_placeholder_for_authored_pr(
    pool: &SqlitePool,
    account_id: &str,
    repo: &DiscoveredRepoInput,
    now: DateTime<Utc>,
) -> Result<()> {
    let mut tx = pool.begin_with(BEGIN_WRITE).await?;
    write_repo_placeholder(&mut tx, account_id, repo, now).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn ensure_repo_placeholder_guarded(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
    repo: &DiscoveredRepoInput,
    now: DateTime<Utc>,
) -> Result<bool> {
    let Some(mut tx) = begin_guarded(pool, account_id, expected_generation).await? else {
        return Ok(false);
    };
    write_repo_placeholder(&mut tx, account_id, repo, now).await?;
    tx.commit().await?;
    Ok(true)
}
