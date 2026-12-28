//! The only page allowed to post a form outside the dashboard.
use super::{
    ActiveSession, ApiError, AppState, CallbackParams, P1Services, Params, SessionContext,
    SessionHub, auth, connection_generation, found, internal, local_auth_required, query, storage,
};
use crate::github::GitHubAppConfig;
use crate::manifest::{self as registration_store, Registration};
use axum::extract::State;
use axum::http::header;
use axum::response::{Html, IntoResponse, Response};
use axum::{Extension, Json};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::Utc;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub(super) const FORGET: &str = "/api/v1/auth/github/manifest/forget";
pub(super) const START: &str = "/api/v1/auth/github/manifest/start";
pub(super) const REGISTER: &str = "/api/v1/auth/github/manifest/register";
pub(super) const CALLBACK: &str = "/api/v1/auth/github/manifest/callback";
const FAILED: &str = "/?auth_error=manifest_failed";
const EXPIRED: &str = "/?auth_error=manifest_expired";
const CONFLICT: &str = "/?auth_error=manifest_conflict";
const SUBMIT: &str = "document.forms[0].submit()";

pub(super) fn enabled(state: &AppState, services: &P1Services) -> bool {
    local_auth_required(state)
        && services.password_verifier.is_some()
        && services.public_origin.is_some()
        && services.master_key.is_some()
        && services.github_app.is_none()
        && services
            .github_client
            .as_ref()
            .is_some_and(crate::github::GitHubClient::supports_manifest)
}

pub(super) async fn describe(
    state: &AppState,
    services: &P1Services,
    status: &mut super::AuthStatusResponse,
) -> Result<(), ApiError> {
    let Some(blob) = registration_store::read_blob(&state.pool, &state.account_id)
        .await
        .map_err(internal)?
    else {
        status.github_manifest_available = !status.github_connected && enabled(state, services);
        return Ok(());
    };
    status.github_manifest_registered = true;
    let problem = if let Some(key) = &services.master_key {
        match registration_store::decode(&state.account_id, key, &blob) {
            Err(_) => "invalid_key",
            Ok(saved) if services.public_origin.as_deref() != Some(saved.origin.as_str()) => {
                "origin_mismatch"
            }
            Ok(_) if !enabled(state, services) => "unsupported",
            Ok(saved) => {
                status.github_app_configured = true;
                status.github_app_install_url = Some(saved.install_url());
                return Ok(());
            }
        }
    } else {
        "missing_key"
    };
    status.github_manifest_problem = Some(problem.to_owned());
    Ok(())
}

pub(super) async fn forget(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
    Extension(session): Extension<SessionContext>,
    Extension(hub): Extension<SessionHub>,
) -> Result<axum::http::StatusCode, ApiError> {
    let active = session.0.as_ref().ok_or(ApiError::Unauthorized)?;
    let _guard = hub.connect_lock.lock().await;
    if !local_auth_required(&state)
        || services.github_app.is_some()
        || hub.mark() != active.revocation_mark
        || Utc::now() >= active.expires_at
        || !registration_store::forget(&state.pool, &state.account_id)
            .await
            .map_err(internal)?
    {
        return Err(ApiError::Conflict);
    }
    services.pkce_store.invalidate_all();
    services.manifest_tickets.invalidate_all();
    services.manifest_states.invalidate_all();
    Ok(axum::http::StatusCode::NO_CONTENT)
}

async fn registration(
    state: &AppState,
    services: &P1Services,
) -> Result<Option<Registration>, ApiError> {
    let Some(key) = &services.master_key else {
        return Ok(None);
    };
    let saved = registration_store::load(&state.pool, &state.account_id, key)
        .await
        .map_err(internal)?;
    Ok(saved)
}

pub(super) async fn configured_app(
    state: &AppState,
    services: &P1Services,
) -> Result<Option<GitHubAppConfig>, ApiError> {
    if let Some(app) = &services.github_app {
        return Ok(Some(app.clone()));
    }
    let Some(saved) = registration(state, services).await? else {
        return Ok(None);
    };
    if services.public_origin.as_deref() != Some(saved.origin.as_str()) || !enabled(state, services)
    {
        return Err(ApiError::Conflict);
    }
    Ok(Some(saved.into_config()))
}

async fn context<'a>(
    state: &AppState,
    services: &'a P1Services,
    session: &'a SessionContext,
) -> Result<(&'a ActiveSession, &'a str, i64), ApiError> {
    let active = session.0.as_ref().ok_or(ApiError::Unauthorized)?;
    if !enabled(state, services) {
        return Err(ApiError::Conflict);
    }
    let origin = services
        .public_origin
        .as_deref()
        .ok_or(ApiError::BadRequest)?;
    let generation = connection_generation(state).await?;
    if registration_store::read_blob(&state.pool, &state.account_id)
        .await
        .map_err(internal)?
        .is_some()
        || storage::load_encrypted_credentials(&state.pool, &state.account_id)
            .await
            .map_err(internal)?
            .is_some()
    {
        return Err(ApiError::Conflict);
    }
    Ok((active, origin, generation))
}

pub(super) async fn start(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
    Extension(session): Extension<SessionContext>,
) -> Result<Json<Value>, ApiError> {
    let (active, _, generation) = context(&state, &services, &session).await?;
    let ticket = services
        .manifest_tickets
        .start(Some(&active.id), generation, Utc::now())
        .map_err(|_| ApiError::Conflict)?;
    Ok(Json(
        json!({"registration_url":format!("{REGISTER}?state={}",ticket.state)}),
    ))
}

pub(super) async fn register(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
    Extension(session): Extension<SessionContext>,
    params: Params<CallbackParams>,
) -> Result<Response, ApiError> {
    let (active, origin, generation) = context(&state, &services, &session).await?;
    let ticket = query(params)?.state.ok_or(ApiError::BadRequest)?;
    if services
        .manifest_tickets
        .consume(&ticket, Some(&active.id), generation, Utc::now())
        .is_none()
    {
        return Ok(found(EXPIRED));
    }
    let flow = services
        .manifest_states
        .start(Some(&active.id), generation, Utc::now())
        .map_err(|_| ApiError::Conflict)?;
    // Give each self-hosted instance a distinct suggested app name.
    let suffix: String = auth::sha256_b64url(ticket.as_bytes())
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(10)
        .collect();
    let manifest = json!({
        "name": format!("PR Horizon {suffix}"),
        "url": format!("{origin}/"),
        "redirect_url":format!("{origin}{CALLBACK}"),
        "callback_urls":[format!("{origin}{}", registration_store::OAUTH_PATH)],
        "setup_url":format!("{origin}/"),
        "public":false, "request_oauth_on_install":false,
        "hook_attributes":{"active":false,"url":format!("{origin}/api/v1/github/webhook")},
        "default_events":[],
        "default_permissions":registration_store::permissions()
    })
    .to_string()
    .replace('&', "&amp;")
    .replace('<', "&lt;")
    .replace('>', "&gt;")
    .replace('"', "&quot;");
    let html = format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><title>Set up PR Horizon</title>
<form action="https://github.com/settings/apps/new?state={}" method="post">
<input type="hidden" name="manifest" value="{manifest}">
<button type="submit">Continue to GitHub</button></form>
<script>{SUBMIT}</script></html>"#,
        flow.state
    );
    let digest = STANDARD.encode(Sha256::digest(SUBMIT.as_bytes()));
    let csp = format!(
        "default-src 'none'; script-src 'sha256-{digest}'; form-action https://github.com 'self'; base-uri 'none'; frame-ancestors 'none'"
    );
    Ok(([(header::CONTENT_SECURITY_POLICY, csp)], Html(html)).into_response())
}

pub(super) async fn callback(
    State(state): State<AppState>,
    Extension(services): Extension<P1Services>,
    Extension(session): Extension<SessionContext>,
    Extension(hub): Extension<SessionHub>,
    params: Params<CallbackParams>,
) -> Result<Response, ApiError> {
    let params = query(params)?;
    let (active, origin, generation) = match context(&state, &services, &session).await {
        Ok(bound) => bound,
        Err(ApiError::Conflict) => return Ok(found(CONFLICT)),
        Err(error) => return Err(error),
    };
    let Some(nonce) = params.state else {
        return Ok(found(EXPIRED));
    };
    if services
        .manifest_states
        .consume(&nonce, Some(&active.id), generation, Utc::now())
        .is_none()
    {
        return Ok(found(EXPIRED));
    }
    let Some(code) = params
        .code
        .map(Zeroizing::new)
        .filter(|_| params.error.is_none())
    else {
        return Ok(found(FAILED));
    };
    let client = services
        .github_client
        .as_ref()
        .ok_or(ApiError::BadRequest)?;
    let key = services.master_key.as_ref().ok_or(ApiError::BadRequest)?;
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        client.convert_manifest(&code, origin),
    )
    .await;
    let Ok(Ok(app)) = result else {
        return Ok(found(FAILED));
    };
    let _guard = hub.connect_lock.lock().await;
    if hub.mark() != active.revocation_mark
        || Utc::now() >= active.expires_at
        || !registration_store::save(&state.pool, &state.account_id, generation, key, &app)
            .await
            .map_err(internal)?
    {
        return Ok(found(CONFLICT));
    }
    services.manifest_tickets.invalidate_all();
    services.manifest_states.invalidate_all();
    Ok(found(&app.install_url()))
}
