//! `pr-horizon query`: read-only JSON access for AI agents and local scripts.
//!
//! File databases are opened read-only: no migrations, no network, no secrets.

#![forbid(unsafe_code)]

use std::io::{ErrorKind, Write as _};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use clap::{Args, Subcommand};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

use crate::domain::{
    AttentionSide, BlockerKind, CheckSummaryState, ChecksResponse, MeResponse, PrDetailResponse,
    PrQueryParams, PrState, RateBudgetView, RoleKind, TimelinePage,
};
use crate::issues::IssueQuery;
use crate::{demo, storage};

const DEFAULT_DATABASE_URL: &str = "sqlite://pr-horizon.db";
/// Must match the ids used by `serve`.
const LIVE_ACCOUNT_ID: &str = "local";
const DEMO_ACCOUNT_ID: &str = "demo-account";

#[derive(Debug, Args)]
pub struct QueryArgs {
    #[arg(long, env = "PR_HORIZON_DATABASE_URL", hide_env_values = true)]
    database_url: Option<String>,
    /// Use in-memory synthetic data; any database URL is ignored
    #[arg(long)]
    demo: bool,
    #[arg(long, requires = "demo")]
    demo_scale: Option<usize>,
    /// Defaults to "local", or "demo-account" with --demo
    #[arg(long)]
    account_id: Option<String>,
    /// Pretty-print the JSON
    #[arg(long, global = true)]
    pretty: bool,
    #[command(subcommand)]
    command: QueryCommand,
}

#[derive(Debug, Subcommand)]
enum QueryCommand {
    /// Account, sync and rate budget summary
    Status,
    /// List pull requests
    Prs(Box<PrsArgs>),
    /// One pull request by internal id or owner/repo#number
    Pr(PrArgs),
    /// List issues
    Issues(IssuesArgs),
    /// One issue by internal id or owner/repo#number
    Issue { reference: String },
    /// Repository scopes
    Scopes,
    /// Queue analytics
    Analytics {
        /// Clamped to 1..=365
        #[arg(long, default_value_t = 30)]
        days: u32,
    },
}

#[derive(Debug, Args)]
struct PrsArgs {
    /// maintainer or mine
    #[arg(long, value_parser = wire::<RoleKind>, default_value = "maintainer")]
    view: RoleKind,
    /// open, closed or merged
    #[arg(long, value_parser = wire::<PrState>)]
    state: Option<PrState>,
    #[arg(long, value_parser = wire::<BlockerKind>)]
    blocker: Option<BlockerKind>,
    #[arg(long, value_parser = wire::<AttentionSide>)]
    attention: Option<AttentionSide>,
    #[arg(long, value_parser = wire::<CheckSummaryState>)]
    ci: Option<CheckSummaryState>,
    #[arg(long)]
    bucket: Option<String>,
    #[arg(long)]
    repo: Option<String>,
    #[arg(long)]
    org: Option<String>,
    #[arg(long)]
    author: Option<String>,
    #[arg(long)]
    q: Option<String>,
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    unread: Option<bool>,
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    pinned: Option<bool>,
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    snoozed: Option<bool>,
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    draft: Option<bool>,
    #[arg(long)]
    sort: Option<String>,
    #[arg(long)]
    page: Option<u32>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=200))]
    limit: Option<u32>,
    #[arg(long)]
    cursor: Option<String>,
}

#[derive(Debug, Args)]
struct PrArgs {
    reference: String,
    /// maintainer or mine; the other view is tried if the PR is not in this one
    #[arg(long, value_parser = wire::<RoleKind>, default_value = "maintainer")]
    view: RoleKind,
    #[arg(long)]
    checks: bool,
    #[arg(long)]
    timeline: bool,
    /// Clamped to 1..=200
    #[arg(long, default_value_t = 50)]
    timeline_limit: u32,
}

#[derive(Debug, Args)]
struct IssuesArgs {
    /// maintainer or mine
    #[arg(long, default_value = "maintainer")]
    view: String,
    /// open, closed or all
    #[arg(long)]
    state: Option<String>,
    #[arg(long)]
    bucket: Option<String>,
    #[arg(long)]
    repo: Option<String>,
    #[arg(long)]
    label: Option<String>,
    #[arg(long)]
    q: Option<String>,
    #[arg(long)]
    limit: Option<usize>,
    #[arg(long)]
    cursor: Option<usize>,
}

#[derive(Serialize)]
struct StatusOutput {
    account: MeResponse,
    repository_mode: Option<String>,
    coverage_complete: bool,
    last_sync_at: Option<DateTime<Utc>>,
    rate_budget: Option<RateBudgetView>,
}

#[derive(Serialize)]
struct PrOutput {
    /// The view the PR was found in.
    view: &'static str,
    detail: PrDetailResponse,
    #[serde(skip_serializing_if = "Option::is_none")]
    checks: Option<ChecksResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeline: Option<TimelinePage>,
}

/// Strict parsing through serde. `from_wire` would silently map typos to a fallback.
fn wire<T: DeserializeOwned>(raw: &str) -> Result<T, String> {
    serde_json::from_value(serde_json::Value::String(raw.to_owned()))
        .map_err(|error| error.to_string())
}

/// Runs one query and writes a single JSON document to stdout.
///
/// # Errors
/// Fails if the database cannot be opened, the object is not found or output fails.
pub async fn run_query(args: QueryArgs) -> Result<()> {
    let account_id = args.account_id.as_deref().unwrap_or(if args.demo {
        DEMO_ACCOUNT_ID
    } else {
        LIVE_ACCOUNT_ID
    });
    let pool = open_query_pool(
        args.database_url.as_deref(),
        args.demo,
        args.demo_scale,
        account_id,
    )
    .await?;
    let result = dispatch(&pool, account_id, &args.command, args.pretty).await;
    pool.close().await;
    let json = result?;

    let mut out = std::io::stdout().lock();
    match writeln!(out, "{json}").and_then(|()| out.flush()) {
        // `pr-horizon query prs | head` is not an error.
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
        other => other.context("failed to write to stdout"),
    }
}

async fn open_query_pool(
    database_url: Option<&str>,
    demo_mode: bool,
    demo_scale: Option<usize>,
    account_id: &str,
) -> Result<SqlitePool> {
    if demo_mode {
        let pool = storage::init_pool("sqlite::memory:")
            .await
            .context("failed to open the demo database")?;
        demo::seed_demo_data(&pool, account_id, demo_scale, Utc::now())
            .await
            .context("failed to seed demo data")?;
        return Ok(pool);
    }

    let path = database_path(database_url.unwrap_or(DEFAULT_DATABASE_URL))?;
    ensure!(
        path.is_file(),
        "database file not found: {}",
        path.display()
    );
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .read_only(true)
        .create_if_missing(false)
        .busy_timeout(Duration::from_millis(5000))
        .pragma("query_only", "ON");
    SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
        .with_context(|| {
            format!(
                "failed to open {} read-only (in WAL mode SQLite needs existing -wal/-shm \
                 files or permission to create them)",
                path.display()
            )
        })
}

/// Extracts the file path. URL parameters such as `mode=rwc` are deliberately ignored.
fn database_path(url: &str) -> Result<PathBuf> {
    let stripped = url
        .strip_prefix("sqlite://")
        .or_else(|| url.strip_prefix("sqlite:"));
    // Also keeps credentials of other database URLs out of "file not found" errors.
    ensure!(
        !stripped.unwrap_or(url).contains("://"),
        "only SQLite database URLs are supported"
    );
    // Only `sqlite:` URLs have parameters and escapes; anything else is a literal path.
    let (path, params) = match stripped {
        Some(rest) => {
            let (path, params) = rest.split_once('?').unwrap_or((rest, ""));
            (percent_decode(path)?, params)
        }
        None => (url.to_owned(), ""),
    };
    ensure!(
        !path.is_empty()
            && path != ":memory:"
            && !path.starts_with("file:")
            && !params.contains("mode=memory"),
        "a database file is required (use --demo for synthetic data)"
    );
    Ok(PathBuf::from(path))
}

fn percent_decode(raw: &str) -> Result<String> {
    const BAD: &str = "invalid percent escape in the database URL";
    let mut parts = raw.split('%');
    let mut out = parts.next().unwrap_or_default().as_bytes().to_vec();
    for part in parts {
        let hex = part
            .get(..2)
            .filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .context(BAD)?;
        out.push(u8::from_str_radix(hex, 16).context(BAD)?);
        out.extend_from_slice(part.as_bytes().get(2..).unwrap_or_default());
    }
    String::from_utf8(out).context(BAD)
}

fn encode<T: Serialize>(value: &T, pretty: bool) -> Result<String> {
    if pretty {
        serde_json::to_string_pretty(value)
    } else {
        serde_json::to_string(value)
    }
    .context("failed to encode JSON")
}

async fn dispatch(
    pool: &SqlitePool,
    account_id: &str,
    command: &QueryCommand,
    pretty: bool,
) -> Result<String> {
    // Fails early so a wrong account id never looks like an empty queue.
    let repository_mode = repository_mode(pool, account_id).await?;

    match command {
        QueryCommand::Status => {
            let account = reads::me(pool, account_id).await?;
            let status = StatusOutput {
                repository_mode,
                coverage_complete: account.coverage_complete,
                last_sync_at: account.last_sync_at,
                rate_budget: reads::rate_budget(pool, account_id).await?,
                account,
            };
            encode(&status, pretty)
        }
        QueryCommand::Prs(args) => {
            let params = PrQueryParams {
                view: Some(args.view),
                state: args.state,
                q: args.q.clone(),
                repo: args.repo.clone(),
                org: args.org.clone(),
                author: args.author.clone(),
                draft: args.draft,
                blocker: args.blocker,
                attention: args.attention,
                ci: args.ci,
                bucket: args.bucket.clone(),
                unread: args.unread,
                pinned: args.pinned,
                snoozed: args.snoozed,
                sort: args.sort.clone(),
                page: args.page,
                limit: args.limit,
                cursor: args.cursor.clone(),
            };
            encode(&reads::prs(pool, account_id, &params).await?, pretty)
        }
        QueryCommand::Pr(args) => encode(&pr_output(pool, account_id, args).await?, pretty),
        QueryCommand::Issues(args) => {
            let query = IssueQuery {
                view: Some(args.view.clone()),
                state: args.state.clone(),
                q: args.q.clone(),
                repo: args.repo.clone(),
                bucket: args.bucket.clone(),
                label: args.label.clone(),
                limit: args.limit,
                cursor: args.cursor,
            };
            query.validate()?;
            encode(&reads::issues(pool, account_id, &query).await?, pretty)
        }
        QueryCommand::Issue { reference } => {
            let id = resolve_issue_id(pool, account_id, reference).await?;
            let issue = reads::issue(pool, account_id, &id)
                .await?
                .with_context(|| format!("issue not found: {reference}"))?;
            encode(&issue, pretty)
        }
        QueryCommand::Scopes => encode(&reads::scopes(pool, account_id).await?, pretty),
        QueryCommand::Analytics { days } => {
            let days = (*days).clamp(1, 365);
            encode(&reads::analytics(pool, account_id, days).await?, pretty)
        }
    }
}

async fn pr_output(pool: &SqlitePool, account_id: &str, args: &PrArgs) -> Result<PrOutput> {
    let id = resolve_pr_id(pool, account_id, &args.reference).await?;
    let other = match args.view {
        RoleKind::Maintainer => RoleKind::Authored,
        RoleKind::Authored => RoleKind::Maintainer,
    };
    let mut view = args.view;
    let mut detail = reads::pr_detail(pool, account_id, &id, view).await?;
    if detail.is_none() {
        view = other;
        detail = reads::pr_detail(pool, account_id, &id, view).await?;
    }
    let detail = detail.with_context(|| {
        format!(
            "pull request is not visible in any view: {}",
            args.reference
        )
    })?;

    let checks = if args.checks {
        Some(reads::checks(pool, account_id, &id).await?)
    } else {
        None
    };
    let timeline = if args.timeline {
        let limit = args.timeline_limit.clamp(1, 200);
        Some(reads::timeline(pool, account_id, &id, limit).await?)
    } else {
        None
    };

    Ok(PrOutput {
        view: match view {
            RoleKind::Maintainer => "maintainer",
            RoleKind::Authored => "mine",
        },
        detail,
        checks,
        timeline,
    })
}

async fn repository_mode(pool: &SqlitePool, account_id: &str) -> Result<Option<String>> {
    sqlx::query_scalar::<_, Option<String>>("SELECT repository_mode FROM accounts WHERE id = ?1")
        .bind(account_id)
        .fetch_optional(pool)
        .await
        .context("failed to read the account (is the database schema current?)")?
        .with_context(|| format!("account '{account_id}' not found (see --account-id)"))
}

/// Splits `owner/repo#number`.
fn parse_slug(reference: &str) -> Option<(&str, i64)> {
    let (repo, number) = reference.rsplit_once('#')?;
    let (owner, name) = repo.split_once('/')?;
    let number = number.parse::<i64>().ok().filter(|n| *n > 0)?;
    (!owner.is_empty() && !name.is_empty() && !name.contains('/')).then_some((repo, number))
}

fn single_match(mut ids: Vec<String>, kind: &str, reference: &str) -> Result<String> {
    if ids.len() > 1 {
        bail!("{kind} reference is ambiguous, use the internal id: {reference}");
    }
    ids.pop()
        .with_context(|| format!("{kind} not found: {reference}"))
}

async fn resolve_pr_id(pool: &SqlitePool, account_id: &str, reference: &str) -> Result<String> {
    let exact = sqlx::query_scalar::<_, String>(
        "SELECT id FROM pull_requests WHERE account_id = ?1 AND id = ?2",
    )
    .bind(account_id)
    .bind(reference)
    .fetch_optional(pool)
    .await?;
    if let Some(id) = exact {
        return Ok(id);
    }
    let (repo, number) =
        parse_slug(reference).with_context(|| format!("pull request not found: {reference}"))?;
    let ids = sqlx::query_scalar::<_, String>(
        "SELECT p.id FROM pull_requests p \
         JOIN repositories r ON r.account_id = p.account_id AND r.id = p.base_repo_id \
         WHERE p.account_id = ?1 AND r.full_name = ?2 COLLATE NOCASE AND p.number = ?3 \
         ORDER BY p.id LIMIT 2",
    )
    .bind(account_id)
    .bind(repo)
    .bind(number)
    .fetch_all(pool)
    .await?;
    single_match(ids, "pull request", reference)
}

async fn resolve_issue_id(pool: &SqlitePool, account_id: &str, reference: &str) -> Result<String> {
    let exact =
        sqlx::query_scalar::<_, String>("SELECT id FROM issues WHERE account_id = ?1 AND id = ?2")
            .bind(account_id)
            .bind(reference)
            .fetch_optional(pool)
            .await?;
    if let Some(id) = exact {
        return Ok(id);
    }
    let (repo, number) =
        parse_slug(reference).with_context(|| format!("issue not found: {reference}"))?;
    let ids = sqlx::query_scalar::<_, String>(
        "SELECT i.id FROM issues i \
         JOIN repositories r ON r.account_id = i.account_id AND r.id = i.repo_id \
         WHERE i.account_id = ?1 AND r.full_name = ?2 COLLATE NOCASE AND i.number = ?3 \
         ORDER BY i.id LIMIT 2",
    )
    .bind(account_id)
    .bind(repo)
    .bind(number)
    .fetch_all(pool)
    .await?;
    single_match(ids, "issue", reference)
}

/// The `storage` reads used by queries, aligned with the exact signatures in `storage.rs`.
/// `storage::init_pool` is called outside this module to build the `--demo` database.
mod reads {
    use anyhow::{Context, Result};
    use chrono::Utc;
    use sqlx::SqlitePool;

    use crate::domain::{
        AnalyticsResponse, ChecksResponse, MeResponse, PrDetailResponse, PrListResponse,
        PrQueryParams, RateBudgetView, RoleKind, ScopeItem, TimelinePage,
    };
    use crate::issues::{IssueItem, IssuePage, IssueQuery};
    use crate::storage;

    pub(super) async fn me(pool: &SqlitePool, account: &str) -> Result<MeResponse> {
        storage::get_me(pool, account)
            .await?
            .with_context(|| format!("account '{account}' not found"))
    }

    pub(super) async fn rate_budget(
        pool: &SqlitePool,
        account: &str,
    ) -> Result<Option<RateBudgetView>> {
        storage::get_rate_budget(pool, account).await
    }

    pub(super) async fn prs(
        pool: &SqlitePool,
        account: &str,
        params: &PrQueryParams,
    ) -> Result<PrListResponse> {
        storage::list_prs(pool, account, params, Utc::now()).await
    }

    pub(super) async fn pr_detail(
        pool: &SqlitePool,
        account: &str,
        id: &str,
        view: RoleKind,
    ) -> Result<Option<PrDetailResponse>> {
        storage::get_pr_detail(pool, account, id, view, Utc::now()).await
    }

    pub(super) async fn checks(
        pool: &SqlitePool,
        account: &str,
        id: &str,
    ) -> Result<ChecksResponse> {
        storage::get_pr_checks(pool, account, id).await
    }

    pub(super) async fn timeline(
        pool: &SqlitePool,
        account: &str,
        id: &str,
        limit: u32,
    ) -> Result<TimelinePage> {
        storage::get_pr_timeline(pool, account, id, None, limit).await
    }

    pub(super) async fn issues(
        pool: &SqlitePool,
        account: &str,
        query: &IssueQuery,
    ) -> Result<IssuePage> {
        storage::list_issues(pool, account, query, Utc::now()).await
    }

    pub(super) async fn issue(
        pool: &SqlitePool,
        account: &str,
        id: &str,
    ) -> Result<Option<IssueItem>> {
        storage::issue_detail(pool, account, id, Utc::now()).await
    }

    pub(super) async fn scopes(pool: &SqlitePool, account: &str) -> Result<Vec<ScopeItem>> {
        storage::list_scopes(pool, account).await
    }

    pub(super) async fn analytics(
        pool: &SqlitePool,
        account: &str,
        days: u32,
    ) -> Result<AnalyticsResponse> {
        storage::get_analytics(pool, account, days, Utc::now()).await
    }
}

#[cfg(test)]
mod tests {
    use anyhow::{Context, Result, ensure};
    use chrono::Utc;
    use clap::Parser;
    use serde_json::Value;
    use sqlx::SqlitePool;

    use super::{DEMO_ACCOUNT_ID, QueryArgs, dispatch, open_query_pool, percent_decode, run_query};
    use crate::{demo, storage};

    #[derive(Parser)]
    struct Harness {
        #[command(flatten)]
        query: QueryArgs,
    }

    fn parse(argv: &[&str]) -> Result<QueryArgs> {
        let argv = std::iter::once("query").chain(argv.iter().copied());
        Ok(Harness::try_parse_from(argv)?.query)
    }

    async fn run(pool: &SqlitePool, argv: &[&str]) -> Result<Value> {
        let parsed = parse(argv)?;
        let json = dispatch(pool, DEMO_ACCOUNT_ID, &parsed.command, false).await?;
        Ok(serde_json::from_str(&json)?)
    }

    fn first_item(list: &Value) -> Result<(String, String)> {
        let item = &list["items"][0];
        let id = item["id"].as_str().context("no id")?;
        let repo = item["repo_full_name"].as_str().context("no repo")?;
        let number = item["number"].as_i64().context("no number")?;
        Ok((id.to_owned(), format!("{repo}#{number}")))
    }

    async fn every_subcommand(pool: &SqlitePool) -> Result<()> {
        let status = run(pool, &["status"]).await?;
        assert_eq!(status["account"]["account_id"], DEMO_ACCOUNT_ID);

        let (id, slug) = first_item(&run(pool, &["prs"]).await?)?;
        let by_id = run(
            pool,
            &[
                "pr",
                &id,
                "--checks",
                "--timeline",
                "--timeline-limit",
                "9999",
            ],
        )
        .await?;
        assert_eq!(by_id["detail"]["pr"]["id"], id.as_str());
        assert!(by_id["checks"].is_object());
        assert!(by_id["timeline"].is_object());
        let by_slug = run(pool, &["pr", &slug, "--view", "mine"]).await?;
        assert_eq!(by_slug["detail"]["pr"]["id"], id.as_str());

        let (id, slug) = first_item(&run(pool, &["issues", "--state", "all"]).await?)?;
        assert_eq!(run(pool, &["issue", &id]).await?["id"], id.as_str());
        assert_eq!(run(pool, &["issue", &slug]).await?["id"], id.as_str());

        assert!(run(pool, &["scopes"]).await?.is_array());
        let analytics = run(pool, &["analytics", "--days", "9999"]).await?;
        assert_eq!(analytics["days"], 365);

        assert!(run(pool, &["pr", "no/such#1"]).await.is_err());
        assert!(run(pool, &["issue", "no-such-id"]).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn missing_file_fails_without_creating_it() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("missing.db");
        let url = format!("sqlite://{}?mode=rwc", path.display());
        let error = run_query(parse(&["--database-url", &url, "status"])?)
            .await
            .err()
            .context("a missing database must fail")?;
        assert!(format!("{error:#}").contains("database file not found"));
        assert!(!path.exists());
        Ok(())
    }

    #[tokio::test]
    async fn demo_serves_every_subcommand() -> Result<()> {
        let pool = open_query_pool(None, true, None, DEMO_ACCOUNT_ID).await?;
        every_subcommand(&pool).await
    }

    /// Any storage read that touches a secret table or writes fails here.
    #[tokio::test]
    async fn read_only_file_db_works_without_secret_tables() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("query.db");
        let writer = storage::init_pool(&format!("sqlite://{}?mode=rwc", path.display())).await?;
        demo::seed_demo_data(&writer, DEMO_ACCOUNT_ID, None, Utc::now()).await?;
        for statement in [
            "DROP TABLE sessions",
            "DROP TABLE encrypted_credentials",
            "DROP TABLE github_app_registrations",
        ] {
            sqlx::query(statement).execute(&writer).await?;
        }
        writer.close().await;

        let url = format!("sqlite://{}", path.display());
        let pool = open_query_pool(Some(&url), false, None, DEMO_ACCOUNT_ID).await?;
        every_subcommand(&pool).await?;
        ensure!(
            sqlx::query("UPDATE accounts SET login = login")
                .execute(&pool)
                .await
                .is_err(),
            "the query pool accepted a write"
        );
        pool.close().await;
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn literal_path_is_not_decoded_or_truncated() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let seed = dir.path().join("seed.db");
        let writer = storage::init_pool(&format!("sqlite://{}?mode=rwc", seed.display())).await?;
        demo::seed_demo_data(&writer, DEMO_ACCOUNT_ID, None, Utc::now()).await?;
        writer.close().await;

        let path = dir.path().join("my%20data?v=1.db");
        std::fs::rename(&seed, &path)?;
        let literal = path.to_str().context("temporary path is not UTF-8")?;
        let pool = open_query_pool(Some(literal), false, None, DEMO_ACCOUNT_ID).await?;
        let status = run(&pool, &["status"]).await?;
        assert_eq!(status["account"]["account_id"], DEMO_ACCOUNT_ID);
        pool.close().await;
        Ok(())
    }

    #[test]
    fn percent_decode_rejects_signed_hex() {
        assert!(percent_decode("%+1").is_err());
    }

    #[test]
    fn typos_in_enum_flags_are_rejected() {
        assert!(parse(&["prs", "--blocker", "ci_faild"]).is_err());
        assert!(parse(&["prs", "--state", "all"]).is_err());
        assert!(parse(&["prs", "--unread", "--draft", "false"]).is_ok());
    }
}
