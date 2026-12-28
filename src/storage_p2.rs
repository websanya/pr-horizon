//! Artifact metadata storage. Report bodies are never stored.
#![forbid(unsafe_code)]
#![allow(clippy::missing_errors_doc)]

use anyhow::Result;
use chrono::{DateTime, Utc};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};

#[derive(Debug, Clone)]
pub struct SyncedArtifactVersionInput {
    pub artifact_id: String,
    pub version_id: String,
    pub number: i64,
    pub name: String,
    pub artifact_type: String,
    pub commit_oid: Option<String>,
    pub actor_login: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct ArtifactRefreshCandidate {
    pub pr_id: String,
    pub owner: String,
    pub repo_name: String,
    pub number: i64,
    pub head_sha: String,
}

/// Starts a write transaction, or returns `None` if the connection was replaced.
async fn begin_guarded(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
) -> Result<Option<Transaction<'static, Sqlite>>> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let current: Option<i64> =
        sqlx::query_scalar("SELECT connection_generation FROM accounts WHERE id = ?1")
            .bind(account_id)
            .fetch_optional(&mut *tx)
            .await?;
    Ok((current == Some(expected_generation)).then_some(tx))
}

pub async fn list_prs_needing_artifact_refresh(
    pool: &SqlitePool,
    account_id: &str,
    stale_before: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<ArtifactRefreshCandidate>> {
    // julianday() keeps comparisons independent of the stored RFC 3339 spelling.
    let rows = sqlx::query(
        "SELECT p.id, r.owner, r.name, p.number, p.head_sha
         FROM pull_requests p
         JOIN repositories r ON r.account_id = p.account_id AND r.id = p.base_repo_id
         LEFT JOIN repo_scopes s ON s.account_id = r.account_id AND s.repo_id = r.id
         WHERE p.account_id = ?1 AND p.state = 'open' AND p.head_sha IS NOT NULL
           AND (COALESCE(s.included, 0) = 1 OR EXISTS (SELECT 1 FROM pr_roles x
                WHERE x.account_id = p.account_id AND x.pr_id = p.id AND x.role = 'authored'
                  AND EXISTS (SELECT 1 FROM accounts a WHERE a.id = p.account_id AND a.repository_mode = 'automatic')))
           AND (p.artifact_checked_at IS NULL
                OR julianday(p.artifact_checked_at) < julianday(p.updated_at)
                OR julianday(p.artifact_checked_at) < julianday(?2))
         ORDER BY p.artifact_checked_at IS NOT NULL,
                  (p.artifact_checked_at IS NOT NULL
                   AND julianday(p.artifact_checked_at) < julianday(p.updated_at)) DESC,
                  p.artifact_checked_at ASC, p.updated_at DESC
         LIMIT ?3",
    )
    .bind(account_id)
    .bind(stale_before.to_rfc3339())
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let candidates = rows
        .iter()
        .map(|row| {
            Ok(ArtifactRefreshCandidate {
                pr_id: row.try_get("id")?,
                owner: row.try_get("owner")?,
                repo_name: row.try_get("name")?,
                number: row.try_get("number")?,
                head_sha: row.try_get("head_sha")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(candidates)
}

#[allow(clippy::too_many_arguments)]
pub async fn upsert_pr_artifacts_guarded(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
    pr_id: &str,
    expected_head_sha: &str,
    versions: &[SyncedArtifactVersionInput],
    complete: bool,
    checked_at: DateTime<Utc>,
) -> Result<bool> {
    let Some(mut tx) = begin_guarded(pool, account_id, expected_generation).await? else {
        return Ok(false);
    };
    let head = sqlx::query_scalar::<_, Option<String>>(
        "SELECT head_sha FROM pull_requests WHERE account_id = ?1 AND id = ?2",
    )
    .bind(account_id)
    .bind(pr_id)
    .fetch_optional(&mut *tx)
    .await?
    .flatten();
    // A push mid-pass only skips this snapshot; it must not cancel the sync.
    if head.as_deref() != Some(expected_head_sha) {
        return Ok(true);
    }
    if complete {
        sqlx::query("DELETE FROM pr_artifact_versions WHERE account_id = ?1 AND pr_id = ?2")
            .bind(account_id)
            .bind(pr_id)
            .execute(&mut *tx)
            .await?;
    }
    let fetched_at = checked_at.to_rfc3339();
    for version in versions {
        sqlx::query(
            "INSERT INTO pr_artifact_versions (account_id, pr_id, artifact_id, version_id,
                 number, name, artifact_type, commit_oid, actor_login, created_at, updated_at,
                 fetched_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(account_id, pr_id, artifact_id, version_id) DO UPDATE SET
                 number=excluded.number, name=excluded.name,
                 artifact_type=excluded.artifact_type, commit_oid=excluded.commit_oid,
                 actor_login=excluded.actor_login, created_at=excluded.created_at,
                 updated_at=excluded.updated_at, fetched_at=excluded.fetched_at",
        )
        .bind(account_id)
        .bind(pr_id)
        .bind(&version.artifact_id)
        .bind(&version.version_id)
        .bind(version.number)
        .bind(&version.name)
        .bind(&version.artifact_type)
        .bind(&version.commit_oid)
        .bind(&version.actor_login)
        .bind(version.created_at.to_rfc3339())
        .bind(version.updated_at.to_rfc3339())
        .bind(&fetched_at)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "UPDATE pull_requests SET artifact_coverage_complete = ?3, artifact_checked_at = ?4
         WHERE account_id = ?1 AND id = ?2 AND head_sha = ?5",
    )
    .bind(account_id)
    .bind(pr_id)
    .bind(complete)
    .bind(&fetched_at)
    .bind(expected_head_sha)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn mark_pr_artifacts_unknown_guarded(
    pool: &SqlitePool,
    account_id: &str,
    expected_generation: i64,
    pr_id: &str,
    expected_head_sha: &str,
    checked_at: DateTime<Utc>,
) -> Result<bool> {
    let Some(mut tx) = begin_guarded(pool, account_id, expected_generation).await? else {
        return Ok(false);
    };
    sqlx::query(
        "UPDATE pull_requests SET artifact_coverage_complete = 0, artifact_checked_at = ?4
         WHERE account_id = ?1 AND id = ?2 AND head_sha = ?3",
    )
    .bind(account_id)
    .bind(pr_id)
    .bind(expected_head_sha)
    .bind(checked_at.to_rfc3339())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}
