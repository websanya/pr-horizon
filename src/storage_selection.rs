//! Account-scoped repository selection and generation fencing.

use std::collections::HashSet;

use anyhow::Result;
use sqlx::{Row, SqliteConnection, SqlitePool};

use super::resolve_scope;
use crate::domain::RepoPermission;

pub async fn repository_mode(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT repository_mode FROM accounts WHERE id = ?1 AND connection_generation = ?2",
    )
    .bind(account_id)
    .bind(generation)
    .fetch_optional(pool)
    .await?)
}

pub async fn list_selected_repository_ids(
    pool: &SqlitePool,
    account_id: &str,
) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT repo_id FROM selected_repositories WHERE account_id = ?1 ORDER BY repo_id",
    )
    .bind(account_id)
    .fetch_all(pool)
    .await?)
}

async fn write_selected_repositories(
    conn: &mut SqliteConnection,
    account_id: &str,
    repo_ids: &[String],
    eligibility: &[(&String, bool)],
) -> Result<()> {
    // The picker resends the whole authoritative selection, so replace it outright.
    // IDs the list no longer shows stay in `repo_ids` until they are removed.
    sqlx::query("DELETE FROM selected_repositories WHERE account_id = ?1")
        .bind(account_id)
        .execute(&mut *conn)
        .await?;
    for id in repo_ids {
        sqlx::query("INSERT INTO selected_repositories (account_id, repo_id) VALUES (?1, ?2)")
            .bind(account_id)
            .bind(id)
            .execute(&mut *conn)
            .await?;
    }
    sqlx::query(
        "UPDATE repo_scopes SET included = 0, reason = 'excluded', manual_override = NULL
             WHERE account_id = ?1",
    )
    .bind(account_id)
    .execute(&mut *conn)
    .await?;
    for (id, eligible) in eligibility {
        sqlx::query(
            "UPDATE repo_scopes SET included = ?3, reason = ?4, manual_override = 1
                 WHERE account_id = ?1 AND repo_id = ?2",
        )
        .bind(account_id)
        .bind(id)
        .bind(*eligible)
        .bind(if *eligible { "manual" } else { "excluded" })
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query(
        "DELETE FROM pull_requests WHERE account_id = ?1 AND NOT EXISTS
               (SELECT 1 FROM repo_scopes s WHERE s.account_id = pull_requests.account_id
                 AND s.repo_id = pull_requests.base_repo_id AND s.manual_override = 1)",
    )
    .bind(account_id)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn restore_automatic_scopes(conn: &mut SqliteConnection, account_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM selected_repositories WHERE account_id = ?1")
        .bind(account_id)
        .execute(&mut *conn)
        .await?;
    let rows = sqlx::query(
            "SELECT s.repo_id, r.permission, r.owner, a.login, s.write_opt_in
             FROM repo_scopes s JOIN repositories r ON r.account_id = s.account_id AND r.id = s.repo_id
             JOIN accounts a ON a.id = s.account_id WHERE s.account_id = ?1",
        )
        .bind(account_id)
        .fetch_all(&mut *conn)
        .await?;
    for row in rows {
        let permission = RepoPermission::from_wire(&row.try_get::<String, _>("permission")?);
        let owned = row
            .try_get::<String, _>("owner")?
            .eq_ignore_ascii_case(&row.try_get::<String, _>("login")?);
        let (included, reason) =
            resolve_scope(permission, owned, row.try_get("write_opt_in")?, None);
        sqlx::query(
            "UPDATE repo_scopes SET included = ?3, reason = ?4, manual_override = NULL
                 WHERE account_id = ?1 AND repo_id = ?2",
        )
        .bind(account_id)
        .bind(row.try_get::<String, _>("repo_id")?)
        .bind(included)
        .bind(reason.as_str())
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

pub async fn select_repositories(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    mode: &str,
    repo_ids: &[String],
) -> Result<bool> {
    let mut ids = HashSet::new();
    if repo_ids.iter().any(|id| !ids.insert(id.as_str())) {
        return Ok(false);
    }
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let current: Option<String> = sqlx::query_scalar(
        "SELECT a.repository_mode FROM accounts a
         JOIN encrypted_credentials c ON c.account_id = a.id
         WHERE a.id = ?1 AND a.connection_generation = ?2 AND c.generation = ?2",
    )
    .bind(account_id)
    .bind(generation)
    .fetch_optional(&mut *tx)
    .await?;
    let allowed = matches!((current.as_deref(), mode), (Some("pending"), "automatic"))
        && repo_ids.is_empty()
        || matches!(
            (current.as_deref(), mode),
            (Some("pending" | "selected"), "selected")
        ) && !repo_ids.is_empty();
    if !allowed {
        return Ok(false);
    }
    let mut eligibility = Vec::with_capacity(repo_ids.len());
    for id in repo_ids {
        let row = sqlx::query(
            "SELECT r.permission, r.missing_discovery_count,
                    EXISTS (SELECT 1 FROM selected_repositories selected
                      WHERE selected.account_id = r.account_id AND selected.repo_id = r.id) AS chosen
             FROM repositories r JOIN repo_scopes s
             ON s.account_id = r.account_id AND s.repo_id = r.id
             WHERE r.account_id = ?1 AND r.id = ?2",
        )
        .bind(account_id)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            // A chosen ID may be temporarily missing from the list; keep it only
            // when this account already selected it.
            let retained: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM selected_repositories WHERE account_id = ?1 AND repo_id = ?2",
            )
            .bind(account_id)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
            if retained.is_none() {
                return Ok(false);
            }
            continue;
        };
        let chosen: bool = row.try_get("chosen")?;
        let permission = RepoPermission::from_wire(&row.try_get::<String, _>("permission")?);
        let missing: i64 = row.try_get("missing_discovery_count")?;
        let eligible = !matches!(permission, RepoPermission::Unknown) && missing == 0;
        if !chosen && !eligible {
            return Ok(false);
        }
        eligibility.push((id, eligible));
    }
    if mode == "selected" {
        write_selected_repositories(&mut tx, account_id, repo_ids, &eligibility).await?;
    } else {
        restore_automatic_scopes(&mut tx, account_id).await?;
    }

    sqlx::query(
        "UPDATE accounts SET repository_mode = ?2, connection_generation = connection_generation + 1,
         coverage_complete = 0, last_sync_at = NULL WHERE id = ?1",
    )
    .bind(account_id)
    .bind(mode)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE encrypted_credentials SET generation = generation + 1 WHERE account_id = ?1",
    )
    .bind(account_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM http_etags WHERE account_id = ?1")
        .bind(account_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}
