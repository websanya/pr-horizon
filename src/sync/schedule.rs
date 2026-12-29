//! Per-account scheduling. Only the user's chosen interval survives a restart.
use std::cell::RefCell;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};

use super::{Pass, RateBudgetView, SyncCoordinator};
use crate::telemetry::{AppMetrics, ReportedPointsKind};

const HISTORY_INTERVAL: TimeDelta = TimeDelta::hours(1);

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SyncSettingsPayload {
    mode: String,
    interval_seconds: i64,
}

impl SyncSettingsPayload {
    pub(crate) fn valid(&self) -> bool {
        matches!(self.mode.as_str(), "automatic" | "fixed")
            && (60..=86_400).contains(&self.interval_seconds)
    }
}

pub(crate) async fn save(
    pool: &SqlitePool,
    account_id: &str,
    settings: &SyncSettingsPayload,
) -> anyhow::Result<()> {
    sqlx::query("UPDATE accounts SET sync_mode = ?2, sync_interval_seconds = ?3 WHERE id = ?1")
        .bind(account_id)
        .bind(&settings.mode)
        .bind(settings.interval_seconds)
        .execute(pool)
        .await?;
    Ok(())
}

#[derive(Default, Serialize)]
pub(crate) struct SyncSettingsView {
    mode: String,
    interval_seconds: i64,
    effective_interval_seconds: i64,
    next_sync_at: Option<DateTime<Utc>>,
    prs_at: Option<DateTime<Utc>>,
    issues_at: Option<DateTime<Utc>>,
    history_at: Option<DateTime<Utc>>,
    last_cost: Option<i64>,
    history_cost: Option<i64>,
    included_history: Option<bool>,
}

impl SyncSettingsView {
    pub(super) fn delay(&self) -> Duration {
        self.next_sync_at.map_or_else(
            || Duration::from_secs(self.effective_interval_seconds.unsigned_abs()),
            |at| (at - Utc::now()).to_std().unwrap_or_default(),
        )
    }
}

#[derive(Default)]
pub(super) struct Timeline {
    generation: i64,
    started: Option<DateTime<Utc>>,
    prs_at: Option<DateTime<Utc>>,
    issues_at: Option<DateTime<Utc>>,
    history_at: Option<DateTime<Utc>>,
    last_full_start: Option<DateTime<Utc>>,
    repos: Vec<String>,
    included_history: Option<bool>,
    cost: Cost,
    open_estimate: i64,
    history_estimate: i64,
}

impl Timeline {
    pub(super) fn request_history(&mut self) {
        self.last_full_start = None;
    }

    pub(super) fn history_due(
        &self,
        generation: i64,
        now: DateTime<Utc>,
        repos: &[String],
    ) -> bool {
        self.generation != generation
            || self.repos != repos
            || self
                .last_full_start
                .is_none_or(|at| now - at >= HISTORY_INTERVAL)
    }

    pub(super) fn finish(&mut self, pass: &Pass, at: DateTime<Utc>, complete: bool) {
        if self.generation != pass.generation {
            *self = Self {
                generation: pass.generation,
                ..Self::default()
            };
        }
        self.started = Some(pass.started);
        self.included_history = Some(pass.include_history);
        self.cost = pass.cost;
        self.prs_at = pass.prs_at.or(self.prs_at);
        if pass.issues_complete {
            self.issues_at = Some(at);
        }
        if pass.include_history {
            // A partial history pass must be retried even if the previous one was recent.
            self.last_full_start = complete.then_some(pass.started);
            if complete {
                self.history_at = Some(at);
                self.repos.clone_from(&pass.repo_ids);
            }
        }
        let observed_open = self.cost.total - self.cost.history;
        if complete && self.cost.known() {
            self.open_estimate = observed_open;
            if pass.include_history {
                self.history_estimate = self.cost.history;
            }
        } else {
            // Partial pass or missing query cost: reported points are lower bounds only.
            self.open_estimate = self.open_estimate.max(observed_open);
            if pass.include_history {
                self.history_estimate = self.history_estimate.max(self.cost.history);
            }
        }
    }
}

pub(crate) async fn snapshot(
    pool: &SqlitePool,
    account_id: &str,
    sync: Option<&SyncCoordinator>,
) -> anyhow::Result<SyncSettingsView> {
    let sync = sync.filter(|s| s.inner.account_id == account_id);
    let fallback = sync.map_or(300, |s| {
        i64::try_from(s.inner.interval.as_secs()).unwrap_or(86_400)
    });
    let row = sqlx::query(
        "SELECT a.sync_mode, a.sync_interval_seconds, a.connection_generation, b.backoff_until
         FROM accounts a LEFT JOIN rate_budgets b ON b.account_id = a.id WHERE a.id = ?1",
    )
    .bind(account_id)
    .fetch_one(pool)
    .await?;
    let interval = row
        .try_get::<Option<i64>, _>("sync_interval_seconds")?
        .unwrap_or(fallback)
        .clamp(60, 86_400);
    let mut view = SyncSettingsView {
        mode: row.try_get("sync_mode")?,
        interval_seconds: interval,
        effective_interval_seconds: interval,
        ..SyncSettingsView::default()
    };
    let Some(sync) = sync else {
        return Ok(view);
    };
    let backoff = row
        .try_get::<Option<DateTime<Utc>>, _>("backoff_until")?
        .filter(|at| *at > Utc::now());
    view.next_sync_at = backoff;
    let timeline = sync.inner.timeline.lock().await;
    if timeline.generation != row.try_get::<i64, _>("connection_generation")? {
        return Ok(view);
    }
    let Some(started) = timeline.started else {
        return Ok(view);
    };
    if view.mode == "automatic" {
        view.effective_interval_seconds = timeline.recommend(interval);
    }
    view.next_sync_at =
        Some(started + TimeDelta::seconds(view.effective_interval_seconds)).max(backoff);
    view.prs_at = timeline.prs_at;
    view.issues_at = timeline.issues_at;
    view.history_at = timeline.history_at;
    view.included_history = timeline.included_history;
    if timeline.cost.known() {
        view.last_cost = Some(timeline.cost.total);
        view.history_cost = Some(timeline.cost.history);
    }
    Ok(view)
}

#[derive(Clone, Copy, Default)]
pub(super) struct Cost {
    total: i64,
    history: i64,
    requests: usize,
    reported: usize,
    remaining: Option<i64>,
    reset: Option<DateTime<Utc>>,
}

impl Cost {
    fn known(&self) -> bool {
        self.requests > 0 && self.requests == self.reported
    }

    pub(super) fn report(self, metrics: &AppMetrics) {
        metrics
            .record_graphql_reported_points(ReportedPointsKind::Total, self.total.unsigned_abs());
        metrics.record_graphql_reported_points(
            ReportedPointsKind::History,
            self.history.unsigned_abs(),
        );
    }
}

tokio::task_local! {
    static COST: RefCell<Cost>;
    static HISTORY: ();
}

pub(super) async fn measure<F: Future>(f: F) -> (F::Output, Cost) {
    COST.scope(RefCell::default(), async {
        let out = f.await;
        (out, COST.with(|c| *c.borrow()))
    })
    .await
}

pub(crate) async fn history<F: Future>(f: F) -> F::Output {
    HISTORY.scope((), f).await
}

pub(crate) fn begin_request() {
    let _ = COST.try_with(|cell| cell.borrow_mut().requests += 1);
}

pub(crate) fn record(budget: &RateBudgetView) {
    // Client calls outside the worker (e.g. login) are not part of a sync.
    let _ = COST.try_with(|cell| {
        let mut cost = cell.borrow_mut();
        if let Some(points) = budget.graphql_cost_last.filter(|n| *n >= 0) {
            cost.reported += 1;
            cost.total = cost.total.saturating_add(points);
            if HISTORY.try_with(|()| ()).is_ok() {
                cost.history = cost.history.saturating_add(points);
            }
        }
        // Different responses in one pass can refer to different quota windows.
        if let (Some(left), Some(reset)) = (budget.graphql_remaining, budget.graphql_reset_at) {
            let left = left.min(budget.graphql_limit.unwrap_or(left));
            let now = Utc::now();
            if reset > now
                && (cost.reset.is_none_or(|old| old <= now)
                    || cost.remaining.is_none_or(|old| left <= old))
            {
                cost.remaining = Some(left);
                cost.reset = Some(reset);
            }
        }
    });
}

impl Timeline {
    fn recommend(&self, minimum: i64) -> i64 {
        let (Some(start), Some(reset), Some(remaining)) =
            (self.started, self.cost.reset, self.cost.remaining)
        else {
            return minimum;
        };
        let window = (reset - start)
            .num_seconds()
            .saturating_add(1)
            .clamp(0, 86_400);
        let history_due = self
            .last_full_start
            .is_none_or(|at| reset - at >= HISTORY_INTERVAL);
        // An incomplete history will be retried on every pass until it succeeds.
        let retry = self.last_full_start.is_none();
        let history = if history_due && !retry {
            self.history_estimate
        } else {
            0
        };
        let estimate = if retry {
            self.open_estimate.saturating_add(self.history_estimate)
        } else {
            self.open_estimate
        };
        let available = remaining
            .saturating_sub(crate::github::GRAPHQL_BUDGET_RESERVE)
            .saturating_sub(history)
            .max(0);
        let passes = available / estimate.max(1);
        // Keep one share for the reset boundary and round the delay up.
        let divisor = passes.saturating_add(1);
        minimum.max(window.saturating_add(divisor - 1) / divisor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::empty_budget;

    fn quota(remaining: i64, reset: DateTime<Utc>, points: Option<i64>) {
        begin_request();
        record(&RateBudgetView {
            graphql_cost_last: points,
            graphql_remaining: Some(remaining),
            graphql_reset_at: Some(reset),
            ..empty_budget()
        });
    }

    #[tokio::test]
    async fn quota_and_reset_stay_paired_across_windows() {
        let now = Utc::now();
        let first = now + TimeDelta::minutes(10);
        let second = now + TimeDelta::minutes(30);
        let ((), cost) = measure(async {
            quota(420, first, Some(0));
            quota(4900, second, Some(3));
        })
        .await;
        assert_eq!((cost.remaining, cost.reset), (Some(420), Some(first)));
        let ((), cost) = measure(async {
            quota(210, now - TimeDelta::seconds(1), Some(1));
            quota(4900, second, Some(3));
        })
        .await;
        assert_eq!((cost.remaining, cost.reset), (Some(4900), Some(second)));
    }

    #[test]
    fn incomplete_history_budget_covers_every_retry() {
        let now = Utc::now();
        let mut t = Timeline {
            started: Some(now),
            open_estimate: 100,
            history_estimate: 500,
            cost: Cost {
                remaining: Some(1400),
                reset: Some(now + TimeDelta::seconds(3599)),
                ..Cost::default()
            },
            ..Timeline::default()
        };
        assert_eq!(t.recommend(60), 1200);
        t.last_full_start = Some(now);
        assert!(t.recommend(60) < 1200);
        t.request_history();
        assert!(t.history_due(t.generation, now, &[]));
    }

    fn sample(points: Option<i64>) {
        begin_request();
        record(&RateBudgetView {
            graphql_cost_last: points,
            ..empty_budget()
        });
    }

    #[tokio::test]
    async fn meter_attributes_only_history_requests_and_preserves_unknowns() {
        let ((), cost) = measure(async {
            sample(Some(10));
            history(async {
                sample(Some(3));
                sample(Some(12));
            })
            .await;
            sample(Some(7));
        })
        .await;
        assert!(cost.known());
        assert_eq!((cost.total, cost.history), (32, 15));
        let ((), missing) = measure(async {
            sample(None);
            sample(Some(5));
        })
        .await;
        assert!(!missing.known());
        let ((), failed) = measure(async {
            sample(Some(1));
            begin_request();
        })
        .await;
        assert!(!failed.known());
        let ((), zero) = measure(async {
            sample(Some(0));
        })
        .await;
        assert!(zero.known());
        assert_eq!(zero.total, 0);
    }

    #[test]
    fn auto_reserves_history_and_never_undershoots_the_minimum() {
        let now = Utc::now();
        let mut t = Timeline {
            started: Some(now),
            last_full_start: Some(now),
            open_estimate: 100,
            history_estimate: 300,
            cost: Cost {
                remaining: Some(500),
                reset: Some(now + TimeDelta::seconds(3599)),
                ..Cost::default()
            },
            ..Timeline::default()
        };
        assert_eq!(t.recommend(60), 900);
        assert_eq!(t.recommend(1800), 1800);
        t.last_full_start = Some(now - TimeDelta::minutes(10));
        assert_eq!(t.recommend(60), 3600);
        t.cost.reset = Some(now - TimeDelta::minutes(5));
        assert_eq!(t.recommend(60), 60);
    }

    #[test]
    fn history_reused_only_for_same_generation_and_repos_within_the_hour() {
        let now = Utc::now();
        let t = Timeline {
            generation: 3,
            last_full_start: Some(now),
            repos: vec!["a".into()],
            ..Timeline::default()
        };
        assert!(!t.history_due(3, now + TimeDelta::minutes(59), &t.repos));
        assert!(t.history_due(3, now + TimeDelta::hours(1), &t.repos));
        assert!(t.history_due(4, now, &t.repos));
        assert!(t.history_due(3, now, &[]));
    }
}
