//! `pr-horizon` command line entry point.

#![forbid(unsafe_code)]

use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::Utc;
use clap::{Args, Parser, Subcommand};
use pr_horizon::auth::{EncryptedBlob, LocalPasswordVerifier, MasterKey, hash_password_argon2id};
use pr_horizon::github::{GitHubAppConfig, GitHubClient, GitHubConfig, GitHubError, OAuthTokenSet};
use pr_horizon::github_spike::{ArtifactTarget, AuthToken, SpikeConfig, probe_github};
use pr_horizon::http_api::{
    AppState, P1Services, SyncState, build_router, build_router_with_services, ensure_account,
    store_github_connection,
};
use pr_horizon::sync::SyncCoordinator;
use pr_horizon::telemetry::{AppMetrics, init_tracing};
use pr_horizon::{assets, demo, query, storage};
use secrecy::SecretString;
use subtle::ConstantTimeEq;
use tempfile::TempDir;
use tokio::sync::{Mutex, broadcast, watch};
use tower::ServiceExt;
use zeroize::Zeroizing;

const P95_BUDGET_MS: f64 = 150.0;
/// Time open connections get to drain; event streams never finish on their own.
const HTTP_DRAIN_GRACE: Duration = Duration::from_secs(5);
/// Time the sync worker gets to commit an in-flight token rotation.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(25);
const DEFAULT_SYNC_INTERVAL_SECS: u64 = 300;
const MAX_STDIN_PASSWORD_BYTES: u64 = 4096;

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
    /// Read a password from stdin and print its Argon2id hash
    HashPassword,
    /// Print a new random 32-byte master key (base64)
    GenerateMasterKey,
    /// Read-only JSON queries for agents and scripts
    Query(query::QueryArgs),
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

/// Settings read straight from the environment so that they never appear in `--help`.
struct P1Config {
    master_key: Option<MasterKey>,
    password_verifier: Option<LocalPasswordVerifier>,
    github_app: Option<GitHubAppConfig>,
    bootstrap_token: Option<Zeroizing<String>>,
    cookie_secure: bool,
    public_origin: Option<String>,
    sync_interval: Duration,
    github: GitHubConfig,
    artifacts_enabled: bool,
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
        Some(Command::HashPassword) => hash_password(),
        Some(Command::GenerateMasterKey) => generate_master_key(),
        Some(Command::Query(args)) => query::run_query(args).await,
    }
}

fn hash_password() -> Result<()> {
    let mut input = Zeroizing::new(String::with_capacity(4096));
    std::io::stdin()
        .lock()
        .take(MAX_STDIN_PASSWORD_BYTES)
        .read_to_string(&mut input)
        .context("failed to read the password from stdin")?;
    let password = input
        .strip_suffix("\r\n")
        .or_else(|| input.strip_suffix('\n'))
        .unwrap_or(input.as_str());
    println!("{}", hash_password_argon2id(password)?);
    Ok(())
}

fn generate_master_key() -> Result<()> {
    let key = Zeroizing::new(MasterKey::generate_base64()?);
    println!("{}", key.as_str());
    Ok(())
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

/// True for `localhost` and loopback IP literals. `reqwest` does not re-export `url::Host`,
/// so the normalized host text is inspected instead.
fn origin_is_loopback(origin: &str) -> bool {
    reqwest::Url::parse(origin).is_ok_and(|url| {
        url.host_str().is_some_and(|host| {
            let literal = host.trim_start_matches('[').trim_end_matches(']');
            host.eq_ignore_ascii_case("localhost")
                || literal.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
        })
    })
}

/// Reachable from elsewhere: bound beyond loopback, or published under a non-loopback origin.
fn is_exposed(addr: SocketAddr, public_origin: Option<&str>) -> bool {
    !addr.ip().is_loopback() || public_origin.is_some_and(|origin| !origin_is_loopback(origin))
}

#[allow(clippy::fn_params_excessive_bools)]
fn check_bind(
    addr: SocketAddr,
    exposed: bool,
    has_local_auth: bool,
    demo: bool,
    allow: bool,
) -> Result<()> {
    if !exposed || has_local_auth || (demo && allow) {
        return Ok(());
    }
    bail!(
        "refusing to listen on {addr} without authentication: it is a non-loopback address or \
         has a non-loopback public origin. Set PR_HORIZON_LOCAL_PASSWORD_HASH (see \
         `pr-horizon hash-password`), or bind to 127.0.0.1 without a public origin. \
         Synthetic data may be exposed with --demo --allow-non-loopback."
    )
}

/// Empty counts as unset. The value is never echoed in errors.
fn env_value(name: &str) -> Result<Option<Zeroizing<String>>> {
    match std::env::var(name) {
        Ok(value) if value.is_empty() => Ok(None),
        Ok(value) => Ok(Some(Zeroizing::new(value))),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => bail!("{name} is not valid UTF-8"),
    }
}

fn env_or(name: &str, default: &str) -> Result<String> {
    Ok(env_value(name)?.map_or_else(|| default.to_owned(), |value| value.as_str().to_owned()))
}

fn load_github_app() -> Result<Option<GitHubAppConfig>> {
    let id = env_value("PR_HORIZON_GITHUB_APP_CLIENT_ID")?;
    let secret = env_value("PR_HORIZON_GITHUB_APP_CLIENT_SECRET")?;
    let redirect = env_value("PR_HORIZON_GITHUB_APP_REDIRECT_URL")?;
    match (id, secret, redirect) {
        (None, None, None) => Ok(None),
        (Some(id), Some(secret), Some(redirect)) => Ok(Some(GitHubAppConfig {
            client_id: id.as_str().to_owned(),
            client_secret: SecretString::from(secret.as_str().to_owned()),
            redirect_url: redirect.as_str().to_owned(),
        })),
        _ => bail!(
            "PR_HORIZON_GITHUB_APP_CLIENT_ID, PR_HORIZON_GITHUB_APP_CLIENT_SECRET and \
             PR_HORIZON_GITHUB_APP_REDIRECT_URL must be set together"
        ),
    }
}

/// Validates the public origin and returns it normalized. The value is never echoed.
fn load_public_origin() -> Result<Option<String>> {
    let Some(raw) = env_value("PR_HORIZON_PUBLIC_ORIGIN")? else {
        return Ok(None);
    };
    let url = reqwest::Url::parse(&raw).context("PR_HORIZON_PUBLIC_ORIGIN is not a valid URL")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        bail!("PR_HORIZON_PUBLIC_ORIGIN must be an http or https URL with a host");
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!("PR_HORIZON_PUBLIC_ORIGIN must not contain credentials, a path or a query");
    }
    Ok(Some(url.origin().ascii_serialization()))
}

/// Transport rules for the public origin and the session cookie. Returns the `Secure` flag.
fn validate_transport_policy(
    demo_mode: bool,
    exposed: bool,
    public_origin: Option<&str>,
    cookie_secure_override: Option<bool>,
) -> Result<bool> {
    let live_exposed = !demo_mode && exposed;
    if live_exposed && public_origin.is_some_and(|origin| !origin.starts_with("https://")) {
        bail!("PR_HORIZON_PUBLIC_ORIGIN must use https on a non-loopback address");
    }
    let cookie_secure = cookie_secure_override.unwrap_or(live_exposed);
    if live_exposed && !cookie_secure {
        bail!("PR_HORIZON_COOKIE_SECURE=false is only allowed on a loopback address");
    }
    Ok(cookie_secure)
}

fn load_p1_config(addr: SocketAddr, demo_mode: bool) -> Result<P1Config> {
    let master_key = env_value("PR_HORIZON_MASTER_KEY")?
        .map(|raw| MasterKey::parse(&raw))
        .transpose()
        .context("invalid PR_HORIZON_MASTER_KEY")?;
    // Demo mode never installs a password.
    let password_verifier = if demo_mode {
        None
    } else {
        env_value("PR_HORIZON_LOCAL_PASSWORD_HASH")?
            .map(|raw| LocalPasswordVerifier::parse(&raw))
            .transpose()
            .context("invalid PR_HORIZON_LOCAL_PASSWORD_HASH")?
    };

    let public_origin = load_public_origin()?;
    let exposed = is_exposed(addr, public_origin.as_deref());
    let cookie_secure_override = match env_value("PR_HORIZON_COOKIE_SECURE")?
        .as_ref()
        .map(|value| value.as_str())
    {
        None => None,
        Some("true" | "1") => Some(true),
        Some("false" | "0") => Some(false),
        Some(_) => bail!("PR_HORIZON_COOKIE_SECURE must be 'true' or 'false'"),
    };
    let cookie_secure = validate_transport_policy(
        demo_mode,
        exposed,
        public_origin.as_deref(),
        cookie_secure_override,
    )?;

    let interval_secs = match env_value("PR_HORIZON_SYNC_INTERVAL_SECS")? {
        None => DEFAULT_SYNC_INTERVAL_SECS,
        Some(raw) => raw
            .trim()
            .parse::<u64>()
            .context("PR_HORIZON_SYNC_INTERVAL_SECS must be a whole number")?,
    };

    let artifacts_enabled = match env_value("PR_HORIZON_ARTIFACTS_ENABLED")?
        .as_ref()
        .map(|value| value.as_str())
    {
        None | Some("true" | "1") => true,
        Some("false" | "0") => false,
        Some(_) => bail!("PR_HORIZON_ARTIFACTS_ENABLED must be 'true' or 'false'"),
    };

    Ok(P1Config {
        master_key,
        password_verifier,
        github_app: load_github_app()?,
        bootstrap_token: env_value("PR_HORIZON_GITHUB_TOKEN")?,
        cookie_secure,
        public_origin,
        sync_interval: Duration::from_secs(interval_secs.clamp(60, 86_400)),
        github: GitHubConfig {
            api_base_url: env_or("PR_HORIZON_GITHUB_API_URL", "https://api.github.com")?,
            oauth_base_url: env_or("PR_HORIZON_GITHUB_OAUTH_URL", "https://github.com")?,
        },
        artifacts_enabled,
    })
}

/// Stores the bootstrap token, or rotates a stored PAT that differs from it. Other kinds of
/// credentials are never overwritten, and an explicit disconnect keeps the token from
/// being applied again.
async fn bootstrap_pat(
    pool: &sqlx::SqlitePool,
    account_id: &str,
    client: &GitHubClient,
    master_key: Option<&MasterKey>,
    token: Option<Zeroizing<String>>,
) -> Result<()> {
    let Some(token) = token else {
        return Ok(());
    };
    let master_key = master_key.context(
        "PR_HORIZON_GITHUB_TOKEN is set but PR_HORIZON_MASTER_KEY is missing; the master key is \
         required to store credentials encrypted (see `pr-horizon generate-master-key`)",
    )?;
    if storage::is_bootstrap_suppressed(pool, account_id).await? {
        return Ok(());
    }
    let rotating = match storage::load_encrypted_credentials(pool, account_id).await? {
        None => false,
        Some(record) if record.auth_mode == "pat" => {
            let blob = EncryptedBlob {
                nonce_b64: record.nonce_b64.clone(),
                ciphertext_b64: record.ciphertext_b64.clone(),
            };
            let Ok(stored) = master_key.decrypt_credentials(account_id, &record.auth_mode, &blob)
            else {
                tracing::warn!("stored credentials cannot be decrypted; they were left unchanged");
                return Ok(());
            };
            if bool::from(stored.access_token.as_bytes().ct_eq(token.as_bytes())) {
                return Ok(());
            }
            true
        }
        Some(_) => return Ok(()),
    };
    match client.fetch_viewer(&token).await {
        Ok((viewer, budget)) => {
            let tokens = OAuthTokenSet {
                access_token: token,
                refresh_token: None,
                access_expires_at: None,
                refresh_expires_at: None,
            };
            store_github_connection(
                pool, account_id, master_key, "pat", &viewer, &tokens, &budget, false,
            )
            .await
        }
        // A stale environment token must not stop a server that already has a connection.
        Err(GitHubError::Unauthorized | GitHubError::Forbidden | GitHubError::GraphqlForbidden)
            if rotating =>
        {
            tracing::warn!("GitHub rejected PR_HORIZON_GITHUB_TOKEN; keeping the stored token");
            Ok(())
        }
        Err(
            error @ (GitHubError::Unauthorized
            | GitHubError::Forbidden
            | GitHubError::GraphqlForbidden),
        ) => Err(anyhow::Error::new(error).context("GitHub rejected PR_HORIZON_GITHUB_TOKEN")),
        Err(_) => {
            tracing::warn!("could not verify the bootstrap token; it was not stored");
            Ok(())
        }
    }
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

async fn live_services(state: &AppState, config: P1Config) -> Result<P1Services> {
    ensure_account(&state.pool, &state.account_id).await?;
    if config.master_key.is_none() {
        tracing::warn!("PR_HORIZON_MASTER_KEY is not set; GitHub cannot be connected");
    }
    let client = GitHubClient::new(config.github).context("failed to build the GitHub client")?;
    bootstrap_pat(
        &state.pool,
        &state.account_id,
        &client,
        config.master_key.as_ref(),
        config.bootstrap_token,
    )
    .await?;
    let coordinator = SyncCoordinator::new(
        state.pool.clone(),
        state.account_id.clone(),
        client.clone(),
        config.master_key.clone(),
        config.github_app.clone(),
        Arc::clone(&state.metrics),
        state.event_tx.clone(),
        config.sync_interval,
        config.artifacts_enabled,
    );
    Ok(P1Services {
        password_verifier: config.password_verifier,
        master_key: config.master_key,
        github_app: config.github_app,
        github_client: Some(client),
        sync: Some(coordinator),
        cookie_secure: config.cookie_secure,
        public_origin: config.public_origin,
        ..P1Services::default()
    })
}

async fn serve(args: ServeArgs) -> Result<()> {
    init_tracing(&args.log_format)?;
    let addr: SocketAddr = args
        .bind
        .parse()
        .context("--bind must be an IP address and port")?;
    let config = load_p1_config(addr, args.demo)?;
    let has_local_auth = config.password_verifier.is_some();
    let exposed = is_exposed(addr, config.public_origin.as_deref());
    check_bind(
        addr,
        exposed,
        has_local_auth,
        args.demo,
        args.allow_non_loopback,
    )?;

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
    let services = if args.demo {
        P1Services {
            cookie_secure: config.cookie_secure,
            public_origin: config.public_origin,
            ..P1Services::default()
        }
    } else {
        live_services(&state, config).await?
    };

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .context("failed to bind the listener")?;
    let (stop_tx, _) = watch::channel(false);
    let worker = services
        .sync
        .as_ref()
        .map(|sync| sync.spawn(stop_tx.subscribe()));
    let router = build_router_with_services(state, services);
    tracing::info!(demo = args.demo, "server listening on {addr}");
    let served = serve_until_signal(listener, router, &stop_tx).await;

    stop_tx.send_replace(true);
    if let Some(mut worker) = worker
        && tokio::time::timeout(SHUTDOWN_GRACE, &mut worker)
            .await
            .is_err()
    {
        worker.abort();
        // A cancelled task is the expected outcome here.
        let _ = worker.await;
    }
    pool.close().await;
    served
}

/// Graceful shutdown with a deadline, because open event streams never finish.
async fn serve_until_signal(
    listener: tokio::net::TcpListener,
    router: Router,
    stop_tx: &watch::Sender<bool>,
) -> Result<()> {
    let mut stop_rx = stop_tx.subscribe();
    let mut deadline_rx = stop_tx.subscribe();
    let signal_tx = stop_tx.clone();
    tokio::spawn(async move {
        shutdown_signal().await;
        signal_tx.send_replace(true);
    });
    let server = axum::serve(listener, router).with_graceful_shutdown(async move {
        let _ = stop_rx.wait_for(|stop| *stop).await;
    });
    tokio::select! {
        result = async { server.await } => result.context("server failed"),
        () = async {
            let _ = deadline_rx.wait_for(|stop| *stop).await;
            tokio::time::sleep(HTTP_DRAIN_GRACE).await;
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
        .header(header::HOST, "127.0.0.1")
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

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use super::{check_bind, is_exposed, origin_is_loopback, validate_transport_policy};

    #[test]
    fn loopback_origins_are_recognized() {
        for origin in [
            "http://localhost:3000",
            "http://127.0.0.1:8787",
            "https://[::1]:8443",
        ] {
            assert!(origin_is_loopback(origin), "{origin}");
        }
        for origin in ["https://pr.example.com", "https://localhost.example.com"] {
            assert!(!origin_is_loopback(origin), "{origin}");
        }
    }

    #[test]
    fn exposure_considers_bind_address_and_public_origin() {
        let loopback = SocketAddr::from(([127, 0, 0, 1], 8787));
        let wildcard = SocketAddr::from(([0, 0, 0, 0], 8787));
        assert!(!is_exposed(loopback, None));
        assert!(!is_exposed(loopback, Some("http://localhost:3000")));
        assert!(is_exposed(loopback, Some("https://pr.example.com")));
        assert!(is_exposed(wildcard, None));
    }

    #[test]
    fn exposed_bind_requires_auth_or_explicit_demo() {
        let addr = SocketAddr::from(([127, 0, 0, 1], 8787));
        assert!(check_bind(addr, false, false, false, false).is_ok());
        assert!(check_bind(addr, true, false, false, false).is_err());
        assert!(check_bind(addr, true, false, true, false).is_err());
        assert!(check_bind(addr, true, false, false, true).is_err());
        assert!(check_bind(addr, true, true, false, false).is_ok());
        assert!(check_bind(addr, true, false, true, true).is_ok());
    }

    #[test]
    fn live_exposed_transport_requires_https_and_secure_cookie() {
        let https = Some("https://pr.example.com");
        let http = Some("http://pr.example.com");
        assert!(validate_transport_policy(false, true, http, None).is_err());
        assert!(matches!(
            validate_transport_policy(false, true, https, None),
            Ok(true)
        ));
        assert!(validate_transport_policy(false, true, https, Some(false)).is_err());
        assert!(matches!(
            validate_transport_policy(false, false, None, None),
            Ok(false)
        ));
    }
}
