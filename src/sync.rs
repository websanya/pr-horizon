//! Single-flight synchronization of GitHub data into the local store.
//!
//! Every pass is bound to the connection generation of the credentials it started with.
//! A disconnect or reconnect changes the generation and supersedes the pass.
#![forbid(unsafe_code)]
#![allow(clippy::missing_errors_doc)]

mod ci_details;
mod issues;
pub(crate) mod schedule;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::anyhow;
use chrono::{DateTime, TimeDelta, Utc};
use sqlx::{Row, SqlitePool};
use tokio::sync::{Mutex, Notify, broadcast, watch};
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use crate::auth::{EncryptedBlob, MasterKey, StoredCredentials};
use crate::domain::{CoverageReport, PrState, RateBudgetView, SyncStatusEvent};
use crate::github::{
    ExternalPr, GitHubAppConfig, GitHubClient, GitHubError, PrArtifactsFetch, RepoDiscoveryResult,
    RepoStacksFetch, empty_budget, graphql_budget_low, is_fatal, merge_budget,
};
use crate::storage::{self, ArtifactRefreshCandidate, EncryptedCredentialRecord, SyncedPrInput};
use crate::telemetry::{AppMetrics, SyncOutcome};

const ETAG_KEY: &str = "user_repos_default_branch_v1";
const CURSOR_SCOPE: &str = "account";
const CLOSED_WINDOW_DAYS: i64 = 30;
const REFRESH_MARGIN_MINUTES: i64 = 5;
const DEFAULT_BACKOFF_SECS: u64 = 60;
const MAX_BACKOFF_SECS: u64 = 24 * 60 * 60;
const BUDGET_FALLBACK_BACKOFF_MINUTES: i64 = 5;
const MAX_CONSECUTIVE_FORBIDDEN: u32 = 3;
const FORBIDDEN_BACKOFF_SECS: i64 = 60;
const ROTATION_RETRY_DELAYS_MS: [u64; 3] = [100, 250, 500];
const ARTIFACT_BATCH_LIMIT: i64 = 10;
const ARTIFACT_STALE_MINUTES: i64 = 30;
const ARTIFACT_PR_TIMEOUT: Duration = Duration::from_secs(15);
const REST_BUDGET_RESERVE: i64 = 200;

#[derive(Clone)]
struct SyncFailure {
    generation: i64,
    message: String,
    report: CoverageReport,
}

/// `(connection generation, pull request id, head SHA)`.
type FlightKey = (i64, String, Option<String>);

struct FlightState {
    notify: Notify,
    /// Whether the pass now running, or about to run, is a forced one.
    forced: AtomicBool,
    /// A forced caller joined a non-forced pass and needs one more pass.
    force_pending: AtomicBool,
}

/// State of one CI baseline backfill check.
#[derive(Clone, Copy)]
enum BaselineEntry {
    InFlight,
    Until(std::time::Instant),
}

struct Inner {
    pool: SqlitePool,
    account_id: String,
    github: GitHubClient,
    master_key: Option<MasterKey>,
    github_app: Option<GitHubAppConfig>,
    metrics: Arc<AppMetrics>,
    event_tx: broadcast::Sender<SyncStatusEvent>,
    interval: Duration,
    artifacts_enabled: bool,
    running: AtomicBool,
    /// Serialize selection changes with credential rotation and the complete sync pass.
    selection: Mutex<()>,
    stopping: AtomicBool,
    pending: AtomicBool,
    notify: Notify,
    settings_notify: Notify,
    timeline: Mutex<schedule::Timeline>,
    /// The message of the last pass and the connection generation it belongs to.
    last_error: Mutex<Option<SyncFailure>>,
    /// Refreshed credentials that could not be saved yet, with their generation.
    pending_rotation: Mutex<Option<(i64, EncryptedCredentialRecord)>>,
    /// Index of the repository the next pass starts with.
    repo_cursor: AtomicUsize,
    /// Optional artifact requests pause until then, independently of the core sync.
    artifacts_backoff_until: Mutex<Option<(i64, DateTime<Utc>)>>,
    /// One CI detail refresh per pull request head. A blocking mutex, so `Drop` can release it.
    in_flight_ci: std::sync::Mutex<HashMap<FlightKey, Arc<FlightState>>>,
    /// CI detail requests pause until then after a rate limit, per connection generation.
    ci_backoff_until: Mutex<Option<(i64, DateTime<Utc>)>>,
    /// Check-set fingerprints of the last fetched CI details, bounded to 1024 entries.
    ci_checks_fingerprint: std::sync::Mutex<HashMap<(i64, String), u64>>,
    /// Conditional request tags of CI resources, keyed by connection generation.
    ci_etags: std::sync::Mutex<HashMap<(i64, String), String>>,
    /// Cooldown map for 30-day CI baseline backfill checks, bounded to 512 entries.
    ci_baseline_checked: std::sync::Mutex<HashMap<(i64, String, i64, String), BaselineEntry>>,
}

#[derive(Clone)]
pub struct SyncCoordinator {
    inner: Arc<Inner>,
}

impl fmt::Debug for SyncCoordinator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncCoordinator")
            .field("running", &self.is_running())
            .field("interval", &self.inner.interval)
            .finish_non_exhaustive()
    }
}

/// Clears the running flag even if the pass is cancelled.
struct RunningGuard<'a> {
    running: &'a AtomicBool,
    pending: &'a AtomicBool,
    notify: &'a Notify,
}

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        // A queued request may have had its wakeup consumed while this pass was running.
        if self.pending.load(Ordering::SeqCst) {
            self.notify.notify_one();
        }
    }
}

enum PassError {
    GitHub(GitHubError),
    Config(&'static str),
    Internal(anyhow::Error),
    /// Disconnected, re-authenticated or shutting down while the pass was running.
    Cancelled,
}

impl From<GitHubError> for PassError {
    fn from(error: GitHubError) -> Self {
        Self::GitHub(error)
    }
}

impl From<anyhow::Error> for PassError {
    fn from(error: anyhow::Error) -> Self {
        Self::Internal(error)
    }
}

impl From<sqlx::Error> for PassError {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(error.into())
    }
}

struct Pass {
    started: DateTime<Utc>,
    include_history: bool,
    repo_ids: Vec<String>,
    prs_at: Option<DateTime<Utc>>,
    issues_complete: bool,
    cost: schedule::Cost,
    token: Zeroizing<String>,
    /// Connection generation of the credentials this pass runs with.
    generation: i64,
    mode: String,
    budget: RateBudgetView,
    complete: bool,
    report: CoverageReport,
    processed: u64,
    total: Option<u64>,
    /// Set when the pass stopped early to back off; holds the status message.
    backoff: Option<String>,
}

/// Turns a rejected generation-guarded write into a cancelled pass.
fn still_current(written: bool) -> Result<(), PassError> {
    if written {
        Ok(())
    } else {
        Err(PassError::Cancelled)
    }
}

/// Stops the pass while some GraphQL budget is still left.
fn reserve_reached(pass: &mut Pass) -> bool {
    if !graphql_budget_low(&pass.budget) {
        return false;
    }
    pass.budget.backoff_until = Some(
        pass.budget
            .graphql_reset_at
            .unwrap_or_else(|| Utc::now() + TimeDelta::minutes(BUDGET_FALLBACK_BACKOFF_MINUTES)),
    );
    pass.complete = false;
    pass.backoff = Some("GitHub GraphQL budget is low; waiting for the reset".to_owned());
    true
}

/// Whether too little REST budget is left for optional requests.
fn rest_reserve_reached(pass: &Pass) -> bool {
    pass.budget
        .rest_remaining
        .is_some_and(|remaining| remaining < REST_BUDGET_RESERVE)
        && pass
            .budget
            .rest_reset_at
            .is_none_or(|reset| reset > Utc::now())
}

/// Keeps the longest pause of the newest generation; a stale generation cannot replace it.
fn merge_backoff(slot: &mut Option<(i64, DateTime<Utc>)>, generation: i64, until: DateTime<Utc>) {
    match *slot {
        Some((current, _)) if current > generation => {}
        Some((current, existing)) if current == generation => {
            *slot = Some((generation, existing.max(until)));
        }
        _ => *slot = Some((generation, until)),
    }
}

fn event(
    phase: &str,
    processed: u64,
    total: Option<u64>,
    coverage_complete: bool,
    message: Option<String>,
) -> SyncStatusEvent {
    SyncStatusEvent {
        phase: phase.to_owned(),
        processed,
        total,
        coverage_complete,
        message,
        at: Utc::now(),
    }
}

impl SyncCoordinator {
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pool: SqlitePool,
        account_id: String,
        github: GitHubClient,
        master_key: Option<MasterKey>,
        github_app: Option<GitHubAppConfig>,
        metrics: Arc<AppMetrics>,
        event_tx: broadcast::Sender<SyncStatusEvent>,
        interval: Duration,
        artifacts_enabled: bool,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                pool,
                account_id,
                github,
                master_key,
                github_app,
                metrics,
                event_tx,
                interval,
                artifacts_enabled,
                running: AtomicBool::new(false),
                selection: Mutex::new(()),
                stopping: AtomicBool::new(false),
                pending: AtomicBool::new(false),
                notify: Notify::new(),
                settings_notify: Notify::new(),
                timeline: Mutex::default(),
                last_error: Mutex::new(None),
                pending_rotation: Mutex::new(None),
                repo_cursor: AtomicUsize::new(0),
                artifacts_backoff_until: Mutex::new(None),
                in_flight_ci: std::sync::Mutex::default(),
                ci_backoff_until: Mutex::new(None),
                ci_etags: std::sync::Mutex::default(),
                ci_baseline_checked: std::sync::Mutex::default(),
                ci_checks_fingerprint: std::sync::Mutex::default(),
            }),
        }
    }

    pub(crate) async fn selection_guard(
        &self,
        generation: i64,
    ) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        let guard = self.inner.selection.try_lock().ok()?;
        // Never advance the generation over an unsaved refresh token.
        if self
            .inner
            .pending_rotation
            .lock()
            .await
            .as_ref()
            .is_some_and(|(current, _)| *current == generation)
        {
            return None;
        }
        Some(guard)
    }

    /// Returns immediately and coalesces concurrent triggers.
    pub fn trigger_now(&self) {
        self.inner.pending.store(true, Ordering::SeqCst);
        self.inner.notify.notify_one();
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        self.inner.running.load(Ordering::SeqCst)
    }

    /// Read pending first. The worker claims a pass before clearing its queued flag.
    #[must_use]
    pub fn is_sync_in_progress(&self) -> bool {
        self.inner.pending.load(Ordering::SeqCst) || self.is_running()
    }

    pub async fn last_error(&self) -> Option<String> {
        self.last_diagnostics(&self.inner.account_id)
            .await
            .map(|(message, _)| message)
    }

    pub(crate) async fn last_diagnostics(
        &self,
        account_id: &str,
    ) -> Option<(String, CoverageReport)> {
        if self.inner.account_id != account_id {
            return None;
        }
        let failure = self.inner.last_error.lock().await.clone()?;
        let current = storage::get_connection_generation(&self.inner.pool, account_id)
            .await
            .ok()?;
        (failure.generation == current).then_some((failure.message, failure.report))
    }

    pub async fn clear_error(&self) {
        *self.inner.last_error.lock().await = None;
    }

    fn emit(&self, event: &SyncStatusEvent) {
        // No subscribers is not an error.
        let _ = self.inner.event_tx.send(event.clone());
    }

    /// Runs a single bounded sync cycle immediately.
    pub async fn run_once(&self) -> anyhow::Result<SyncStatusEvent> {
        self.run_pass(true).await
    }

    /// The timer can reuse recently synchronized history for this connection.
    pub async fn run_scheduled(&self) -> anyhow::Result<SyncStatusEvent> {
        self.run_pass(false).await
    }

    pub(crate) fn reload_schedule(&self) {
        self.inner.settings_notify.notify_one();
    }

    async fn run_pass(&self, manual: bool) -> anyhow::Result<SyncStatusEvent> {
        if self.inner.running.swap(true, Ordering::SeqCst) {
            return Ok(event(
                "running",
                0,
                None,
                false,
                Some("a sync pass is already running".to_owned()),
            ));
        }
        let _guard = RunningGuard {
            running: &self.inner.running,
            pending: &self.inner.pending,
            notify: &self.inner.notify,
        };
        let _selection = self.inner.selection.lock().await;
        let requested = self.inner.pending.swap(false, Ordering::SeqCst);
        let inner = &self.inner;
        if manual || requested {
            // Keep the request across rate-limit pauses and early failures.
            inner.timeline.lock().await.request_history();
        }

        let Some(record) =
            storage::load_encrypted_credentials(&inner.pool, &inner.account_id).await?
        else {
            let done = event("unconfigured", 0, None, false, None);
            self.emit(&done);
            return Ok(done);
        };
        let budget = storage::get_rate_budget(&inner.pool, &inner.account_id)
            .await?
            .unwrap_or_else(empty_budget);
        if budget.backoff_until.is_some_and(|until| until > Utc::now()) {
            let done = event(
                "backoff",
                0,
                None,
                false,
                Some("waiting for the GitHub rate limit to reset".to_owned()),
            );
            self.emit(&done);
            return Ok(done);
        }

        let Some(mode) =
            storage::repository_mode(&inner.pool, &inner.account_id, record.generation).await?
        else {
            return Ok(event("cancelled", 0, None, false, None));
        };
        let mut pass = Pass {
            started: Utc::now(),
            include_history: manual || requested,
            repo_ids: Vec::new(),
            prs_at: None,
            issues_complete: false,
            cost: schedule::Cost::default(),
            mode,
            token: Zeroizing::new(String::new()),
            generation: record.generation,
            budget,
            complete: true,
            report: CoverageReport::default(),
            processed: 0,
            total: None,
            backoff: None,
        };
        pass.budget.backoff_until = None;
        let (result, cost) = schedule::measure(Box::pin(self.sync_pass(&record, &mut pass))).await;
        cost.report(&inner.metrics);
        pass.cost = cost;
        self.finish(pass, result).await
    }

    /// Whether the connection the pass started with no longer exists.
    async fn is_superseded(&self, generation: i64) -> anyhow::Result<bool> {
        let current =
            storage::load_encrypted_credentials(&self.inner.pool, &self.inner.account_id).await?;
        Ok(current.is_none_or(|c| c.generation != generation))
    }

    /// Ends a cancelled pass without recording a failure against the current connection.
    fn cancelled(&self, pass: &Pass) -> SyncStatusEvent {
        let done = event(
            "partial",
            pass.processed,
            pass.total,
            false,
            Some("sync cancelled".to_owned()),
        );
        self.inner.metrics.record_sync(SyncOutcome::Partial);
        self.emit(&done);
        done
    }

    #[allow(clippy::too_many_lines)]
    async fn finish(
        &self,
        mut pass: Pass,
        result: Result<(), PassError>,
    ) -> anyhow::Result<SyncStatusEvent> {
        let inner = &self.inner;
        if self.is_superseded(pass.generation).await? {
            return Ok(self.cancelled(&pass));
        }
        let (phase, outcome, message, failed) = match result {
            Ok(()) if pass.backoff.is_some() => {
                pass.budget.updated_at = Utc::now();
                let written = storage::upsert_rate_budget_guarded(
                    &inner.pool,
                    &inner.account_id,
                    pass.generation,
                    &pass.budget,
                )
                .await?;
                if !written && self.is_superseded(pass.generation).await? {
                    return Ok(self.cancelled(&pass));
                }
                ("backoff", SyncOutcome::Partial, pass.backoff.take(), false)
            }
            Ok(()) if pass.mode == "pending" && pass.complete => {
                self.clear_error().await;
                let ready = event("repositories", 0, None, false, None);
                self.emit(&ready);
                return Ok(ready);
            }
            Ok(()) if pass.complete => ("done", SyncOutcome::Ok, None, false),
            Ok(()) => (
                "partial",
                SyncOutcome::Partial,
                Some("some GitHub data could not be read".to_owned()),
                false,
            ),
            Err(PassError::Cancelled) => {
                storage::update_account_sync_status_guarded(
                    &inner.pool,
                    &inner.account_id,
                    pass.generation,
                    None,
                    false,
                )
                .await?;
                return Ok(self.cancelled(&pass));
            }
            Err(PassError::GitHub(GitHubError::RateLimited { retry_after_secs })) => {
                let secs = retry_after_secs
                    .unwrap_or(DEFAULT_BACKOFF_SECS)
                    .min(MAX_BACKOFF_SECS);
                let delta = i64::try_from(secs).ok().and_then(TimeDelta::try_seconds);
                pass.budget.backoff_until = delta.map(|d| Utc::now() + d);
                pass.budget.updated_at = Utc::now();
                let written = storage::upsert_rate_budget_guarded(
                    &inner.pool,
                    &inner.account_id,
                    pass.generation,
                    &pass.budget,
                )
                .await?;
                if !written && self.is_superseded(pass.generation).await? {
                    return Ok(self.cancelled(&pass));
                }
                (
                    "backoff",
                    SyncOutcome::Partial,
                    Some(format!("GitHub rate limit reached; retrying in {secs}s")),
                    false,
                )
            }
            Err(PassError::GitHub(GitHubError::RefreshRevoked)) => {
                let cleared = storage::clear_credentials_mark_reauth_if_generation(
                    &inner.pool,
                    &inner.account_id,
                    pass.generation,
                )
                .await?;
                if !cleared {
                    return Ok(self.cancelled(&pass));
                }
                (
                    "revoked",
                    SyncOutcome::Error,
                    Some(
                        "GitHub authorization expired or revoked; reconnect to resume syncing"
                            .to_owned(),
                    ),
                    true,
                )
            }
            Err(PassError::GitHub(GitHubError::Unauthorized)) => (
                "error",
                SyncOutcome::Error,
                Some("GitHub rejected the token (401); reconnect or rotate it".to_owned()),
                true,
            ),
            Err(PassError::GitHub(GitHubError::InvalidAppCredentials)) => (
                "error",
                SyncOutcome::Error,
                Some("GitHub App credentials were rejected; check the app settings".to_owned()),
                true,
            ),
            Err(PassError::GitHub(error)) => (
                "error",
                SyncOutcome::Error,
                Some(error.coverage_reason()),
                true,
            ),
            Err(PassError::Config(text)) => {
                ("error", SyncOutcome::Error, Some(text.to_owned()), true)
            }
            Err(PassError::Internal(error)) => {
                tracing::debug!(%error, "sync failed internally");
                (
                    "error",
                    SyncOutcome::Error,
                    Some("local storage or internal error".to_owned()),
                    true,
                )
            }
        };

        let coverage = phase == "done";
        let revoked = phase == "revoked";
        // Clearing revoked credentials has already advanced the generation by one.
        let generation = if revoked {
            pass.generation.saturating_add(1)
        } else {
            pass.generation
        };
        let now = Utc::now();
        // Failed and interrupted passes drop coverage but keep the last sync time.
        let succeeded = pass.mode != "pending" && matches!(phase, "done" | "partial");
        if !revoked {
            let written = storage::update_account_sync_status_guarded(
                &inner.pool,
                &inner.account_id,
                generation,
                succeeded.then_some(now),
                coverage,
            )
            .await?;
            if !written && self.is_superseded(pass.generation).await? {
                return Ok(self.cancelled(&pass));
            }
        }
        let previous = storage::get_sync_cursor(&inner.pool, &inner.account_id, CURSOR_SCOPE)
            .await?
            .and_then(|cursor| cursor.1);
        let success = if succeeded { Some(now) } else { previous };
        let written = storage::upsert_sync_cursor_guarded(
            &inner.pool,
            &inner.account_id,
            generation,
            CURSOR_SCOPE,
            None,
            success,
            coverage,
            message.as_deref(),
        )
        .await?;
        if !written {
            return Ok(self.cancelled(&pass));
        }

        if phase == "backoff" {
            pass.report.add(
                "Rate limit",
                None,
                None,
                None,
                format!(
                    "Sync paused after {} of {} repositories.",
                    pass.processed,
                    pass.total
                        .map_or_else(|| "an unknown number of".to_owned(), |n| n.to_string())
                ),
            );
        }
        if !revoked && pass.mode != "pending" {
            inner.timeline.lock().await.finish(&pass, now, coverage);
        }
        inner.metrics.record_sync(outcome);
        // `generation`, not `pass.generation`: revocation has already advanced it, and that
        // message must stay visible.
        *inner.last_error.lock().await = message.as_ref().map(|message| SyncFailure {
            generation,
            message: message.clone(),
            report: if revoked {
                CoverageReport::default()
            } else {
                pass.report
            },
        });

        let done = event(phase, pass.processed, pass.total, coverage, message);
        self.emit(&done);
        if failed {
            return Err(anyhow!(
                done.message.unwrap_or_else(|| "sync failed".to_owned())
            ));
        }
        Ok(done)
    }

    /// Fails when the pass must not continue.
    async fn ensure_current(&self, pass: &Pass) -> Result<(), PassError> {
        if self.inner.stopping.load(Ordering::Acquire)
            || self.is_superseded(pass.generation).await?
        {
            return Err(PassError::Cancelled);
        }
        Ok(())
    }

    async fn persist_budget(
        &self,
        pass: &mut Pass,
        newer: &RateBudgetView,
    ) -> Result<(), PassError> {
        merge_budget(&mut pass.budget, newer);
        let written = storage::upsert_rate_budget_guarded(
            &self.inner.pool,
            &self.inner.account_id,
            pass.generation,
            &pass.budget,
        )
        .await?;
        still_current(written)
    }

    /// Returns refreshed credentials of this connection that are still unsaved, after trying to
    /// save them again.
    async fn unsaved_rotation(
        &self,
        generation: i64,
    ) -> Result<Option<EncryptedCredentialRecord>, PassError> {
        let inner = &self.inner;
        let mut pending = inner.pending_rotation.lock().await;
        let Some((_, record)) = pending.clone().filter(|(owner, _)| *owner == generation) else {
            return Ok(None);
        };
        match storage::rotate_encrypted_credentials(
            &inner.pool,
            &inner.account_id,
            generation,
            &record,
        )
        .await
        {
            Ok(written) => {
                *pending = None;
                still_current(written)?;
            }
            Err(error) => tracing::warn!(%error, "refreshed credentials are still unsaved"),
        }
        Ok(Some(record))
    }

    /// Saves refreshed credentials, retrying database errors. If they still cannot be saved they
    /// are kept in memory, because GitHub has already invalidated the stored refresh token.
    async fn save_rotation(&self, updated: EncryptedCredentialRecord) -> Result<(), PassError> {
        let inner = &self.inner;
        let mut delays = ROTATION_RETRY_DELAYS_MS.into_iter();
        loop {
            let attempt = storage::rotate_encrypted_credentials(
                &inner.pool,
                &inner.account_id,
                updated.generation,
                &updated,
            )
            .await;
            match attempt {
                Ok(written) => {
                    *inner.pending_rotation.lock().await = None;
                    return still_current(written);
                }
                Err(error) => {
                    let Some(millis) = delays.next() else {
                        *inner.pending_rotation.lock().await = Some((updated.generation, updated));
                        return Err(error.into());
                    };
                    tracing::warn!(%error, "saving refreshed credentials failed; retrying");
                    tokio::time::sleep(Duration::from_millis(millis)).await;
                }
            }
        }
    }

    /// Decrypts the credentials and refreshes an expiring GitHub App token.
    async fn access_token(
        &self,
        record: &EncryptedCredentialRecord,
        pass: &mut Pass,
    ) -> Result<(), PassError> {
        let inner = &self.inner;
        let key = inner
            .master_key
            .as_ref()
            .ok_or(PassError::Config("master key is not configured"))?;
        let unsaved = self.unsaved_rotation(pass.generation).await?;
        let record = unsaved.as_ref().unwrap_or(record);
        let blob = EncryptedBlob {
            nonce_b64: record.nonce_b64.clone(),
            ciphertext_b64: record.ciphertext_b64.clone(),
        };
        let mut credentials =
            key.decrypt_credentials(&inner.account_id, &record.auth_mode, &blob)?;

        let deadline = Utc::now() + TimeDelta::minutes(REFRESH_MARGIN_MINUTES);
        let expiring = record.auth_mode == "github_app"
            && record.access_expires_at.is_some_and(|at| at <= deadline);
        if !expiring {
            pass.token = Zeroizing::new(std::mem::take(&mut credentials.access_token));
            return Ok(());
        }

        let app = if let Some(app) = &inner.github_app {
            app.clone()
        } else {
            if !inner.github.supports_manifest() {
                return Err(PassError::Config(
                    "GitHub App registration requires GitHub.com",
                ));
            }
            crate::manifest::load(&inner.pool, &inner.account_id, key)
                .await?
                .ok_or(PassError::Config("GitHub App is not configured"))?
                .into_config()
        };
        let old_refresh = credentials
            .refresh_token
            .as_deref()
            .ok_or(PassError::Config(
                "GitHub refresh token is missing; connect again",
            ))?;
        let tokens = inner.github.refresh_user_token(&app, old_refresh).await?;
        let next = StoredCredentials {
            access_token: tokens.access_token.as_str().to_owned(),
            refresh_token: tokens
                .refresh_token
                .as_ref()
                .map(|t| t.as_str().to_owned())
                .or_else(|| credentials.refresh_token.clone()),
        };
        let encrypted = key.encrypt_credentials(&inner.account_id, &record.auth_mode, &next)?;
        let updated = EncryptedCredentialRecord {
            auth_mode: record.auth_mode.clone(),
            nonce_b64: encrypted.nonce_b64,
            ciphertext_b64: encrypted.ciphertext_b64,
            access_expires_at: tokens.access_expires_at,
            refresh_expires_at: tokens.refresh_expires_at.or(record.refresh_expires_at),
            updated_at: Utc::now(),
            generation: pass.generation,
        };
        // GitHub has already rotated the tokens, so they are saved even during shutdown.
        // The generation condition keeps removed or replaced credentials untouched.
        self.save_rotation(updated).await?;
        pass.token = tokens.access_token;
        Ok(())
    }

    async fn included_repos(
        &self,
    ) -> Result<Vec<(String, String, String, Option<String>)>, PassError> {
        let rows = sqlx::query(
            "SELECT r.id, r.owner, r.name, r.default_branch FROM repositories r
             JOIN repo_scopes s ON s.account_id = r.account_id AND s.repo_id = r.id
             WHERE r.account_id = ?1 AND s.included = 1 ORDER BY r.id",
        )
        .bind(&self.inner.account_id)
        .fetch_all(&self.inner.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok((
                    row.try_get("id")?,
                    row.try_get("owner")?,
                    row.try_get("name")?,
                    row.try_get("default_branch")?,
                ))
            })
            .collect()
    }

    /// Stores pull requests of possibly external repositories, one transaction per repository.
    async fn store_external(&self, pass: &Pass, items: Vec<ExternalPr>) -> Result<(), PassError> {
        let inner = &self.inner;
        let now = Utc::now();
        let mut batches: BTreeMap<String, Vec<SyncedPrInput>> = BTreeMap::new();
        for item in items {
            if !batches.contains_key(&item.repo.id) {
                let written = storage::ensure_repo_placeholder_guarded(
                    &inner.pool,
                    &inner.account_id,
                    pass.generation,
                    &item.repo,
                    now,
                )
                .await?;
                still_current(written)?;
            }
            batches.entry(item.repo.id).or_default().push(item.pr);
        }
        for batch in batches.values() {
            let written = storage::upsert_synced_pr_batch_guarded(
                &inner.pool,
                &inner.account_id,
                pass.generation,
                batch,
                now,
            )
            .await?;
            still_current(written.is_some())?;
        }
        Ok(())
    }

    async fn discover(&self, pass: &mut Pass, login: &str) -> Result<(), PassError> {
        let inner = &self.inner;
        let unknown_branch: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM repositories r JOIN repo_scopes s
             ON s.account_id = r.account_id AND s.repo_id = r.id
             WHERE r.account_id = ?1 AND s.included = 1 AND r.default_branch IS NULL)",
        )
        .bind(&inner.account_id)
        .fetch_one(&inner.pool)
        .await?;
        let etag = if unknown_branch {
            None
        } else {
            storage::get_etag(&inner.pool, &inner.account_id, ETAG_KEY).await?
        };
        match inner
            .github
            .discover_repos(&pass.token, etag.as_deref())
            .await?
        {
            RepoDiscoveryResult::NotModified { rate_budget } => {
                self.persist_budget(pass, &rate_budget).await?;
            }
            RepoDiscoveryResult::Loaded {
                repos,
                report,
                etag,
                complete,
                rate_budget,
            } => {
                self.persist_budget(pass, &rate_budget).await?;
                self.ensure_current(pass).await?;
                let written = storage::upsert_discovered_repos_guarded(
                    &inner.pool,
                    &inner.account_id,
                    pass.generation,
                    login,
                    &repos,
                    complete,
                    ETAG_KEY,
                    etag.as_deref(),
                    Utc::now(),
                )
                .await?;
                still_current(written.is_some())?;
                pass.complete &= complete;
                pass.report.extend(report);
            }
        }
        Ok(())
    }

    async fn mark_artifacts_unknown(
        &self,
        pass: &Pass,
        candidate: &ArtifactRefreshCandidate,
        checked_at: DateTime<Utc>,
    ) -> Result<(), PassError> {
        let written = storage::mark_pr_artifacts_unknown_guarded(
            &self.inner.pool,
            &self.inner.account_id,
            pass.generation,
            &candidate.pr_id,
            &candidate.head_sha,
            checked_at,
        )
        .await?;
        still_current(written)
    }

    /// Refreshes artifact metadata for a bounded batch of open pull requests.
    #[allow(clippy::too_many_lines)]
    async fn refresh_artifacts(&self, pass: &mut Pass) -> Result<(), PassError> {
        let inner = &self.inner;
        if !inner.artifacts_enabled || rest_reserve_reached(pass) {
            return Ok(());
        }
        let backoff_until = *inner.artifacts_backoff_until.lock().await;
        if backoff_until
            .is_some_and(|(owner, until)| owner == pass.generation && until > Utc::now())
        {
            return Ok(());
        }
        let candidates = storage::list_prs_needing_artifact_refresh(
            &inner.pool,
            &inner.account_id,
            Utc::now() - TimeDelta::minutes(ARTIFACT_STALE_MINUTES),
            ARTIFACT_BATCH_LIMIT,
        )
        .await?;
        for candidate in candidates {
            self.ensure_current(pass).await?;
            if rest_reserve_reached(pass) {
                break;
            }
            // Taken before the fetch, so artifacts published meanwhile are not skipped.
            let fetched_at = Utc::now();
            let mut budget = pass.budget.clone();
            let timed = tokio::time::timeout(
                ARTIFACT_PR_TIMEOUT,
                inner.github.fetch_pr_artifacts(
                    &pass.token,
                    &candidate.owner,
                    &candidate.repo_name,
                    candidate.number,
                    &candidate.head_sha,
                    &candidate.pr_id,
                    &mut budget,
                ),
            )
            .await;
            let Ok(fetched) = timed else {
                self.persist_budget(pass, &budget).await?;
                tracing::warn!("PR artifact metadata fetch timed out");
                self.mark_artifacts_unknown(pass, &candidate, fetched_at)
                    .await?;
                continue;
            };
            // A failed fetch still reports the REST budget it observed.
            if fetched.is_err() {
                self.persist_budget(pass, &budget).await?;
            }
            match fetched {
                Ok(PrArtifactsFetch::Loaded {
                    versions,
                    complete,
                    rate_budget,
                }) => {
                    self.persist_budget(pass, &rate_budget).await?;
                    let written = storage::upsert_pr_artifacts_guarded(
                        &inner.pool,
                        &inner.account_id,
                        pass.generation,
                        &candidate.pr_id,
                        &candidate.head_sha,
                        &versions,
                        complete,
                        fetched_at,
                    )
                    .await?;
                    still_current(written)?;
                }
                Ok(PrArtifactsFetch::HeadChanged { rate_budget }) => {
                    self.persist_budget(pass, &rate_budget).await?;
                }
                Ok(PrArtifactsFetch::Unavailable { rate_budget }) => {
                    self.persist_budget(pass, &rate_budget).await?;
                    self.mark_artifacts_unknown(pass, &candidate, fetched_at)
                        .await?;
                }
                // Artifacts are optional: never fail or back off the completed core sync.
                Err(error) if is_fatal(&error) => {
                    if let GitHubError::RateLimited { retry_after_secs } = error {
                        let secs = retry_after_secs
                            .unwrap_or(DEFAULT_BACKOFF_SECS)
                            .clamp(1, MAX_BACKOFF_SECS);
                        let delta = TimeDelta::seconds(i64::try_from(secs).unwrap_or(60));
                        let until = Utc::now() + delta;
                        merge_backoff(
                            &mut *inner.artifacts_backoff_until.lock().await,
                            pass.generation,
                            until,
                        );
                    }
                    self.mark_artifacts_unknown(pass, &candidate, fetched_at)
                        .await?;
                    tracing::warn!(%error, "stopping optional artifact refresh");
                    break;
                }
                Err(error) => {
                    tracing::warn!(%error, "PR artifact metadata fetch failed");
                    self.mark_artifacts_unknown(pass, &candidate, fetched_at)
                        .await?;
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    async fn sync_pass(
        &self,
        record: &EncryptedCredentialRecord,
        pass: &mut Pass,
    ) -> Result<(), PassError> {
        let inner = &self.inner;
        still_current(
            storage::set_issues_complete(&inner.pool, &inner.account_id, pass.generation, false)
                .await?,
        )?;

        self.access_token(record, pass).await?;

        let (viewer, budget) = inner.github.fetch_viewer(&pass.token).await?;
        self.ensure_current(pass).await?;
        let written = storage::update_account_identity_guarded(
            &inner.pool,
            &inner.account_id,
            pass.generation,
            &viewer.id,
            &viewer.login,
            viewer.name.as_deref(),
            viewer.avatar_url.as_deref(),
            &record.auth_mode,
        )
        .await?;
        still_current(written)?;
        self.persist_budget(pass, &budget).await?;

        self.discover(pass, &viewer.login).await?;
        let discovery_complete = pass.complete;
        // The worker is also started by login, the timer and manual refresh.
        // None of those paths may import a PR until the first choice is saved.
        if pass.mode == "pending" {
            return Ok(());
        }

        let mut repos = self.included_repos().await?;
        pass.repo_ids = repos.iter().map(|r| r.0.clone()).collect();
        pass.include_history |=
            inner
                .timeline
                .lock()
                .await
                .history_due(pass.generation, pass.started, &pass.repo_ids);
        let closed_since = pass
            .include_history
            .then(|| Utc::now() - TimeDelta::days(CLOSED_WINDOW_DAYS));
        let allowed: Option<HashSet<String>> = match pass.mode.as_str() {
            "automatic" => None,
            "selected" => {
                let unavailable: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM selected_repositories chosen
                     LEFT JOIN repo_scopes s ON chosen.account_id = s.account_id AND chosen.repo_id = s.repo_id
                     LEFT JOIN repositories r ON chosen.account_id = r.account_id AND chosen.repo_id = r.id
                     WHERE chosen.account_id = ?1 AND (coalesce(s.included, 0) = 0
                        OR r.id IS NULL OR r.missing_discovery_count > 0))",
                )
                .bind(&inner.account_id)
                .fetch_one(&inner.pool)
                .await?;
                if repos.is_empty() || unavailable {
                    pass.complete = false;
                    pass.report.add(
                        "Repositories",
                        None,
                        None,
                        None,
                        "One or more selected repositories are unavailable.",
                    );
                }
                Some(repos.iter().map(|(id, _, _, _)| id.clone()).collect())
            }
            _ => return Err(PassError::Config("Unknown repository selection")),
        };
        let total = u64::try_from(repos.len()).unwrap_or(u64::MAX);
        pass.total = Some(total);
        // Resume where the previous pass stopped, so tail repositories are not starved.
        if !repos.is_empty() {
            let start = inner.repo_cursor.load(Ordering::Relaxed) % repos.len();
            repos.rotate_left(start);
            inner.repo_cursor.store(start, Ordering::Relaxed);
        }

        let mut seen: HashSet<String> = HashSet::new();
        let mut missing: BTreeSet<String> = BTreeSet::new();
        // Authored pull requests go first, so a long repository list cannot starve My PRs.
        // The repository scans below add the maintainer role and dependencies to them.
        if reserve_reached(pass) {
            return Ok(());
        }
        self.ensure_current(pass).await?;
        // A selected repository scan already records both roles. Never fetch
        // account-wide authored PRs or search results in that mode.
        if allowed.is_none() {
            missing
                .extend(storage::list_open_authored_pr_ids(&inner.pool, &inner.account_id).await?);
            let authored = inner
                .github
                .fetch_authored_prs(&pass.token, &viewer.id, closed_since)
                .await;
            match authored {
                Ok(result) => {
                    self.persist_budget(pass, &result.rate_budget).await?;
                    self.ensure_current(pass).await?;
                    pass.complete &= result.complete;
                    pass.report.extend(result.report);
                    seen.extend(result.items.iter().map(|item| item.pr.id.clone()));
                    self.store_external(pass, result.items).await?;
                }
                Err(error) if is_fatal(&error) => return Err(error.into()),
                Err(error) => {
                    tracing::warn!(%error, "authored pull request sync failed");
                    pass.report
                        .add("My PRs", None, None, None, error.coverage_reason());
                    pass.complete = false;
                }
            }
        }
        let mut consecutive_forbidden: u32 = 0;
        for (repo_id, owner, name, default_branch) in repos {
            self.ensure_current(pass).await?;
            if reserve_reached(pass) {
                return Ok(());
            }
            let open_before =
                storage::list_open_pr_ids_for_repo(&inner.pool, &inner.account_id, &repo_id)
                    .await?;
            let fetched = inner
                .github
                .fetch_repo_prs(
                    &pass.token,
                    &owner,
                    &name,
                    &repo_id,
                    &viewer.id,
                    closed_since,
                    default_branch.as_deref(),
                )
                .await;
            match fetched {
                Ok(mut result) => {
                    consecutive_forbidden = 0;
                    self.persist_budget(pass, &result.rate_budget).await?;
                    self.ensure_current(pass).await?;
                    if closed_since.is_none()
                        && let Some(branch) = default_branch.as_deref()
                    {
                        storage::carry_deleted_branches(
                            &inner.pool,
                            &inner.account_id,
                            &repo_id,
                            branch,
                            &mut result.prs,
                        )
                        .await?;
                    }
                    // Native stacks are optional enrichment: fetched and stored before the PR batch so
                    // a dissolved or closed stack clears before dependency edges are inserted.
                    let stacks_key = format!("repo_stacks:{repo_id}");
                    let stacks_reserve_reached = rest_reserve_reached(pass);
                    if stacks_reserve_reached {
                        if storage::repo_has_stored_stacks(&inner.pool, &inner.account_id, &repo_id)
                            .await?
                        {
                            // Confirmed stacks exist but no REST budget is left to refresh them.
                            let marked = storage::mark_repo_stacks_incomplete_guarded(
                                &inner.pool,
                                &inner.account_id,
                                pass.generation,
                                &repo_id,
                                &stacks_key,
                            )
                            .await?;
                            still_current(marked)?;
                        }
                        pass.complete = false;
                        pass.report.add(
                            "Stacks",
                            Some(&format!("{owner}/{name}")),
                            None,
                            None,
                            "REST rate budget reserve reached",
                        );
                    }
                    if !stacks_reserve_reached {
                        let stacks_etag =
                            storage::get_etag(&inner.pool, &inner.account_id, &stacks_key).await?;
                        let mut stack_budget = pass.budget.clone();
                        match inner
                            .github
                            .fetch_repo_stacks(
                                &pass.token,
                                &owner,
                                &name,
                                stacks_etag.as_deref(),
                                &mut stack_budget,
                            )
                            .await
                        {
                            Err(error) => {
                                // Persist any observed REST headers before handling the error.
                                self.persist_budget(pass, &stack_budget).await?;
                                // Stored stacks survive a failing request but are marked
                                // incomplete; only a fatal error aborts the repository sync.
                                let marked = storage::mark_repo_stacks_incomplete_guarded(
                                    &inner.pool,
                                    &inner.account_id,
                                    pass.generation,
                                    &repo_id,
                                    &stacks_key,
                                )
                                .await?;
                                still_current(marked)?;
                                if crate::github::is_fatal(&error) {
                                    return Err(error.into());
                                }
                                pass.complete = false;
                                pass.report.add(
                                    "Stacks",
                                    Some(&format!("{owner}/{name}")),
                                    None,
                                    None,
                                    error.coverage_reason(),
                                );
                            }
                            Ok(RepoStacksFetch::NotModified { rate_budget }) => {
                                self.persist_budget(pass, &rate_budget).await?;
                                let ok = storage::reconcile_repo_stacks_not_modified_guarded(
                                    &inner.pool,
                                    &inner.account_id,
                                    pass.generation,
                                    &repo_id,
                                )
                                .await?;
                                still_current(ok)?;
                            }
                            Ok(RepoStacksFetch::NotFound { rate_budget }) => {
                                self.persist_budget(pass, &rate_budget).await?;
                                if storage::repo_has_stored_stacks(
                                    &inner.pool,
                                    &inner.account_id,
                                    &repo_id,
                                )
                                .await?
                                {
                                    // The endpoint went away while stacks are already confirmed:
                                    // keep them, but never let them pass for a complete read.
                                    let marked = storage::mark_repo_stacks_incomplete_guarded(
                                        &inner.pool,
                                        &inner.account_id,
                                        pass.generation,
                                        &repo_id,
                                        &stacks_key,
                                    )
                                    .await?;
                                    still_current(marked)?;
                                    pass.complete = false;
                                    pass.report.add(
                                        "Stacks",
                                        Some(&format!("{owner}/{name}")),
                                        None,
                                        None,
                                        "stacks endpoint returned 404 or 410 while confirmed stacks exist",
                                    );
                                } else {
                                    let ok = storage::replace_repo_stacks_guarded(
                                        &inner.pool,
                                        &inner.account_id,
                                        pass.generation,
                                        &repo_id,
                                        &[],
                                        &stacks_key,
                                        None,
                                        true,
                                        Utc::now(),
                                    )
                                    .await?;
                                    still_current(ok.is_some())?;
                                }
                            }
                            Ok(RepoStacksFetch::Loaded {
                                stacks,
                                etag,
                                complete,
                                rate_budget,
                            }) => {
                                self.persist_budget(pass, &rate_budget).await?;
                                let ok = storage::replace_repo_stacks_guarded(
                                    &inner.pool,
                                    &inner.account_id,
                                    pass.generation,
                                    &repo_id,
                                    &stacks,
                                    &stacks_key,
                                    etag.as_deref(),
                                    complete,
                                    Utc::now(),
                                )
                                .await?;
                                still_current(ok.is_some())?;
                                if !complete {
                                    pass.complete = false;
                                    pass.report.add(
                                        "Stacks",
                                        Some(&format!("{owner}/{name}")),
                                        None,
                                        None,
                                        "stack pagination was truncated",
                                    );
                                }
                            }
                            Ok(RepoStacksFetch::Unavailable {
                                rate_budget,
                                report,
                            }) => {
                                self.persist_budget(pass, &rate_budget).await?;
                                let ok = storage::mark_repo_stacks_incomplete_guarded(
                                    &inner.pool,
                                    &inner.account_id,
                                    pass.generation,
                                    &repo_id,
                                    &stacks_key,
                                )
                                .await?;
                                still_current(ok)?;
                                pass.complete = false;
                                pass.report.extend(report);
                            }
                        }
                    }
                    let written = storage::upsert_synced_pr_batch_guarded(
                        &inner.pool,
                        &inner.account_id,
                        pass.generation,
                        &result.prs,
                        Utc::now(),
                    )
                    .await?;
                    still_current(written.is_some())?;
                    pass.complete &= result.complete;
                    pass.report.extend(result.report);
                    seen.extend(result.prs.into_iter().map(|pr| pr.id));
                    missing.extend(open_before);
                }
                Err(error) if is_fatal(&error) => return Err(error.into()),
                Err(error) => {
                    tracing::warn!(%error, "repository sync failed");
                    pass.report.add(
                        "Maintainer",
                        Some(&format!("{owner}/{name}")),
                        None,
                        None,
                        error.coverage_reason(),
                    );
                    pass.complete = false;
                    if matches!(error, GitHubError::Forbidden) {
                        consecutive_forbidden = consecutive_forbidden.saturating_add(1);
                    } else {
                        consecutive_forbidden = 0;
                    }
                    // Node reconciliation detects lost access to these.
                    missing.extend(open_before);
                }
            }
            inner.repo_cursor.fetch_add(1, Ordering::Relaxed);
            pass.processed += 1;
            self.emit(&event("syncing", pass.processed, pass.total, false, None));
            if consecutive_forbidden >= MAX_CONSECUTIVE_FORBIDDEN {
                // Repeated 403s without rate limit headers are treated as a secondary limit.
                pass.budget.backoff_until =
                    Some(Utc::now() + TimeDelta::seconds(FORBIDDEN_BACKOFF_SECS));
                pass.backoff = Some(format!(
                    "GitHub repeatedly refused access; retrying in {FORBIDDEN_BACKOFF_SECS}s"
                ));
                return Ok(());
            }
        }

        let unseen: Vec<String> = missing
            .into_iter()
            .filter(|id| !seen.contains(id))
            .collect();
        if !unseen.is_empty() {
            self.ensure_current(pass).await?;
            if reserve_reached(pass) {
                return Ok(());
            }
            let reconciled = inner
                .github
                .reconcile_open_nodes(&pass.token, &viewer.id, &unseen)
                .await;
            match reconciled {
                Ok(result) => {
                    self.persist_budget(pass, &result.rate_budget).await?;
                    self.ensure_current(pass).await?;
                    pass.complete &= result.complete;
                    pass.report.extend(result.report);
                    // A reconciled PR may have moved outside the selection.
                    let mut items = result.items;
                    let mut removed = result.revoked_or_missing_ids;
                    if let Some(ids) = &allowed {
                        items.retain(|item| {
                            let keep = ids.contains(&item.repo.id);
                            if !keep {
                                removed.push(item.pr.id.clone());
                            }
                            keep
                        });
                    }
                    // A PR still open here was beyond a scan bound.
                    for item in &items {
                        if item.pr.state == PrState::Open {
                            pass.complete = false;
                            pass.report.add(
                                "Reconciliation",
                                Some(&item.repo.full_name),
                                Some(item.pr.number),
                                None,
                                "An open pull request was missing from the queue scan.",
                            );
                        }
                    }
                    self.store_external(pass, items).await?;
                    for id in &removed {
                        let written = storage::delete_pr_guarded(
                            &inner.pool,
                            &inner.account_id,
                            pass.generation,
                            id,
                        )
                        .await?;
                        still_current(written)?;
                    }
                }
                Err(error) if is_fatal(&error) => return Err(error.into()),
                Err(error) => {
                    tracing::warn!(%error, "pull request reconciliation failed");
                    pass.report
                        .add("Reconciliation", None, None, None, error.coverage_reason());
                    pass.complete = false;
                }
            }
        }
        pass.prs_at = pass.complete.then(Utc::now);
        self.sync_issues(pass, &viewer.id, discovery_complete)
            .await?;
        if pass.backoff.is_some() {
            return Ok(());
        }
        // Artifacts are optional: an error or timeout never fails the completed core sync.
        match tokio::time::timeout(Duration::from_secs(60), self.refresh_artifacts(pass)).await {
            Ok(Ok(())) => {}
            // The core sync is complete; `finish` still discards a superseded pass.
            Ok(Err(PassError::Cancelled)) => return Ok(()),
            Ok(Err(_)) => tracing::warn!("optional artifact refresh failed"),
            Err(_) => tracing::warn!("optional artifact refresh timed out"),
        }
        Ok(())
    }

    /// Spawns the periodic background worker; it stops when `shutdown` becomes `true`.
    #[must_use]
    pub fn spawn(&self, mut shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        let coordinator = self.clone();
        tokio::spawn(async move {
            let inner = &coordinator.inner;
            let mut first = true;
            let mut failed = false;
            loop {
                if *shutdown.borrow() {
                    break;
                }
                if !first && (!inner.pending.load(Ordering::SeqCst) || coordinator.is_running()) {
                    let delay = match schedule::snapshot(
                        &inner.pool,
                        &inner.account_id,
                        Some(&coordinator),
                    )
                    .await
                    {
                        Ok(view) if failed => view.delay().max(Duration::from_secs(60)),
                        Ok(view) => view.delay().max(Duration::from_secs(1)),
                        Err(_) => inner.interval.max(Duration::from_secs(60)),
                    };
                    tokio::select! {
                        changed = shutdown.changed() => {
                            if changed.is_err() { break; }
                            continue;
                        }
                        () = inner.settings_notify.notified() => continue,
                        () = inner.notify.notified() => {
                            if !inner.pending.load(Ordering::SeqCst) { continue; }
                        }
                        () = tokio::time::sleep(delay) => {}
                    }
                }
                first = false;
                let run = coordinator.run_scheduled();
                tokio::pin!(run);
                let mut stop_now = false;
                let result = tokio::select! {
                    result = &mut run => Some(result),
                    () = async {
                        let _ = shutdown.wait_for(|stop| *stop).await;
                    } => {
                        stop_now = true;
                        None
                    }
                };
                let result = if let Some(result) = result {
                    result
                } else {
                    // Finish the current step so a rotated token is never lost.
                    if stop_now {
                        coordinator.inner.stopping.store(true, Ordering::Release);
                    }
                    run.await
                };
                failed = result.as_ref().map_or(true, |event| {
                    matches!(event.phase.as_str(), "cancelled" | "running")
                });
                if let Err(error) = result {
                    tracing::warn!(%error, "background sync failed");
                }
                if coordinator.inner.stopping.load(Ordering::Acquire) {
                    break;
                }
            }
        })
    }
}
