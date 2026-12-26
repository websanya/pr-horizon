//! Local HTTP API. No endpoint changes anything on GitHub.

// Handlers must be async for axum even when they do not await.
#![allow(clippy::unused_async)]

use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{MatchedPath, Path, Query, Request, State};
use axum::http::uri::Authority;
use axum::http::{HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tokio::sync::{Mutex, broadcast};
use tokio_stream::wrappers::BroadcastStream;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;

use crate::domain::{
    PinRequest, PrQueryParams, RoleKind, SeenRequest, SnoozeRequest, SyncStatusEvent,
    UpdateScopeRequest,
};
use crate::telemetry::{AppMetrics, RouteLabel, SyncOutcome};
use crate::{assets, storage};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const BODY_LIMIT: usize = 64 * 1024;
const FALLBACK_CSP: &str = "default-src 'self'; object-src 'none'; frame-ancestors 'none'";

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

/// API failure with a generic body. Internal details are never exposed.
#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum ApiError {
    #[error("invalid request")]
    BadRequest,
    #[error("cross-origin request refused")]
    Forbidden,
    #[error("host not served here")]
    Misdirected,
    #[error("resource not found")]
    NotFound,
    #[error("request conflicts with current state")]
    Conflict,
    #[error("internal error")]
    Internal,
    #[error("not implemented before P1")]
    NotImplemented,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = match self {
            Self::BadRequest => (StatusCode::BAD_REQUEST, "bad_request"),
            Self::Forbidden => (StatusCode::FORBIDDEN, "forbidden"),
            Self::Misdirected => (StatusCode::MISDIRECTED_REQUEST, "misdirected_request"),
            Self::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            Self::Conflict => (StatusCode::CONFLICT, "conflict"),
            Self::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
            Self::NotImplemented => (StatusCode::NOT_IMPLEMENTED, "not_implemented"),
        };
        let body = json!({ "error": code, "message": self.to_string() });
        (status, Json(body)).into_response()
    }
}

fn internal<E>(_error: E) -> ApiError {
    // The error text may carry SQL or private values, so only the fact is logged.
    tracing::error!("storage operation failed");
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

#[derive(Clone)]
struct SecurityPolicy {
    csp: HeaderValue,
    bound_host: Option<String>,
    /// Synthetic data deliberately exposed beyond loopback.
    any_host: bool,
}

pub fn build_router(state: AppState) -> Router {
    let policy = SecurityPolicy {
        csp: HeaderValue::from_str(&state.csp_header)
            .unwrap_or_else(|_| HeaderValue::from_static(FALLBACK_CSP)),
        bound_host: state.bound_host.clone(),
        any_host: state.demo_mode && state.allow_non_loopback,
    };
    let metrics = Arc::clone(&state.metrics);

    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/metrics", get(metrics_text))
        .route("/events", get(events))
        .route("/api/v1/me", get(me))
        .route("/api/v1/scopes", get(scopes))
        .route("/api/v1/scopes/{repo_id}", patch(update_scope))
        .route("/api/v1/prs", get(list_prs))
        .route("/api/v1/prs/{id}", get(pr_detail))
        .route("/api/v1/prs/{id}/timeline", get(pr_timeline))
        .route("/api/v1/prs/{id}/checks", get(pr_checks))
        .route("/api/v1/analytics", get(analytics))
        .route("/api/v1/prs/{id}/seen", post(mark_seen))
        .route("/api/v1/prs/{id}/pin", post(set_pin))
        .route("/api/v1/prs/{id}/snooze", post(set_snooze))
        .route("/api/v1/preferences", patch(preferences))
        .route("/api/v1/sync", post(sync))
        .fallback(assets::static_handler)
        .with_state(state)
        // Layers run from the last one added to the first.
        .layer(RequestBodyLimitLayer::new(BODY_LIMIT))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .layer(
            TraceLayer::new_for_http().make_span_with(|request: &Request<Body>| {
                // Never the URI: it carries IDs and search text.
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
        Some("/api/v1/prs") => RouteLabel::PrsList,
        Some("/api/v1/prs/{id}") => RouteLabel::PrDetail,
        Some("/api/v1/prs/{id}/timeline") => RouteLabel::PrTimeline,
        Some("/api/v1/prs/{id}/checks") => RouteLabel::PrChecks,
        Some("/api/v1/analytics") => RouteLabel::Analytics,
        Some("/api/v1/scopes" | "/api/v1/scopes/{repo_id}") => RouteLabel::Scopes,
        Some("/api/v1/me") => RouteLabel::Me,
        Some("/api/v1/sync") => RouteLabel::Sync,
        Some("/api/v1/preferences") => RouteLabel::Preferences,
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

/// Loopback names with any port, or exactly the bound address.
fn host_allowed(host: &str, bound_host: Option<&str>) -> bool {
    if host == "::1" || bound_host.is_some_and(|b| host.eq_ignore_ascii_case(b)) {
        return true;
    }
    !host.contains('@')
        && host.parse::<Authority>().is_ok_and(|authority| {
            let name = authority.host();
            name == "127.0.0.1" || name == "[::1]" || name.eq_ignore_ascii_case("localhost")
        })
}

/// True when the request names a host outside the allowlist (DNS rebinding).
/// A request that names no host at all passes.
fn foreign_host(request: &Request, policy: &SecurityPolicy) -> bool {
    let bound = policy.bound_host.as_deref();
    let bad_header = request
        .headers()
        .get_all(header::HOST)
        .iter()
        .any(|v| !v.to_str().is_ok_and(|h| host_allowed(h, bound)));
    let bad_target = request
        .uri()
        .authority()
        .is_some_and(|a| !host_allowed(a.as_str(), bound));
    !policy.any_host && (bad_header || bad_target)
}

/// True when an `Origin` header is present and is not the requested, allowed host.
fn foreign_origin(request: &Request, policy: &SecurityPolicy) -> bool {
    let Some(origin) = request.headers().get(header::ORIGIN) else {
        return false;
    };
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .or_else(|| request.uri().authority().map(Authority::as_str));
    let origin_host = origin.to_str().ok().and_then(|v| {
        v.strip_prefix("https://")
            .or_else(|| v.strip_prefix("http://"))
    });
    let (Some(origin_host), Some(host)) = (origin_host, host) else {
        return true;
    };
    !origin_host.eq_ignore_ascii_case(host)
        || (!policy.any_host && !host_allowed(origin_host, policy.bound_host.as_deref()))
}

async fn security_headers(
    State(policy): State<SecurityPolicy>,
    request: Request,
    next: Next,
) -> Response {
    let private = is_private_path(request.uri().path());
    let safe_method = matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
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
    headers.insert(header::CONTENT_SECURITY_POLICY, policy.csp);
    if private {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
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

async fn events(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let stream = BroadcastStream::new(state.event_tx.subscribe()).filter_map(|item| async move {
        match item {
            Ok(event) => Event::default().json_data(&event).ok().map(Ok),
            // The client fell behind and should reload.
            Err(_) => Some(Ok(Event::default().event("resync").data("{}"))),
        }
    });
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

/// Maps a storage "row was written" flag to the API response.
fn written(found: bool) -> Result<Json<Value>, ApiError> {
    if found {
        Ok(Json(json!({ "ok": true })))
    } else {
        Err(ApiError::NotFound)
    }
}

async fn update_scope(
    State(state): State<AppState>,
    Path(repo_id): Path<String>,
    payload: Payload<UpdateScopeRequest>,
) -> Result<Json<Value>, ApiError> {
    let request = body(payload)?;
    // Revoked repositories are purged, so presence in this account proves known access.
    let found = storage::update_scope(&state.pool, &state.account_id, &repo_id, &request)
        .await
        .map_err(internal)?;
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

async fn pr_checks(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    require_pr(&state, &id).await?;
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

async fn preferences() -> ApiError {
    ApiError::NotImplemented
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

async fn sync(State(state): State<AppState>) -> Result<Response, ApiError> {
    if !state.demo_mode {
        let body = json!({
            "error": "not_implemented",
            "message": "live GitHub synchronization is planned for P1; nothing was synced"
        });
        return Ok((StatusCode::NOT_IMPLEMENTED, Json(body)).into_response());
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
