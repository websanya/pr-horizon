//! `pr-horizon` command line entry point.

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::Utc;
use clap::{Args, Parser, Subcommand};
use pr_horizon::github_spike::{ArtifactTarget, AuthToken, SpikeConfig, probe_github};
use pr_horizon::http_api::{AppState, SyncState, build_router};
use pr_horizon::telemetry::{AppMetrics, init_tracing};
use pr_horizon::{assets, demo, storage};
use tempfile::TempDir;
use tokio::sync::{Mutex, broadcast, watch};
use tower::ServiceExt;

const P95_BUDGET_MS: f64 = 150.0;
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

#[derive(Parser)]
#[command(name = "pr-horizon", version, args_conflicts_with_subcommands = true)]
struct Cli {
    /// Check a running server and exit 0 or 1
    #[arg(long)]
    healthcheck: bool,
    #[arg(long, default_value = "http://127.0.0.1:8787/healthz")]
    healthcheck_url: String,
    #[command(subcommand)]
    command: Option<Command>,
    #[command(flatten)]
    serve: ServeArgs,
}

#[derive(Subcommand)]
enum Command {
    /// Run the server (default)
    Serve(ServeArgs),
    /// Measure list latency on synthetic data
    Bench(BenchArgs),
    /// Probe GitHub API contracts (read-only)
    SpikeGithub(SpikeArgs),
}

#[derive(Args)]
struct ServeArgs {
    #[arg(long, env = "PR_HORIZON_BIND", default_value = "127.0.0.1:8787")]
    bind: String,
    #[arg(long, env = "PR_HORIZON_DATABASE_URL", hide_env_values = true)]
    database_url: Option<String>,
    #[arg(long)]
    demo: bool,
    #[arg(long, requires = "demo")]
    demo_scale: Option<usize>,
    #[arg(long)]
    allow_non_loopback: bool,
    #[arg(long, env = "PR_HORIZON_LOG_FORMAT", default_value = "text")]
    log_format: String,
}

#[derive(Args)]
struct BenchArgs {
    #[arg(long, default_value_t = 5000)]
    prs: usize,
    #[arg(long, default_value_t = 100)]
    repos: usize,
    #[arg(long, default_value_t = 100)]
    iterations: usize,
    #[arg(long)]
    database_url: Option<String>,
}

#[derive(Args)]
struct SpikeArgs {
    #[arg(long, default_value = "https://api.github.com")]
    api_url: String,
    #[arg(long, default_value_t = 20)]
    max_repos: usize,
    /// owner/repo#number
    #[arg(long)]
    probe_artifacts: Option<String>,
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<()> {
    if cli.healthcheck {
        return healthcheck(&cli.healthcheck_url).await;
    }
    match cli.command {
        None => serve(cli.serve).await,
        Some(Command::Serve(args)) => serve(args).await,
        Some(Command::Bench(args)) => bench(args).await,
        Some(Command::SpikeGithub(args)) => spike(args).await,
    }
}

async fn healthcheck(url: &str) -> Result<()> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .context("failed to build HTTP client")?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("healthcheck request failed")?;
    if response.status() != reqwest::StatusCode::OK {
        bail!("healthcheck returned status {}", response.status().as_u16());
    }
    Ok(())
}

fn check_bind(addr: SocketAddr, has_local_auth: bool, demo: bool, allow: bool) -> Result<()> {
    if addr.ip().is_loopback() || has_local_auth || (demo && allow) {
        return Ok(());
    }
    bail!(
        "refusing to listen on a non-loopback address without authentication. Real data requires \
         local session authentication (PR_HORIZON_LOCAL_PASSWORD_HASH), which this build does not \
         implement yet; bind to 127.0.0.1. Synthetic data may be exposed with --demo \
         --allow-non-loopback."
    )
}

fn app_state(
    pool: sqlx::SqlitePool,
    account_id: &str,
    demo_mode: bool,
    allow_non_loopback: bool,
    has_local_auth: bool,
) -> AppState {
    let (event_tx, _) = broadcast::channel(64);
    AppState {
        pool,
        account_id: account_id.to_owned(),
        demo_mode,
        allow_non_loopback,
        has_local_auth,
        bound_host: None,
        csp_header: assets::compute_csp_header(),
        metrics: Arc::new(AppMetrics::new()),
        event_tx,
        started_at: Instant::now(),
        sync_state: Arc::new(Mutex::new(SyncState::default())),
    }
}

async fn serve(args: ServeArgs) -> Result<()> {
    init_tracing(&args.log_format)?;
    let addr: SocketAddr = args
        .bind
        .parse()
        .context("--bind must be an IP address and port")?;
    // A configured hash alone must not count until sessions are enforced.
    let has_local_auth = false;
    check_bind(addr, has_local_auth, args.demo, args.allow_non_loopback)?;

    let database_url = args.database_url.unwrap_or_else(|| {
        if args.demo {
            "sqlite::memory:".to_owned()
        } else {
            "sqlite:///data/pr-horizon.db?mode=rwc".to_owned()
        }
    });
    let pool = storage::init_pool(&database_url)
        .await
        .context("failed to open the database")?;
    let account_id = if args.demo { "demo-account" } else { "local" };
    if args.demo {
        demo::seed_demo_data(&pool, account_id, args.demo_scale, Utc::now())
            .await
            .context("failed to seed demo data")?;
    }

    let mut state = app_state(
        pool.clone(),
        account_id,
        args.demo,
        args.allow_non_loopback,
        has_local_auth,
    );
    state.bound_host = Some(addr.to_string());
    let router = build_router(state);
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .context("failed to bind the listener")?;
    tracing::info!(demo = args.demo, "server listening on {addr}");
    serve_until_signal(listener, router).await?;
    pool.close().await;
    Ok(())
}

/// Graceful shutdown with a deadline, because open event streams never finish.
async fn serve_until_signal(listener: tokio::net::TcpListener, router: Router) -> Result<()> {
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let mut deadline_rx = stop_rx.clone();
    tokio::spawn(async move {
        shutdown_signal().await;
        let _ = stop_tx.send(true);
    });
    let server = axum::serve(listener, router).with_graceful_shutdown(async move {
        let _ = stop_rx.wait_for(|stop| *stop).await;
    });
    tokio::select! {
        result = async { server.await } => result.context("server failed"),
        () = async {
            let _ = deadline_rx.wait_for(|stop| *stop).await;
            tokio::time::sleep(SHUTDOWN_GRACE).await;
        } => Ok(()),
    }
}

#[cfg(unix)]
async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    match signal(SignalKind::terminate()) {
        Ok(mut terminate) => {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
        }
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

fn scratch_database_url(dir: &TempDir) -> String {
    format!(
        "sqlite://{}?mode=rwc",
        dir.path().join("bench.db").display()
    )
}

async fn timed_get(router: &Router, uri: &str) -> Result<f64> {
    let request = Request::builder()
        .uri(uri)
        .body(Body::empty())
        .context("invalid bench request")?;
    let started = Instant::now();
    let response = router
        .clone()
        .oneshot(request)
        .await
        .context("bench request failed")?;
    let status = response.status();
    axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .context("failed to read the response")?;
    if status != StatusCode::OK {
        bail!("bench request returned status {}", status.as_u16());
    }
    Ok(started.elapsed().as_secs_f64() * 1000.0)
}

/// Nearest-rank percentile of a sorted, non-empty sample.
fn percentile(sorted: &[f64], percent: usize) -> f64 {
    let rank = (sorted.len() * percent).div_ceil(100).max(1);
    sorted.get(rank - 1).copied().unwrap_or(f64::INFINITY)
}

async fn measure(router: &Router, name: &str, uri: &str, iterations: usize) -> Result<f64> {
    for _ in 0..5 {
        timed_get(router, uri).await?;
    }
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        samples.push(timed_get(router, uri).await?);
    }
    samples.sort_by(f64::total_cmp);
    let p95 = percentile(&samples, 95);
    println!(
        "{name}: p50={:.2}ms p95={p95:.2}ms p99={:.2}ms",
        percentile(&samples, 50),
        percentile(&samples, 99)
    );
    Ok(p95)
}

async fn bench(args: BenchArgs) -> Result<()> {
    if args.iterations == 0 || args.prs == 0 {
        bail!("--prs and --iterations must be positive");
    }
    if args.repos != 100 {
        bail!("the synthetic seeder supports only --repos 100 for scaled data");
    }
    let scratch = match args.database_url {
        Some(_) => None,
        None => Some(
            tempfile::Builder::new()
                .prefix("pr-horizon-bench-")
                .tempdir()
                .context("failed to create the bench directory")?,
        ),
    };
    let database_url = args
        .database_url
        .or_else(|| scratch.as_ref().map(scratch_database_url))
        .context("no database URL")?;
    let pool = storage::init_pool(&database_url)
        .await
        .context("failed to open the database")?;
    demo::seed_demo_data(&pool, "bench-account", Some(args.prs), Utc::now())
        .await
        .context("failed to seed bench data")?;
    let router = build_router(app_state(pool.clone(), "bench-account", true, false, false));

    println!(
        "prs={} repos={} iterations={}",
        args.prs, args.repos, args.iterations
    );
    let p95 = measure(
        &router,
        "list",
        "/api/v1/prs?view=maintainer&limit=100",
        args.iterations,
    )
    .await?;
    measure(
        &router,
        "search",
        "/api/v1/prs?view=maintainer&q=fix&limit=100",
        args.iterations.min(20),
    )
    .await?;
    measure(
        &router,
        "analytics",
        "/api/v1/analytics?days=30",
        args.iterations.min(20),
    )
    .await?;
    pool.close().await;

    if p95 > P95_BUDGET_MS {
        bail!("list p95 {p95:.2}ms exceeds the {P95_BUDGET_MS}ms budget");
    }
    Ok(())
}

async fn spike(args: SpikeArgs) -> Result<()> {
    init_tracing("text")?;
    let token = ["PR_HORIZON_GITHUB_TOKEN", "GITHUB_TOKEN"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
        .context("set PR_HORIZON_GITHUB_TOKEN or GITHUB_TOKEN")?;
    let config = SpikeConfig {
        base_api_url: args.api_url,
        token: AuthToken::new(token),
        max_repos: args.max_repos,
        probe_artifacts: args
            .probe_artifacts
            .as_deref()
            .map(ArtifactTarget::parse)
            .transpose()?,
        metrics: None,
    };
    let report = probe_github(&config).await?;
    let text = serde_json::to_string_pretty(&report).context("failed to encode the report")?;
    println!("{text}");
    Ok(())
}
