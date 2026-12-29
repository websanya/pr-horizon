//! Local issue snapshots and per-account triage. The list never reads discussion text.

use std::collections::BTreeSet;

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, SqliteConnection, SqlitePool};

use super::p1::{begin_guarded, write_repo_placeholder};
use crate::issues::IssuePull;
use crate::issues::{
    IssueAction, IssueComment, IssueCounts, IssueInput, IssueItem, IssuePage, IssueQuery,
    IssueRecord, MAX_ISSUE_PAGE_LIMIT, STALE_AFTER_DAYS,
};

const DEFAULT_LIMIT: usize = 50;

#[derive(Serialize, Deserialize)]
struct IssueDetail {
    description: String,
    comments: Vec<IssueComment>,
}

fn row_to_item(row: &SqliteRow, now: DateTime<Utc>) -> Result<IssueItem> {
    let mut issue: IssueRecord = serde_json::from_str(row.try_get("core_json")?)?;
    if let Some(data) = row.try_get::<Option<&str>, _>("detail_json")? {
        let detail: IssueDetail = serde_json::from_str(data)?;
        issue.description = detail.description;
        issue.comments = detail.comments;
    }
    let viewer: &str = row.try_get("login")?;
    let snoozed_until = row
        .try_get::<Option<DateTime<Utc>>, _>("snoozed_until")?
        .filter(|until| *until > now);
    let unread: bool = row.try_get("unread")?;
    let assigned = !viewer.is_empty()
        && issue
            .assignees
            .iter()
            .any(|a| a.eq_ignore_ascii_case(viewer));
    let stale = issue.is_open() && issue.updated_at + Duration::days(STALE_AFTER_DAYS) <= now;
    Ok(IssueItem {
        repo_id: row.try_get("repo_id")?,
        repo_full_name: row.try_get("full_name")?,
        linked_prs: Vec::new(),
        maintainer: row.try_get("maintainer")?,
        version: row.try_get("version")?,
        unread,
        pinned: row.try_get("pinned")?,
        snoozed_until,
        stale,
        assigned,
        needs_attention: issue.is_open() && unread && snoozed_until.is_none(),
        issue,
    })
}

fn matches_search(item: &IssueItem, needle: &str) -> bool {
    let needle = needle.trim();
    if let Some(number) = needle.strip_prefix('#') {
        return number.parse::<i64>().is_ok_and(|n| n == item.issue.number);
    }
    if needle.is_empty() {
        return true;
    }
    let needle = needle.to_lowercase();
    let record = &item.issue;
    item.repo_full_name.to_lowercase().contains(&needle)
        || record.title.to_lowercase().contains(&needle)
        || record
            .author
            .as_deref()
            .is_some_and(|a| a.to_lowercase().contains(&needle))
        || record
            .assignees
            .iter()
            .any(|a| a.to_lowercase().contains(&needle))
        || record
            .labels
            .iter()
            .any(|l| l.to_lowercase().contains(&needle))
}

async fn save_issue(
    conn: &mut SqliteConnection,
    account_id: &str,
    input: &IssueInput,
    automatic: bool,
) -> Result<()> {
    input.validate()?;
    let included: Option<bool> = sqlx::query_scalar(
        "SELECT included FROM visible_repo_scope WHERE account_id = ?1 AND repo_id = ?2",
    )
    .bind(account_id)
    .bind(&input.repo.id)
    .fetch_optional(&mut *conn)
    .await?;
    if included != Some(true) {
        if !automatic || !input.issue.authored {
            return Ok(());
        }
        if included.is_none() {
            let missing_ineligible: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM repositories WHERE account_id=?1 AND id=?2
                 AND (permission <> 'unknown' OR lower(visibility) <> 'public' OR lower(?3) <> 'public'))",
            ).bind(account_id).bind(&input.repo.id).bind(&input.repo.visibility).fetch_one(&mut *conn).await?;
            if missing_ineligible {
                return Ok(());
            }
            write_repo_placeholder(conn, account_id, &input.repo, Utc::now()).await?;
        }
    }

    let mut core = input.issue.clone();
    let detail = IssueDetail {
        description: std::mem::take(&mut core.description),
        comments: std::mem::take(&mut core.comments),
    };
    // A verified snapshot restores visibility even when only the access changed.
    sqlx::query(
        "UPDATE issues SET hidden = 0 WHERE account_id=?1 AND id=?2 AND hidden=1
                 AND julianday(updated_at) <= julianday(?3)",
    )
    .bind(account_id)
    .bind(&core.id)
    .bind(core.updated_at)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO issues (account_id,repo_id,id,number,state,authored,core_json,detail_json,updated_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
         ON CONFLICT(account_id,id) DO UPDATE SET
           repo_id = excluded.repo_id, number = excluded.number, state = excluded.state,
           authored = excluded.authored, core_json = excluded.core_json, detail_json = excluded.detail_json,
           updated_at = excluded.updated_at, version = issues.version + 1, unread = 1, snoozed_until = NULL
         WHERE julianday(excluded.updated_at) >= julianday(issues.updated_at)
           AND (excluded.core_json <> issues.core_json OR excluded.detail_json <> issues.detail_json
                OR excluded.repo_id <> issues.repo_id)",
    ).bind(account_id).bind(&input.repo.id).bind(&core.id).bind(core.number).bind(&core.state)
     .bind(core.authored).bind(serde_json::to_string(&core)?).bind(serde_json::to_string(&detail)?)
     .bind(core.updated_at).execute(conn).await?;
    Ok(())
}

pub async fn set_issues_complete(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    complete: bool,
) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE accounts SET issues_complete=?3 WHERE id=?1 AND connection_generation=?2",
    )
    .bind(account_id)
    .bind(generation)
    .bind(complete)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn save_issues_guarded(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    items: &[IssueInput],
    removed: &[String],
) -> Result<bool> {
    reconcile_issues_guarded(pool, account_id, generation, items, removed, &[]).await
}

pub(crate) async fn reconcile_issues_guarded(
    pool: &SqlitePool,
    account_id: &str,
    generation: i64,
    items: &[IssueInput],
    removed: &[String],
    hidden: &[String],
) -> Result<bool> {
    let Some(mut tx) = begin_guarded(pool, account_id, generation).await? else {
        return Ok(false);
    };
    let mode: String = sqlx::query_scalar("SELECT repository_mode FROM accounts WHERE id=?1")
        .bind(account_id)
        .fetch_one(&mut *tx)
        .await?;
    if mode == "pending" {
        return Ok(false);
    }
    for id in hidden {
        sqlx::query(
            "UPDATE issues SET hidden=1 WHERE account_id=?1 AND id=?2
                 AND EXISTS (SELECT 1 FROM scoped_issues WHERE account_id=?1 AND id=?2)",
        )
        .bind(account_id)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    for id in removed {
        sqlx::query("DELETE FROM issues WHERE account_id = ?1 AND id = ?2 AND EXISTS (SELECT 1 FROM scoped_issues WHERE account_id=?1 AND id=?2)")
            .bind(account_id)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    for input in items {
        save_issue(&mut tx, account_id, input, mode == "automatic").await?;
    }
    tx.commit().await?;
    Ok(true)
}

pub(crate) async fn scoped_issue_ids(
    pool: &SqlitePool,
    account_id: &str,
    open_only: bool,
) -> Result<Vec<String>> {
    Ok(
        sqlx::query_scalar("SELECT id FROM scoped_issues WHERE account_id=?1 AND (?2 = 0 OR state = 'open') ORDER BY id")
            .bind(account_id)
            .bind(open_only)
            .fetch_all(pool)
            .await?,
    )
}

fn in_bucket(item: &IssueItem, bucket: Option<&str>, counts: &mut IssueCounts) -> bool {
    if item.snoozed_until.is_some() {
        counts.snoozed += 1;
        return bucket == Some("snoozed");
    }
    let unassigned = item.issue.assignees.is_empty();
    counts.attention += usize::from(item.needs_attention);
    counts.assigned += usize::from(item.assigned);
    counts.unassigned += usize::from(unassigned);
    counts.stale += usize::from(item.stale);
    counts.unread += usize::from(item.unread);
    counts.pinned += usize::from(item.pinned);
    match bucket {
        None => true,
        Some("attention") => item.needs_attention,
        Some("unread") => item.unread,
        Some("assigned") => item.assigned,
        Some("unassigned") => unassigned,
        Some("stale") => item.stale,
        Some("pinned") => item.pinned,
        _ => false,
    }
}

pub async fn list_issues(
    pool: &SqlitePool,
    account_id: &str,
    q: &IssueQuery,
    now: DateTime<Utc>,
) -> Result<IssuePage> {
    q.validate()?;
    let mut tx = pool.begin().await?;
    let complete = sqlx::query_scalar("SELECT issues_complete FROM accounts WHERE id=?1")
        .bind(account_id)
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or(false);
    let rows = sqlx::query(
        "SELECT core_json, NULL AS detail_json, repo_id, full_name, maintainer,
        login, version, unread, pinned, snoozed_until FROM visible_issues WHERE account_id=?1",
    )
    .bind(account_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let mut counts = IssueCounts::default();
    let mut repos = BTreeSet::new();
    let mut labels = BTreeSet::new();
    let mut maintainer_open = 0usize;
    let mut mine_open = 0usize;
    let mut visible = Vec::with_capacity(rows.len());

    for row in &rows {
        let item = row_to_item(row, now)?;
        maintainer_open += usize::from(item.maintainer && item.issue.is_open());
        mine_open += usize::from(item.issue.authored && item.issue.is_open());
        let in_queue = if q.view.as_deref() == Some("mine") {
            item.issue.authored
        } else {
            item.maintainer
        };
        if !in_queue {
            continue;
        }
        repos.insert(item.repo_full_name.clone());
        labels.extend(item.issue.labels.iter().cloned());
        if q.repo.as_ref().is_some_and(|r| r != &item.repo_full_name)
            || q.label
                .as_ref()
                .is_some_and(|label| !item.issue.labels.contains(label))
            || q.q
                .as_deref()
                .is_some_and(|needle| !matches_search(&item, needle))
        {
            continue;
        }
        counts.open += usize::from(item.issue.is_open());
        counts.closed += usize::from(!item.issue.is_open());
        let state = q.state.as_deref().unwrap_or("open");
        if (state == "all" || state == item.issue.state)
            && in_bucket(&item, q.bucket.as_deref(), &mut counts)
        {
            visible.push(item);
        }
    }
    visible.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.issue.updated_at.cmp(&a.issue.updated_at))
            .then_with(|| a.issue.id.cmp(&b.issue.id))
    });
    let total = visible.len();
    let limit = q
        .limit
        .unwrap_or(DEFAULT_LIMIT)
        .clamp(1, MAX_ISSUE_PAGE_LIMIT);
    let start = q.cursor.unwrap_or(0).min(total);
    let end = start.saturating_add(limit).min(total);
    let next_cursor = (end < total).then_some(end);
    let items = visible.drain(start..end).collect();
    Ok(IssuePage {
        complete,
        items,
        next_cursor,
        total,
        repos: repos.into_iter().collect(),
        labels: labels.into_iter().collect(),
        counts,
        maintainer_open,
        mine_open,
    })
}

async fn linked_prs(
    conn: &mut SqliteConnection,
    account_id: &str,
    issue_repo: &str,
    issue_number: i64,
) -> Result<Vec<IssuePull>> {
    Ok(sqlx::query_as::<_, IssuePull>(
        "SELECT p.id AS id,
                r.full_name AS repo,
                p.number AS number,
                p.title AS title,
                p.state AS state,
                CASE WHEN MAX(x.role = 'maintainer') = 1 THEN 'maintainer' ELSE 'mine' END AS view
         FROM issue_refs ir
         JOIN pull_requests p
           ON p.account_id = ir.account_id
          AND p.id = ir.pr_id
         JOIN repositories r
           ON r.account_id = p.account_id
          AND r.id = p.base_repo_id
         JOIN visible_repo_scope s
           ON s.account_id = p.account_id
          AND s.repo_id = r.id
         JOIN pr_roles x
           ON x.account_id = p.account_id
          AND x.pr_id = p.id
         WHERE ir.account_id = ?1
           AND ir.issue_repo = ?2
           AND ir.issue_number = ?3
           AND ir.visible = 1
           AND (
                 (s.included AND x.role = 'maintainer')
                 OR (s.allow_authored = 1 AND x.role = 'authored')
               )
         GROUP BY p.id ORDER BY p.updated_at DESC, p.id",
    )
    .bind(account_id)
    .bind(issue_repo)
    .bind(issue_number)
    .fetch_all(conn)
    .await?)
}

pub async fn issue_detail(
    pool: &SqlitePool,
    account_id: &str,
    id: &str,
    now: DateTime<Utc>,
) -> Result<Option<IssueItem>> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query("SELECT * FROM visible_issues WHERE account_id=?1 AND id=?2")
        .bind(account_id)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let mut item = row_to_item(&row, now)?;
    item.linked_prs =
        linked_prs(&mut tx, account_id, &item.repo_full_name, item.issue.number).await?;
    tx.commit().await?;
    Ok(Some(item))
}

pub async fn act_on_issue(
    pool: &SqlitePool,
    account_id: &str,
    id: &str,
    action: &IssueAction,
    now: DateTime<Utc>,
) -> Result<bool> {
    action.validate()?;
    let until = match action.action.as_str() {
        "day" => Some(now + Duration::days(1)),
        "week" => Some(now + Duration::days(7)),
        _ => None,
    };
    let result = sqlx::query(
        "UPDATE issues SET
            unread = CASE WHEN ?4 = 'seen' THEN 0 ELSE unread END,
            pinned = CASE ?4 WHEN 'pin' THEN 1 WHEN 'unpin' THEN 0 ELSE pinned END,
            snoozed_until = CASE WHEN ?4 IN ('day','week','unsnooze') THEN ?5 ELSE snoozed_until END,
            version = version + 1
         WHERE account_id=?1 AND id=?2 AND version=?3
           AND EXISTS (SELECT 1 FROM visible_issues WHERE account_id=?1 AND id=?2)"
    ).bind(account_id).bind(id).bind(action.version).bind(&action.action).bind(until).execute(pool).await?;
    Ok(result.rows_affected() == 1)
}
