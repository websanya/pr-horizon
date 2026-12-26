//! Latency budget on 5000 pull requests.
//!
//! The budget is meant for optimized builds: `cargo test --release --test perf_prs_5000 -- --nocapture`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::Utc;
use http_body_util::BodyExt;
use pr_horizon::demo::seed_demo_data;
use pr_horizon::http_api::{AppState, SyncState, build_router};
use pr_horizon::storage::init_pool;
use pr_horizon::telemetry::AppMetrics;
use serde_json::Value;
use tokio::sync::{Mutex, broadcast};
use tower::ServiceExt;

const ACCOUNT: &str = "perf-account";
const LIST_URI: &str = "/api/v1/prs?view=maintainer&limit=100";
const LIST_BUDGET_MS: f64 = if cfg!(debug_assertions) {
    1500.0
} else {
    150.0
};
const SECONDARY_BUDGET_MS: f64 = if cfg!(debug_assertions) {
    2500.0
} else {
    500.0
};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let nanos = Utc::now().timestamp_nanos_opt().unwrap_or_default();
        let path =
            std::env::temp_dir().join(format!("pr-horizon-perf-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // Best effort: a leftover temp directory must not fail a test.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn timed_get(router: &Router, uri: &str) -> (Duration, Value) {
    let request = Request::builder()
        .uri(uri)
        .body(Body::empty())
        .expect("build request");
    let started = Instant::now();
    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("router response");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("read body")
        .to_bytes();
    let elapsed = started.elapsed();
    assert_eq!(status, StatusCode::OK, "GET {uri}");
    (elapsed, serde_json::from_slice(&bytes).expect("json body"))
}

async fn measure(router: &Router, uri: &str, count: usize) -> Vec<f64> {
    let mut samples = Vec::with_capacity(count);
    for _ in 0..count {
        let (elapsed, _) = timed_get(router, uri).await;
        samples.push(elapsed.as_secs_f64() * 1000.0);
    }
    samples.sort_by(f64::total_cmp);
    samples
}

fn percentile(sorted: &[f64], percent: usize) -> f64 {
    let index = (sorted.len() * percent).div_ceil(100).saturating_sub(1);
    sorted[index]
}

#[tokio::test(flavor = "multi_thread")]
async fn list_and_analytics_stay_fast_on_5000_prs() {
    let dir = TempDir::new();
    let url = format!("sqlite://{}", dir.0.join("perf.db").display());
    let pool = init_pool(&url).await.expect("init pool");
    let stats = seed_demo_data(&pool, ACCOUNT, Some(5000), Utc::now())
        .await
        .expect("seed scale data");
    assert_eq!(stats.pull_requests, 5000);
    assert_eq!(stats.repositories, 100);

    let (event_tx, _) = broadcast::channel(16);
    let router = build_router(AppState {
        pool: pool.clone(),
        account_id: ACCOUNT.to_owned(),
        demo_mode: true,
        allow_non_loopback: false,
        has_local_auth: false,
        bound_host: None,
        csp_header: "default-src 'self'".to_owned(),
        metrics: Arc::new(AppMetrics::new()),
        event_tx,
        started_at: Instant::now(),
        sync_state: Arc::new(Mutex::new(SyncState::default())),
    });

    for _ in 0..5 {
        let (_, list) = timed_get(&router, LIST_URI).await;
        assert_eq!(list["items"].as_array().map(Vec::len), Some(100));
    }

    let samples = measure(&router, LIST_URI, 50).await;
    let p50 = percentile(&samples, 50);
    let p95 = percentile(&samples, 95);
    let p99 = percentile(&samples, 99);
    println!("GET {LIST_URI}: p50={p50:.3} ms p95={p95:.3} ms p99={p99:.3} ms");
    assert!(p95 <= LIST_BUDGET_MS, "list p95 {p95:.3} ms exceeds budget");

    let search_uri = "/api/v1/prs?view=maintainer&q=retry&limit=100";
    let (_, found) = timed_get(&router, search_uri).await;
    assert!(found["filtered_total"].as_u64().is_some_and(|n| n > 0));

    for uri in [search_uri, "/api/v1/analytics?days=90"] {
        let samples = measure(&router, uri, 10).await;
        let p95 = percentile(&samples, 95);
        println!("GET {uri}: p95={p95:.3} ms");
        assert!(p95 <= SECONDARY_BUDGET_MS, "{uri} p95 {p95:.3} ms");
    }
    pool.close().await;
}
