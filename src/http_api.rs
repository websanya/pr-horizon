//! Local HTTP API. Repository access is read-only. App registration is opt-in.

// Handlers must be async for axum even when they do not await.
#![allow(clippy::unused_async)]

mod manifest;

use crate::sync::schedule;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{MatchedPath, Path, Query, Request, State};
use axum::http::uri::Authority;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, TimeDelta, Utc};
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tokio::sync::{Mutex, broadcast, watch};
use tokio_stream::wrappers::BroadcastStream;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;
use zeroize::Zeroizing;

use crate::auth::{self, MasterKey, StoredCredentials};
use crate::domain::{
    AuthStatusResponse, LoginRequest, PatSetupRequest, PinRequest, PrQueryParams,
    PreferencesPayload, RateBudgetView, RoleKind, SeenRequest, SnoozeRequest, SyncStatusEvent,
    UpdateScopeRequest,
};
use crate::github::{GitHubError, OAuthTokenSet, ViewerProfile};
use crate::telemetry::{AppMetrics, RouteLabel, SyncOutcome};
use crate::{assets, storage};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const BODY_LIMIT: usize = 64 * 1024;
const FALLBACK_CSP: &str = "default-src 'self'; object-src 'none'; frame-ancestors 'none'";
const MAX_PAT_LEN: usize = 512;
const MAX_SAVED_VIEWS_BYTES: usize = 32_768;
/// Marks an account row that has never been linked to a GitHub user.
const UNCONFIGURED_NODE_PREFIX: &str = "unconfigured:";
const CSRF_DOMAIN: &str = "pr-horizon:csrf:v1:";
const LOGIN_PATH: &str = "/api/v1/auth/login";

#[derive(Debug, Default)]
pub struct SyncState {
    pub last_synced_at: Option<DateTime<Utc>>,
    pub runs: u64,
}

#[derive(Clone, Debug)]
pub struct AppState {
    pub pool: SqlitePool,
    pub account_id: String,
    pub demo_mode: bool,
    pub allow_non_loopback: bool,
    pub has_local_auth: bool,
    /// Extra accepted `Host` value (`address:port`) besides the loopback names.
    pub bound_host: Option<String>,
    pub csp_header: String,
    pub metrics: Arc<AppMetrics>,
    pub event_tx: broadcast::Sender<SyncStatusEvent>,
    pub started_at: Instant,
    pub sync_state: Arc<Mutex<SyncState>>,
}

/// Optional live-mode services. The default has everything switched off.
#[derive(Clone, Debug, Default)]
pub struct P1Services {
    pub password_verifier: Option<crate::auth::LocalPasswordVerifier>,
    pub master_key: Option<crate::auth::MasterKey>,
    pub github_app: Option<crate::github::GitHubAppConfig>,
    pub github_client: Option<crate::github::GitHubClient>,
    pub pkce_store: crate::auth::OAuthPkceStore,
    pub manifest_tickets: crate::auth::OAuthPkceStore,
    pub manifest_states: crate::auth::OAuthPkceStore,
    pub sync: Option<crate::sync::SyncCoordinator>,
    pub cookie_secure: bool,
    /// Externally visible origin (`scheme://host[:port]`), e.g. behind a reverse proxy.
    pub public_origin: Option<String>,
}

/// API failure with a generic body. Internal details are never exposed.
#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum ApiError {
    #[error("invalid request")]
    BadRequest,
    #[error("authentication required")]
    Unauthorized,
    #[error("GitHub rejected the credentials")]
    GithubRejected,
    #[error("cross-origin request refused")]
    Forbidden,
    #[error("host not served here")]
    Misdirected,
    #[error("resource not found")]
    NotFound,
    #[error("request conflicts with current state")]
    Conflict,
    #[error("GitHub is not connected")]
    GithubNotConnected,
    #[error("too many attempts")]
    TooManyRequests,
    #[error("internal error")]
    Internal,
    #[error("GitHub request failed")]
    Upstream,
    #[error("not implemented")]
    NotImplemented,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = match self {
            Self::BadRequest => (StatusCode::BAD_REQUEST, "bad_request"),
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            Self::GithubRejected => (StatusCode::UNAUTHORIZED, "github_unauthorized"),
            Self::Forbidden => (StatusCode::FORBIDDEN, "forbidden"),
            Self::Misdirected => (StatusCode::MISDIRECTED_REQUEST, "misdirected_request"),
            Self::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            Self::Conflict => (StatusCode::CONFLICT, "conflict"),
            Self::GithubNotConnected => (StatusCode::CONFLICT, "github_not_connected"),
            Self::TooManyRequests => (StatusCode::TOO_MANY_REQUESTS, "too_many_requests"),
            Self::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
            Self::Upstream => (StatusCode::BAD_GATEWAY, "github_unavailable"),
            Self::NotImplemented => (StatusCode::NOT_IMPLEMENTED, "not_implemented"),
        };
        let body = json!({ "error": code, "message": self.to_string() });
        (status, Json(body)).into_response()
    }
}

fn internal<E>(_error: E) -> ApiError {
    // The error text may carry SQL or private values, so only the fact is logged.
    tracing::error!("internal operation failed");
    ApiError::Internal
}

type Params<T> = Result<Query<T>, QueryRejection>;
type Payload<T> = Result<Json<T>, JsonRejection>;

fn query<T>(params: Params<T>) -> Result<T, ApiError> {
    params.map(|Query(v)| v).map_err(|_| ApiError::BadRequest)
}

fn body<T>(payload: Payload<T>) -> Result<T, ApiError> {
    payload.map(|Json(v)| v).map_err(|_| ApiError::BadRequest)
}

/// Normalized form of the configured public origin.
#[derive(Clone)]
struct PublicOrigin {
    scheme: String,
    host: String,
    port: u16,
}

impl PublicOrigin {
    fn parse(raw: &str) -> Option<Self> {
        let url = reqwest::Url::parse(raw).ok()?;
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        Some(Self {
            scheme: url.scheme().to_owned(),
            host: url.host_str()?.to_ascii_lowercase(),
            port: url.port_or_known_default()?,
        })
    }

    /// True when `host[:port]` names this origin. A missing port means the scheme default.
    fn matches_authority(&self, raw: &str) -> bool {
        if raw.contains('@') {
            return false;
        }
        let Ok(authority) = raw.parse::<Authority>() else {
            return false;
        };
        if !authority.host().eq_ignore_ascii_case(&self.host) {
            return false;
        }
        if let Some(port) = authority.port_u16() {
            port == self.port
        } else {
            // An unparsable port must not count as an absent one.
            let default_port = if self.scheme == "https" { 443 } else { 80 };
            authority.as_str() == authority.host() && self.port == default_port
        }
    }
}

#[derive(Clone)]
struct SecurityPolicy {
    csp: HeaderValue,
    bound_host: Option<String>,
    public_origin: Option<PublicOrigin>,
    /// Synthetic data deliberately exposed beyond loopback.
    any_host: bool,
    /// The browser reaches this server over TLS.
    https: bool,
}

/// Shared between the session guard and the handlers that change who is connected.
#[derive(Clone)]
struct SessionHub {
    /// Bumped on logout and disconnect to close open event streams.
    revoked: Arc<watch::Sender<u64>>,
    /// Serializes login, connect, disconnect and logout.
    connect_lock: Arc<Mutex<()>>,
}

impl SessionHub {
    fn new() -> Self {
        Self {
            revoked: Arc::new(watch::channel(0).0),
            connect_lock: Arc::new(Mutex::new(())),
        }
    }

    fn mark(&self) -> u64 {
        *self.revoked.borrow()
    }

    fn revoke(&self) {
        self.revoked
            .send_modify(|value| *value = value.wrapping_add(1));
    }
}

#[derive(Clone)]
struct SessionPolicy {
    pool: SqlitePool,
    account_id: String,
    cookie_secure: bool,
    required: bool,
    auth_generation: Option<String>,
    hub: SessionHub,
}

#[derive(Clone)]
struct ActiveSession {
    id: String,
    csrf_token: Zeroizing<String>,
    expires_at: DateTime<Utc>,
    /// Revocation counter as it was before this session was looked up.
    revocation_mark: u64,
}

/// Inserted into every request by the session guard.
#[derive(Clone)]
struct SessionContext(Option<ActiveSession>);

impl SessionContext {
    fn id(&self) -> Option<&str> {
        self.0.as_ref().map(|session| session.id.as_str())
    }

    fn csrf_token(&self) -> Option<String> {
        self.0
            .as_ref()
            .map(|session| session.csrf_token.as_str().to_owned())
    }
}

fn local_auth_required(state: &AppState) -> bool {
    state.has_local_auth && !state.demo_mode
}

pub fn build_router(state: AppState) -> Router {
    build_router_with_services(state, P1Services::default())
}

fn routes() -> Router<AppState> {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/metrics", get(metrics_text))
        .route("/events", get(events))
        .route("/api/v1/auth/status", get(auth_status))
        .route(LOGIN_PATH, post(login))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/auth/pat", post(setup_pat))
        .route(manifest::FORGET, post(manifest::forget))
        .route(manifest::START, post(manifest::start))
        .route(manifest::REGISTER, get(manifest::register))
        .route(manifest::CALLBACK, get(manifest::callback))
        .route("/api/v1/auth/github/start", post(github_start))
        .route("/api/v1/auth/github/callback", get(github_callback))
        .route("/api/v1/auth/disconnect", post(disconnect))
        .route("/api/v1/me", get(me))
        .route("/api/v1/scopes", get(scopes))
        .route(
            "/api/v1/scopes/select",
            get(list_selected_scopes).post(select_scopes),
        )
        .route("/api/v1/scopes/{repo_id}", patch(update_scope))
        .route("/api/v1/issues", get(list_issues))
        .route("/api/v1/issues/{id}", get(issue_detail).patch(act_on_issue))
        .route("/api/v1/prs", get(list_prs))
        .route("/api/v1/prs/{id}", get(pr_detail))
        .route("/api/v1/prs/{id}/timeline", get(pr_timeline))
        .route("/api/v1/prs/{id}/checks", get(pr_checks))
        .route("/api/v1/analytics", get(analytics))
        .route("/api/v1/prs/{id}/seen", post(mark_seen))
        .route("/api/v1/prs/{id}/pin", post(set_pin))
        .route("/api/v1/prs/{id}/snooze", post(set_snooze))
        .route(
            "/api/v1/preferences",
            get(get_preferences).patch(patch_preferences),
        )
        .route("/api/v1/sync", post(sync))
        .route(
            "/api/v1/sync/settings",
            get(get_sync_settings).patch(patch_sync_settings),
        )
        .fallback(assets::static_handler)
}

pub fn build_router_with_services(state: AppState, mut services: P1Services) -> Router {
    // Demo data never sits behind a password.
    if state.demo_mode {
        services.password_verifier = None;
    }
    let policy = SecurityPolicy {
        csp: HeaderValue::from_str(&state.csp_header)
            .unwrap_or_else(|_| HeaderValue::from_static(FALLBACK_CSP)),
        bound_host: state.bound_host.clone(),
        public_origin: services
            .public_origin
            .as_deref()
            .and_then(PublicOrigin::parse),
        any_host: state.demo_mode && state.allow_non_loopback,
        https: services.cookie_secure,
    };
    let hub = SessionHub::new();
    let sessions = SessionPolicy {
        pool: state.pool.clone(),
        account_id: state.account_id.clone(),
        cookie_secure: services.cookie_secure,
        required: local_auth_required(&state),
        auth_generation: services
            .password_verifier
            .as_ref()
            .map(|verifier| verifier.auth_generation().to_owned()),
        hub: hub.clone(),
    };
    let metrics = Arc::clone(&state.metrics);

    routes()
        .with_state(state)
        // Layers run from the last one added to the first.
        .layer(middleware::from_fn_with_state(sessions, session_guard))
        .layer(Extension(services))
        .layer(Extension(hub))
        .layer(RequestBodyLimitLayer::new(BODY_LIMIT))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .layer(
            TraceLayer::new_for_http().make_span_with(|request: &Request<Body>| {
                // Never the URI: it carries IDs, search text and OAuth codes.
                tracing::info_span!(
                    "http_request",
                    method = %request.method(),
                    route = route_label(request).as_str()
                )
            }),
        )
        .layer(middleware::from_fn_with_state(metrics, track_metrics))
        .layer(middleware::from_fn_with_state(policy, security_headers))
}

fn route_label<B>(request: &axum::http::Request<B>) -> RouteLabel {
    match request
        .extensions()
        .get::<MatchedPath>()
        .map(MatchedPath::as_str)
    {
        Some("/api/v1/issues") => RouteLabel::IssuesList,
        Some("/api/v1/issues/{id}") => RouteLabel::IssueDetail,
        Some("/api/v1/prs") => RouteLabel::PrsList,
        Some("/api/v1/prs/{id}") => RouteLabel::PrDetail,
        Some("/api/v1/prs/{id}/timeline") => RouteLabel::PrTimeline,
        Some("/api/v1/prs/{id}/checks") => RouteLabel::PrChecks,
        Some("/api/v1/analytics") => RouteLabel::Analytics,
        Some("/api/v1/scopes" | "/api/v1/scopes/select" | "/api/v1/scopes/{repo_id}") => {
            RouteLabel::Scopes
        }
        Some("/api/v1/me") => RouteLabel::Me,
        Some("/api/v1/sync" | "/api/v1/sync/settings") => RouteLabel::Sync,
        Some("/api/v1/preferences") => RouteLabel::Preferences,
        Some(path) if path.starts_with("/api/v1/auth/") => RouteLabel::Auth,
        _ => RouteLabel::Other,
    }
}

async fn track_metrics(
    State(metrics): State<Arc<AppMetrics>>,
    request: Request,
    next: Next,
) -> Response {
    let route = route_label(&request);
    let started = Instant::now();
    let response = next.run(request).await;
    metrics.record_http(route, response.status().as_u16(), started.elapsed());
    response
}

fn is_private_path(path: &str) -> bool {
    let first = path.trim_start_matches('/').split('/').next();
    matches!(
        first,
        Some("api" | "auth" | "events" | "metrics" | "healthz" | "readyz")
    )
}

/// Routes that need a session and an explicit host.
fn is_guarded_path(path: &str) -> bool {
    path.starts_with("/api/") || path == "/events" || path == "/metrics"
}

/// Loopback names with any port, exactly the bound address, or the public origin's host.
fn host_allowed(host: &str, bound_host: Option<&str>, public: Option<&PublicOrigin>) -> bool {
    if host == "::1"
        || bound_host.is_some_and(|b| host.eq_ignore_ascii_case(b))
        || public.is_some_and(|origin| origin.matches_authority(host))
    {
        return true;
    }
    !host.contains('@')
        && host.parse::<Authority>().is_ok_and(|authority| {
            let name = authority.host();
            name == "127.0.0.1" || name == "[::1]" || name.eq_ignore_ascii_case("localhost")
        })
}

/// True when the request names a host outside the allowlist (DNS rebinding), or a
/// guarded route names no host at all.
fn foreign_host(request: &Request, policy: &SecurityPolicy) -> bool {
    if policy.any_host {
        return false;
    }
    let bound = policy.bound_host.as_deref();
    let public = policy.public_origin.as_ref();
    let has_browser_headers = request.headers().contains_key(header::ORIGIN)
        || request
            .headers()
            .keys()
            .any(|k| k.as_str().starts_with("sec-fetch-"));
    let missing = is_guarded_path(request.uri().path())
        && has_browser_headers
        && !request.headers().contains_key(header::HOST)
        && request.uri().authority().is_none();
    let bad_header = request
        .headers()
        .get_all(header::HOST)
        .iter()
        .any(|v| !v.to_str().is_ok_and(|h| host_allowed(h, bound, public)));
    let bad_target = request
        .uri()
        .authority()
        .is_some_and(|a| !host_allowed(a.as_str(), bound, public));
    missing || bad_header || bad_target
}

/// Lower-cased host and effective port.
fn host_and_port(raw: &str, default_port: u16) -> Option<(String, u16)> {
    if raw.contains('@') {
        return None;
    }
    let authority = raw.parse::<Authority>().ok()?;
    Some((
        authority.host().to_ascii_lowercase(),
        authority.port_u16().unwrap_or(default_port),
    ))
}

/// True when an `Origin` header is present and is neither the public origin nor equal to
/// the requested scheme, host and port.
fn foreign_origin(request: &Request, policy: &SecurityPolicy) -> bool {
    let Some(origin) = request.headers().get(header::ORIGIN) else {
        return false;
    };
    let Some((origin_scheme, origin_authority)) =
        origin.to_str().ok().and_then(|v| v.split_once("://"))
    else {
        return true;
    };
    // A reverse proxy may rewrite `Host`, so this match does not depend on it.
    if policy.public_origin.as_ref().is_some_and(|public| {
        origin_scheme.eq_ignore_ascii_case(&public.scheme)
            && public.matches_authority(origin_authority)
    }) {
        return false;
    }
    let scheme = request
        .uri()
        .scheme_str()
        .unwrap_or(if policy.https { "https" } else { "http" });
    let default_port = if scheme == "https" { 443 } else { 80 };
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .or_else(|| request.uri().authority().map(Authority::as_str));
    let Some(host) = host else {
        return true;
    };
    if !origin_scheme.eq_ignore_ascii_case(scheme) {
        return true;
    }
    let requested = host_and_port(host, default_port);
    // The public origin is deliberately absent here: it was only acceptable exactly.
    requested.is_none()
        || requested != host_and_port(origin_authority, default_port)
        || (!policy.any_host && !host_allowed(origin_authority, policy.bound_host.as_deref(), None))
}

fn is_safe_method(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

async fn security_headers(
    State(policy): State<SecurityPolicy>,
    request: Request,
    next: Next,
) -> Response {
    let private = is_private_path(request.uri().path());
    let handoff = request.uri().path() == manifest::REGISTER;
    let safe_method = is_safe_method(request.method());
    let cross_site = request
        .headers()
        .get("sec-fetch-site")
        .is_some_and(|v| v != "same-origin" && v != "none")
        || foreign_origin(&request, &policy);

    let mut response = if foreign_host(&request, &policy) {
        ApiError::Misdirected.into_response()
    } else if cross_site && !safe_method {
        ApiError::Forbidden.into_response()
    } else {
        next.run(request).await
    };

    let headers = response.headers_mut();
    for (name, value) in [
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("x-frame-options", "DENY"),
    ] {
        headers.insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    if !handoff || !headers.contains_key(header::CONTENT_SECURITY_POLICY) {
        headers.insert(header::CONTENT_SECURITY_POLICY, policy.csp);
    }
    if private {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

/// The single session cookie across all `Cookie` headers. Duplicates are refused.
fn session_token(headers: &HeaderMap, secure: bool) -> Result<Option<Zeroizing<String>>, ApiError> {
    let mut found = None;
    for value in &headers.get_all(header::COOKIE) {
        let Ok(value) = value.to_str() else {
            continue;
        };
        let Ok(cookie) = auth::extract_session_cookie_strict(Some(value), secure) else {
            return Err(ApiError::BadRequest);
        };
        if let Some(cookie) = cookie
            && found.replace(Zeroizing::new(cookie)).is_some()
        {
            return Err(ApiError::BadRequest);
        }
    }
    Ok(found)
}

/// Derived from the `HttpOnly` session secret, so it can be re-issued without storing it.
fn derive_csrf(session_token: &str) -> Zeroizing<String> {
    let input = Zeroizing::new(format!("{CSRF_DOMAIN}{session_token}"));
    Zeroizing::new(auth::sha256_b64url(input.as_bytes()))
}

async fn session_guard(
    State(policy): State<SessionPolicy>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    let guarded = is_guarded_path(path);
    let exempt = matches!(
        path,
        "/api/v1/auth/status" | LOGIN_PATH | "/api/v1/auth/github/callback"
    );
    let is_login = path == LOGIN_PATH;
    let token = if guarded {
        match session_token(request.headers(), policy.cookie_secure) {
            Ok(token) => token,
            Err(error) => return error.into_response(),
        }
    } else {
        None
    };

    let revocation_mark = policy.hub.mark();
    let mut session = None;
    let mut csrf_hash = None;
    if let Some(token) = token {
        let found = storage::find_session_by_token_hash(
            &policy.pool,
            &policy.account_id,
            &auth::sha256_b64url(token.as_bytes()),
            policy.auth_generation.as_deref(),
            Utc::now(),
        )
        .await;
        match found {
            Ok(Some(record)) => {
                csrf_hash = Some(record.csrf_hash);
                session = Some(ActiveSession {
                    id: record.id,
                    csrf_token: derive_csrf(&token),
                    expires_at: record.expires_at,
                    revocation_mark,
                });
            }
            Ok(None) => {}
            Err(error) => return internal(error).into_response(),
        }
    }

    if policy.required && guarded && !exempt && session.is_none() {
        if path == manifest::CALLBACK || path == manifest::REGISTER {
            return found("/?auth_error=session_required");
        }
        return ApiError::Unauthorized.into_response();
    }
    if let Some(expected) = csrf_hash
        && !is_login
        && !is_safe_method(request.method())
    {
        let valid = request
            .headers()
            .get(auth::CSRF_HEADER_NAME)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| auth::verify_hash_ct(&expected, value));
        if !valid {
            return ApiError::Forbidden.into_response();
        }
    }
    request.extensions_mut().insert(SessionContext(session));
    next.run(request).await
}

/// Creates the local account row if it is missing, without touching an existing one.
///
/// # Errors
/// Fails when the database cannot be written.
pub async fn ensure_account(pool: &SqlitePool, account_id: &str) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO accounts (id, github_node_id, login, name, avatar_url, auth_mode, created_at)
         VALUES (?1, ?2, 'local', NULL, NULL, 'unconfigured', ?3)
         ON CONFLICT(id) DO NOTHING",
    )
    .bind(account_id)
    .bind(format!("{UNCONFIGURED_NODE_PREFIX}{account_id}"))
    .bind(Utc::now())
    .execute(pool)
    .await?;
    Ok(())
}

/// Encrypts and stores a verified GitHub connection in one transaction. Data belonging
/// to a previously connected, different GitHub user is purged with it.
/// `bootstrap_suppressed` keeps `PR_HORIZON_GITHUB_TOKEN` from being applied on restart.
///
/// # Errors
/// Fails when encryption or a database write fails.
#[allow(clippy::too_many_arguments)]
pub async fn store_github_connection(
    pool: &SqlitePool,
    account_id: &str,
    master_key: &MasterKey,
    auth_mode: &str,
    viewer: &ViewerProfile,
    tokens: &OAuthTokenSet,
    budget: &RateBudgetView,
    bootstrap_suppressed: bool,
) -> anyhow::Result<()> {
    let credentials = StoredCredentials {
        access_token: tokens.access_token.as_str().to_owned(),
        refresh_token: tokens
            .refresh_token
            .as_ref()
            .map(|token| token.as_str().to_owned()),
    };
    let blob = master_key.encrypt_credentials(account_id, auth_mode, &credentials)?;
    let now = Utc::now();
    let record = storage::EncryptedCredentialRecord {
        auth_mode: auth_mode.to_owned(),
        nonce_b64: blob.nonce_b64,
        ciphertext_b64: blob.ciphertext_b64,
        access_expires_at: tokens.access_expires_at,
        refresh_expires_at: tokens.refresh_expires_at,
        updated_at: now,
        // Assigned by the storage transaction.
        generation: 0,
    };
    ensure_account(pool, account_id).await?;
    storage::connect_github_account(
        pool,
        account_id,
        &viewer.id,
        &viewer.login,
        viewer.name.as_deref(),
        viewer.avatar_url.as_deref(),
        &record,
        budget,
        bootstrap_suppressed,
        now,
    )
    .await?;
    Ok(())
}

async fn start_sync(services: &P1Services) {
    if let Some(sync) = &services.sync {
        sync.clear_error().await;
        sync.trigger_now();
    }
}

async fn connection_generation(state: &AppState) -> Result<i64, ApiError> {
    storage::get_connection_generation(&state.pool, &state.account_id)
        .await
        .map_err(internal)
}

/// Details are only filled in for an authenticated caller.
async fn status_response(
    state: &AppState,
    services: &P1Services,
    authenticated: bool,
    csrf_token: Option<String>,
) -> Result<AuthStatusResponse, ApiError> {
    let mut status = AuthStatusResponse {
        demo_mode: state.demo_mode,
        local_auth_required: local_auth_required(state),
        authenticated,
        github_connected: false,
        repository_mode: "automatic".to_owned(),
        selection_generation: 0,
        github_app_configured: services.github_app.is_some(),
        github_manifest_available: false,
        github_manifest_registered: false,
        github_manifest_problem: None,
        github_app_install_url: None,
        master_key_configured: services.master_key.is_some(),
        auth_mode: if state.demo_mode {
            "demo"
        } else {
            "unconfigured"
        }
        .to_owned(),
        login: None,
        csrf_token,
        coverage_complete: false,
        last_sync_at: None,
        rate_budget: None,
        sync_in_progress: false,
        sync_error: None,
        coverage: crate::domain::CoverageReport::default(),
    };
    if !authenticated {
        return Ok(status);
    }
    if !state.demo_mode {
        let connection: Option<(String, i64, String)> = sqlx::query_as(
            "SELECT c.auth_mode, c.generation, a.repository_mode
             FROM encrypted_credentials c JOIN accounts a ON c.account_id = a.id
               AND a.connection_generation = c.generation
             WHERE a.id = ?1",
        )
        .bind(&state.account_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(internal)?;
        if let Some((auth_mode, generation, mode)) = connection {
            status.repository_mode = mode;
            status.selection_generation = generation;
            status.github_connected = true;
            status.auth_mode = auth_mode;
            // Sample before reading last_sync_at so completion cannot look like an idle first login.
            status.sync_in_progress = services
                .sync
                .as_ref()
                .is_some_and(crate::sync::SyncCoordinator::is_sync_in_progress);
        }
    }
    if !state.demo_mode && services.github_app.is_none() {
        manifest::describe(state, services, &mut status).await?;
    }
    let visible = state.demo_mode || status.github_connected;
    let me = storage::get_me(&state.pool, &state.account_id)
        .await
        .map_err(internal)?
        .filter(|_| visible);
    if let Some(me) = me {
        status.login = Some(me.login);
        status.coverage_complete = me.coverage_complete;
        status.last_sync_at = me.last_sync_at;
    }
    status.rate_budget = storage::get_rate_budget(&state.pool, &state.account_id)
        .await
        .map_err(internal)?;
    if let Some(sync) = &services.sync
        && let Some((message, report)) = sync.last_diagnostics(&state.account_id).await
    {
        status.sync_error = Some(message);
        if status.github_connected && !status.coverage_complete {
            status.coverage = report;
        }
    }
    Ok(status)
}

async fn auth_status(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
    Extension(session): Extension<SessionContext>,
) -> Result<Response, ApiError> {
    let authenticated = !local_auth_required(&state) || session.0.is_some();
    let status = status_response(&state, &services, authenticated, session.csrf_token()).await?;
    Ok(Json(status).into_response())
}

async fn login(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
    Extension(hub): Extension<SessionHub>,
    payload: Payload<LoginRequest>,
) -> Result<Response, ApiError> {
    let verifier = services
        .password_verifier
        .as_ref()
        .ok_or(ApiError::BadRequest)?;
    let password = Zeroizing::new(body(payload)?.password);
    match verifier.verify(&password).await.map_err(internal)? {
        Some(true) => {}
        Some(false) => return Err(ApiError::Unauthorized),
        None => return Err(ApiError::TooManyRequests),
    }
    let _connect_guard = hub.connect_lock.lock().await;
    ensure_account(&state.pool, &state.account_id)
        .await
        .map_err(internal)?;
    let token = auth::mint_token().map_err(internal)?;
    let session_id = auth::mint_token().map_err(internal)?;
    let csrf = derive_csrf(&token);
    let now = Utc::now();
    storage::create_session(
        &state.pool,
        &state.account_id,
        &session_id,
        &auth::sha256_b64url(token.as_bytes()),
        &auth::sha256_b64url(csrf.as_bytes()),
        Some(verifier.auth_generation()),
        now,
        now + TimeDelta::seconds(auth::SESSION_TTL_SECS),
    )
    .await
    .map_err(internal)?;
    let cookie = auth::build_session_cookie(&token, services.cookie_secure, auth::SESSION_TTL_SECS);
    let mut status =
        status_response(&state, &services, true, Some(csrf.as_str().to_owned())).await?;
    if status.github_connected
        && status.last_sync_at.is_none()
        && !status.sync_in_progress
        && status
            .rate_budget
            .as_ref()
            .and_then(|b| b.backoff_until)
            .is_none_or(|until| until <= Utc::now())
        && let Some(sync) = &services.sync
    {
        if !sync.is_sync_in_progress() {
            sync.trigger_now();
        }
        status.sync_in_progress = true;
    }
    Ok(([(header::SET_COOKIE, cookie)], Json(status)).into_response())
}

async fn logout(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
    Extension(hub): Extension<SessionHub>,
    Extension(session): Extension<SessionContext>,
) -> Result<Response, ApiError> {
    let _guard = hub.connect_lock.lock().await;
    if let Some(id) = session.id() {
        storage::delete_session(&state.pool, &state.account_id, id)
            .await
            .map_err(internal)?;
        services.pkce_store.invalidate_session(id);
        services.manifest_tickets.invalidate_session(id);
        services.manifest_states.invalidate_session(id);
        hub.revoke();
    }
    let cookie = auth::build_clear_session_cookie(services.cookie_secure);
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({ "ok": true }))).into_response())
}

async fn setup_pat(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
    Extension(hub): Extension<SessionHub>,
    Extension(session): Extension<SessionContext>,
    payload: Payload<PatSetupRequest>,
) -> Result<Response, ApiError> {
    if state.demo_mode {
        return Err(ApiError::Conflict);
    }
    let raw = Zeroizing::new(body(payload)?.token);
    let token = raw.trim();
    if token.is_empty() || token.len() > MAX_PAT_LEN {
        return Err(ApiError::BadRequest);
    }
    let (Some(master_key), Some(client)) = (&services.master_key, &services.github_client) else {
        return Err(ApiError::BadRequest);
    };
    let mark = session
        .0
        .as_ref()
        .map_or_else(|| hub.mark(), |active| active.revocation_mark);
    let generation = connection_generation(&state).await?;
    let (viewer, budget) = client
        .fetch_viewer(token)
        .await
        .map_err(|error| match error {
            GitHubError::Unauthorized | GitHubError::Forbidden | GitHubError::GraphqlForbidden => {
                ApiError::GithubRejected
            }
            _ => ApiError::Upstream,
        })?;
    let tokens = OAuthTokenSet {
        access_token: Zeroizing::new(token.to_owned()),
        refresh_token: None,
        access_expires_at: None,
        refresh_expires_at: None,
    };
    {
        let _guard = hub.connect_lock.lock().await;
        // A logout, disconnect or other connection during the GitHub call wins.
        if hub.mark() != mark || connection_generation(&state).await? != generation {
            return Err(ApiError::Conflict);
        }
        store_github_connection(
            &state.pool,
            &state.account_id,
            master_key,
            "pat",
            &viewer,
            &tokens,
            &budget,
            true,
        )
        .await
        .map_err(internal)?;
        services.pkce_store.invalidate_all();
        start_sync(&services).await;
    }
    let status = status_response(&state, &services, true, session.csrf_token()).await?;
    Ok(Json(status).into_response())
}

/// `302 Found`; the built-in redirect helpers use other status codes.
fn found(location: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, location.to_owned())]).into_response()
}

async fn github_start(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
    Extension(session): Extension<SessionContext>,
) -> Result<Json<Value>, ApiError> {
    if state.demo_mode {
        return Err(ApiError::Conflict);
    }
    let (Some(app), Some(_), Some(client)) = (
        manifest::configured_app(&state, &services).await?,
        &services.master_key,
        &services.github_client,
    ) else {
        return Err(ApiError::BadRequest);
    };
    let generation = connection_generation(&state).await?;
    let flow = services
        .pkce_store
        .start(session.id(), generation, Utc::now())
        .map_err(|_| ApiError::Conflict)?;
    let url = client
        .build_authorize_url(&app, &flow.state, &flow.code_challenge)
        .map_err(internal)?;
    Ok(Json(json!({ "authorize_url": url })))
}

/// A `SameSite=Strict` cookie is withheld on the redirect back from GitHub. One
/// same-origin reload sends it; without a session after that, sign-in is required.
fn session_required(headers: &HeaderMap, uri: &Uri) -> Response {
    let cross_site = headers
        .get("sec-fetch-site")
        .is_some_and(|v| v == "cross-site");
    if cross_site && let Some(target) = uri.path_and_query() {
        return (
            StatusCode::OK,
            [(header::REFRESH, format!("0; url={target}"))],
        )
            .into_response();
    }
    found("/?auth_error=session_required")
}

#[derive(Deserialize)]
struct CallbackParams {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

async fn github_callback(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
    Extension(hub): Extension<SessionHub>,
    Extension(session): Extension<SessionContext>,
    headers: HeaderMap,
    uri: Uri,
    params: Params<CallbackParams>,
) -> Result<Response, ApiError> {
    if state.demo_mode {
        return Err(ApiError::Conflict);
    }
    if local_auth_required(&state) && session.0.is_none() {
        return Ok(session_required(&headers, &uri));
    }
    let params = query(params)?;
    if params.error.is_some() {
        if let Some(value) = params.state.as_deref() {
            let _ = services
                .pkce_store
                .consume_any(value, session.id(), Utc::now());
        }
        return Ok(found("/?auth_error=access_denied"));
    }
    let (Some(app), Some(master_key), Some(client)) = (
        manifest::configured_app(&state, &services).await?,
        &services.master_key,
        &services.github_client,
    ) else {
        return Err(ApiError::BadRequest);
    };
    let mark = session
        .0
        .as_ref()
        .map_or_else(|| hub.mark(), |active| active.revocation_mark);
    let generation = connection_generation(&state).await?;
    let verifier = params.state.as_deref().and_then(|value| {
        services
            .pkce_store
            .consume(value, session.id(), generation, Utc::now())
    });
    let (Some(verifier), Some(code)) = (verifier, params.code.map(Zeroizing::new)) else {
        return Ok(found("/?auth_error=invalid_state"));
    };
    let exchange = async {
        let tokens = client
            .exchange_oauth_code(&app, &code, &verifier)
            .await
            .ok()?;
        let (viewer, budget) = client.fetch_viewer(&tokens.access_token).await.ok()?;
        Some((tokens, viewer, budget))
    };
    // Both calls share one deadline, shorter than `REQUEST_TIMEOUT`.
    let Ok(Some((tokens, viewer, budget))) =
        tokio::time::timeout(Duration::from_secs(12), exchange).await
    else {
        return Ok(found("/?auth_error=exchange_failed"));
    };
    {
        let _guard = hub.connect_lock.lock().await;
        if hub.mark() != mark || connection_generation(&state).await? != generation {
            return Ok(found("/?auth_error=invalid_state"));
        }
        store_github_connection(
            &state.pool,
            &state.account_id,
            master_key,
            "github_app",
            &viewer,
            &tokens,
            &budget,
            true,
        )
        .await
        .map_err(internal)?;
        services.pkce_store.invalidate_all();
        start_sync(&services).await;
    }
    Ok(found("/"))
}

async fn disconnect(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
    Extension(hub): Extension<SessionHub>,
    Extension(session): Extension<SessionContext>,
) -> Result<Response, ApiError> {
    if state.demo_mode {
        return Err(ApiError::Conflict);
    }
    {
        let _guard = hub.connect_lock.lock().await;
        storage::purge_account_github_data(&state.pool, &state.account_id)
            .await
            .map_err(internal)?;
        services.pkce_store.invalidate_all();
        hub.revoke();
    }
    if let Some(sync) = &services.sync {
        sync.clear_error().await;
    }
    let status = status_response(&state, &services, true, session.csrf_token()).await?;
    Ok(Json(status).into_response())
}

async fn healthz(State(state): State<AppState>) -> Json<Value> {
    Json(json!({ "status": "ok", "uptime_seconds": state.started_at.elapsed().as_secs() }))
}

async fn readyz(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    match sqlx::query("SELECT 1").execute(&state.pool).await {
        Ok(_) => (StatusCode::OK, Json(json!({ "status": "ready" }))),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "status": "unavailable" })),
        ),
    }
}

async fn metrics_text(State(state): State<AppState>) -> Result<Response, ApiError> {
    let text = state.metrics.encode_metrics().map_err(internal)?;
    let content_type = "application/openmetrics-text; version=1.0.0; charset=utf-8";
    Ok(([(header::CONTENT_TYPE, content_type)], text).into_response())
}

/// The stream ends when the session is revoked or expires.
async fn events(
    State(state): State<AppState>,
    Extension(hub): Extension<SessionHub>,
    Extension(session): Extension<SessionContext>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let mut revoked = hub.revoked.subscribe();
    let mark = session
        .0
        .as_ref()
        .map_or_else(|| hub.mark(), |active| active.revocation_mark);
    let deadline = session.0.as_ref().map(|active| {
        let left = (active.expires_at - Utc::now())
            .to_std()
            .unwrap_or_default();
        tokio::time::Instant::now() + left
    });
    let closed = async move {
        let revocation = async {
            let _ = revoked.wait_for(|current| *current != mark).await;
        };
        let expiry = async {
            match deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = revocation => {}
            () = expiry => {}
        }
    };
    let stream = BroadcastStream::new(state.event_tx.subscribe())
        .filter_map(|item| async move {
            match item {
                Ok(event) => Event::default().json_data(&event).ok().map(Ok),
                // The client fell behind and should reload.
                Err(_) => Some(Ok(Event::default().event("resync").data("{}"))),
            }
        })
        .take_until(closed);
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

async fn me(State(state): State<AppState>) -> Result<Response, ApiError> {
    let me = storage::get_me(&state.pool, &state.account_id)
        .await
        .map_err(internal)?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(me).into_response())
}

async fn scopes(State(state): State<AppState>) -> Result<Response, ApiError> {
    let scopes = storage::list_scopes(&state.pool, &state.account_id)
        .await
        .map_err(internal)?;
    Ok(Json(scopes).into_response())
}

/// The stored selection for this account, sorted. The picker treats it as
/// authoritative; a failed read is a 500, never an empty list.
async fn list_selected_scopes(State(state): State<AppState>) -> Result<Response, ApiError> {
    let ids = storage::list_selected_repository_ids(&state.pool, &state.account_id)
        .await
        .map_err(internal)?;
    Ok(Json(ids).into_response())
}

/// Maps a storage "row was written" flag to the API response.
fn written(found: bool) -> Result<Json<Value>, ApiError> {
    if found {
        Ok(Json(json!({ "ok": true })))
    } else {
        Err(ApiError::NotFound)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectScopesRequest {
    generation: i64,
    mode: String,
    repo_ids: Vec<String>,
}

async fn select_scopes(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
    Extension(hub): Extension<SessionHub>,
    Extension(session): Extension<SessionContext>,
    payload: Payload<SelectScopesRequest>,
) -> Result<Json<Value>, ApiError> {
    let request = body(payload)?;
    if state.demo_mode
        || !matches!(request.mode.as_str(), "automatic" | "selected")
        || (request.mode == "automatic") != request.repo_ids.is_empty()
    {
        return Err(ApiError::BadRequest);
    }

    let _guards = guard_scope_change(&state, &services, &hub, &session, request.generation).await?;
    if !storage::select_repositories(
        &state.pool,
        &state.account_id,
        request.generation,
        &request.mode,
        &request.repo_ids,
    )
    .await
    .map_err(internal)?
    {
        return Err(ApiError::BadRequest);
    }
    start_sync(&services).await;
    Ok(Json(json!({ "ok": true })))
}

async fn guard_scope_change<'a>(
    state: &AppState,
    services: &'a P1Services,
    hub: &'a SessionHub,
    session: &SessionContext,
    generation: i64,
) -> Result<
    (
        tokio::sync::MutexGuard<'a, ()>,
        Option<tokio::sync::MutexGuard<'a, ()>>,
    ),
    ApiError,
> {
    let connect = hub.connect_lock.lock().await;
    let selection = match &services.sync {
        Some(sync) => Some(
            sync.selection_guard(generation)
                .await
                .ok_or(ApiError::Conflict)?,
        ),
        None => None,
    };
    if connection_generation(state).await? != generation {
        return Err(ApiError::Conflict);
    }
    // A logout can win the connection lock after middleware validated the cookie.
    if local_auth_required(state) {
        let active = session.0.as_ref().ok_or(ApiError::Unauthorized)?;
        if hub.mark() != active.revocation_mark || Utc::now() >= active.expires_at {
            return Err(ApiError::Conflict);
        }
    }
    Ok((connect, selection))
}

async fn update_scope(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
    Extension(hub): Extension<SessionHub>,
    Extension(session): Extension<SessionContext>,
    Path(repo_id): Path<String>,
    payload: Payload<UpdateScopeRequest>,
) -> Result<Json<Value>, ApiError> {
    let request = body(payload)?;
    let generation = connection_generation(&state).await?;

    let _guards = guard_scope_change(&state, &services, &hub, &session, generation).await?;
    let found = storage::update_scope(&state.pool, &state.account_id, &repo_id, &request)
        .await
        .map_err(internal)?;
    if found && connection_generation(&state).await? != generation {
        start_sync(&services).await;
    }
    written(found)
}

async fn list_issues(
    State(state): State<AppState>,
    params: Params<crate::issues::IssueQuery>,
) -> Result<Response, ApiError> {
    let params = query(params)?;
    params.validate().map_err(|_| ApiError::BadRequest)?;
    let page = storage::list_issues(&state.pool, &state.account_id, &params, Utc::now())
        .await
        .map_err(internal)?;
    Ok(Json(page).into_response())
}

async fn issue_detail(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let detail = storage::issue_detail(&state.pool, &state.account_id, &id, Utc::now())
        .await
        .map_err(internal)?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(detail).into_response())
}

async fn act_on_issue(
    State(state): State<AppState>,
    Path(id): Path<String>,
    payload: Payload<crate::issues::IssueAction>,
) -> Result<Json<Value>, ApiError> {
    let request = body(payload)?;
    request.validate().map_err(|_| ApiError::BadRequest)?;
    let found = storage::act_on_issue(&state.pool, &state.account_id, &id, &request, Utc::now())
        .await
        .map_err(internal)?;
    if !found
        && storage::issue_detail(&state.pool, &state.account_id, &id, Utc::now())
            .await
            .map_err(internal)?
            .is_some()
    {
        return Err(ApiError::Conflict);
    }
    written(found)
}

async fn list_prs(
    State(state): State<AppState>,
    params: Params<PrQueryParams>,
) -> Result<Response, ApiError> {
    let params = query(params)?;
    let list = storage::list_prs(&state.pool, &state.account_id, &params, Utc::now())
        .await
        .map_err(internal)?;
    Ok(Json(list).into_response())
}

#[derive(Deserialize)]
struct ViewParams {
    view: Option<String>,
}

fn parse_view(view: Option<&str>) -> Result<RoleKind, ApiError> {
    match view {
        None | Some("maintainer") => Ok(RoleKind::Maintainer),
        Some("mine" | "authored") => Ok(RoleKind::Authored),
        Some(_) => Err(ApiError::BadRequest),
    }
}

async fn pr_detail(
    State(state): State<AppState>,
    Path(id): Path<String>,
    params: Params<ViewParams>,
) -> Result<Response, ApiError> {
    let view = parse_view(query(params)?.view.as_deref())?;
    let detail = storage::get_pr_detail(&state.pool, &state.account_id, &id, view, Utc::now())
        .await
        .map_err(internal)?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(detail).into_response())
}

/// Rejects IDs that do not belong to this account.
async fn require_pr(state: &AppState, id: &str) -> Result<(), ApiError> {
    for view in [RoleKind::Maintainer, RoleKind::Authored] {
        let found = storage::get_pr_detail(&state.pool, &state.account_id, id, view, Utc::now())
            .await
            .map_err(internal)?;
        if found.is_some() {
            return Ok(());
        }
    }
    Err(ApiError::NotFound)
}

#[derive(Deserialize)]
struct TimelineParams {
    cursor: Option<String>,
    limit: Option<u32>,
}

async fn pr_timeline(
    State(state): State<AppState>,
    Path(id): Path<String>,
    params: Params<TimelineParams>,
) -> Result<Response, ApiError> {
    let params = query(params)?;
    require_pr(&state, &id).await?;
    let limit = params.limit.unwrap_or(50).clamp(1, 200);
    let page = storage::get_pr_timeline(
        &state.pool,
        &state.account_id,
        &id,
        params.cursor.as_deref(),
        limit,
    )
    .await
    .map_err(internal)?;
    Ok(Json(page).into_response())
}

#[derive(Deserialize)]
struct ChecksParams {
    refresh: Option<bool>,
}

async fn pr_checks(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
    Path(id): Path<String>,
    params: Params<ChecksParams>,
) -> Result<Response, ApiError> {
    let force_refresh = query(params)?.refresh.unwrap_or(false);
    require_pr(&state, &id).await?;
    if !state.demo_mode
        && let Some(sync) = &services.sync
    {
        sync.refresh_pr_ci_details(&id, force_refresh).await;
    }
    let checks = storage::get_pr_checks(&state.pool, &state.account_id, &id)
        .await
        .map_err(internal)?;
    Ok(Json(checks).into_response())
}

#[derive(Deserialize)]
struct AnalyticsParams {
    days: Option<u32>,
}

async fn analytics(
    State(state): State<AppState>,
    params: Params<AnalyticsParams>,
) -> Result<Response, ApiError> {
    let days = query(params)?.days.unwrap_or(30).clamp(1, 365);
    let report = storage::get_analytics(&state.pool, &state.account_id, days, Utc::now())
        .await
        .map_err(internal)?;
    Ok(Json(report).into_response())
}

async fn mark_seen(
    State(state): State<AppState>,
    Path(id): Path<String>,
    payload: Payload<SeenRequest>,
) -> Result<Json<Value>, ApiError> {
    let request = body(payload)?;
    require_pr(&state, &id).await?;
    let found = storage::mark_seen(
        &state.pool,
        &state.account_id,
        &id,
        request.version,
        Utc::now(),
    )
    .await
    .map_err(internal)?;
    written(found)
}

async fn set_pin(
    State(state): State<AppState>,
    Path(id): Path<String>,
    payload: Payload<PinRequest>,
) -> Result<Json<Value>, ApiError> {
    let request = body(payload)?;
    require_pr(&state, &id).await?;
    let found = storage::set_pin(&state.pool, &state.account_id, &id, request.pinned)
        .await
        .map_err(internal)?;
    written(found)
}

async fn set_snooze(
    State(state): State<AppState>,
    Path(id): Path<String>,
    payload: Payload<SnoozeRequest>,
) -> Result<Json<Value>, ApiError> {
    let request = body(payload)?;
    require_pr(&state, &id).await?;
    let outcome = storage::set_snooze(
        &state.pool,
        &state.account_id,
        &id,
        request.until,
        request.current_version,
    )
    .await
    .map_err(internal)?;
    match outcome {
        storage::WriteOutcome::Updated => Ok(Json(json!({ "ok": true }))),
        storage::WriteOutcome::NotFound => Err(ApiError::NotFound),
        storage::WriteOutcome::Conflict => Err(ApiError::Conflict),
    }
}

async fn get_preferences(State(state): State<AppState>) -> Result<Response, ApiError> {
    let preferences = storage::get_preferences(&state.pool, &state.account_id)
        .await
        .map_err(internal)?;
    Ok(Json(preferences).into_response())
}

async fn patch_preferences(
    State(state): State<AppState>,
    payload: Payload<PreferencesPayload>,
) -> Result<Json<Value>, ApiError> {
    let request = body(payload)?;
    let size = serde_json::to_string(&request.saved_views)
        .map_err(internal)?
        .len();
    if !request.saved_views.is_array() || size > MAX_SAVED_VIEWS_BYTES {
        return Err(ApiError::BadRequest);
    }
    ensure_account(&state.pool, &state.account_id)
        .await
        .map_err(internal)?;
    storage::save_preferences(&state.pool, &state.account_id, &request.saved_views)
        .await
        .map_err(internal)?;
    Ok(Json(json!({ "ok": true })))
}

fn demo_sync_event(at: DateTime<Utc>, coverage_complete: bool) -> SyncStatusEvent {
    SyncStatusEvent {
        phase: "demo".to_owned(),
        processed: 0,
        total: None,
        coverage_complete,
        at,
        message: Some("Demo sync time updated; synthetic data is unchanged".to_owned()),
    }
}

async fn live_sync(state: &AppState, services: &P1Services) -> Result<Response, ApiError> {
    let connected = storage::load_encrypted_credentials(&state.pool, &state.account_id)
        .await
        .map_err(internal)?
        .is_some();
    if !connected {
        return Err(ApiError::GithubNotConnected);
    }
    let coordinator = services.sync.as_ref().ok_or(ApiError::Internal)?;
    let coverage_complete = storage::get_me(&state.pool, &state.account_id)
        .await
        .map_err(internal)?
        .is_some_and(|me| me.coverage_complete);
    coordinator.trigger_now();
    let event = SyncStatusEvent {
        phase: "queued".to_owned(),
        processed: 0,
        total: None,
        coverage_complete,
        message: Some("Synchronization queued".to_owned()),
        at: Utc::now(),
    };
    Ok((StatusCode::ACCEPTED, Json(event)).into_response())
}

async fn get_sync_settings(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
) -> Result<Json<schedule::SyncSettingsView>, ApiError> {
    schedule::snapshot(&state.pool, &state.account_id, services.sync.as_ref())
        .await
        .map(Json)
        .map_err(internal)
}

async fn patch_sync_settings(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
    payload: Payload<schedule::SyncSettingsPayload>,
) -> Result<Json<schedule::SyncSettingsView>, ApiError> {
    let request = body(payload)?;
    if !request.valid() {
        return Err(ApiError::BadRequest);
    }
    ensure_account(&state.pool, &state.account_id)
        .await
        .map_err(internal)?;
    schedule::save(&state.pool, &state.account_id, &request)
        .await
        .map_err(internal)?;
    if let Some(sync) = &services.sync {
        sync.reload_schedule();
    }
    get_sync_settings(State(state), Extension(services)).await
}

async fn sync(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
) -> Result<Response, ApiError> {
    if !state.demo_mode {
        return live_sync(&state, &services).await;
    }
    let now = Utc::now();
    let coverage_complete = storage::touch_demo_sync(&state.pool, &state.account_id, now)
        .await
        .map_err(internal)?
        .ok_or(ApiError::NotFound)?;
    {
        let mut sync_state = state.sync_state.lock().await;
        sync_state.last_synced_at = Some(now);
        sync_state.runs = sync_state.runs.saturating_add(1);
    }
    state.metrics.record_sync(SyncOutcome::Demo);
    let event = demo_sync_event(now, coverage_complete);
    // Sending fails only when nobody is listening.
    let _ = state.event_tx.send(event.clone());
    Ok((StatusCode::OK, Json(event)).into_response())
}
