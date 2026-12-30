//! Lazy CI detail loading against a synthetic GitHub.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, TimeDelta, Utc};
use pr_horizon::auth::MasterKey;
use pr_horizon::domain::{Mergeability, PrState, RepoPermission};
use pr_horizon::github::{GitHubClient, GitHubConfig, OAuthTokenSet, ViewerProfile, empty_budget};
use pr_horizon::http_api::{
    AppState, P1Services, SyncState, build_router_with_services, store_github_connection,
};
use pr_horizon::storage::{self, DiscoveredRepoInput, SyncedCheckInput, SyncedPrInput};
use pr_horizon::sync::SyncCoordinator;
use pr_horizon::telemetry::AppMetrics;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tower::ServiceExt;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};
use zeroize::Zeroizing;

const ACCOUNT: &str = "local";
const PR: &str = "PR_1";
const CHECKS: &str = "/api/v1/prs/PR_1/checks";
const REFRESH: &str = "/api/v1/prs/PR_1/checks?refresh=true";
const RUN_PATH: &str = "/repos/acme/app/actions/runs/101";

struct Harness {
    pool: SqlitePool,
    server: MockServer,
    app: Router,
    key: MasterKey,
}

fn head() -> String {
    "a".repeat(40)
}

fn ago(seconds: i64) -> String {
    (Utc::now() - TimeDelta::seconds(seconds)).to_rfc3339()
}

async fn connect(pool: &SqlitePool, key: &MasterKey) {
    let viewer = ViewerProfile {
        id: "U_1".into(),
        login: "octo".into(),
        name: None,
        avatar_url: None,
    };
    let tokens = OAuthTokenSet {
        access_token: Zeroizing::new("synthetic-token".into()),
        refresh_token: None,
        access_expires_at: None,
        refresh_expires_at: None,
    };
    store_github_connection(
        pool,
        ACCOUNT,
        key,
        "pat",
        &viewer,
        &tokens,
        &empty_budget(),
        true,
    )
    .await
    .unwrap();
}

fn seeded_pr() -> SyncedPrInput {
    let now = Utc::now();
    let check = SyncedCheckInput {
        id: format!("{PR}:check:2001"),
        head_sha: head(),
        name: "build".into(),
        provider: "github-actions".into(),
        status: "in_progress".into(),
        conclusion: None,
        is_required: None,
        attempt: 1,
        details_url: Some("https://github.com/acme/app/actions/runs/101/job/2001".into()),
        started_at: Some(now),
        completed_at: None,
    };
    SyncedPrInput {
        id: PR.into(),
        base_repo_id: "R_app".into(),
        number: 1,
        author_id: "U_1".into(),
        author_login: "octo".into(),
        author_is_bot: false,
        title: "Synthetic".into(),
        state: PrState::Open,
        is_draft: false,
        head_ref_deleted: false,
        head_repo_full_name: Some("acme/app".into()),
        head_ref: "feature".into(),
        head_sha: Some(head()),
        base_ref: "main".into(),
        base_sha: None,
        mergeable: Mergeability::Unknown,
        in_merge_queue: false,
        review_decision: None,
        checks_observable: true,
        additions: 1,
        deletions: 0,
        changed_files: 1,
        commits: 1,
        labels: Vec::new(),
        created_at: now,
        updated_at: now,
        ready_at: None,
        closed_at: None,
        merged_at: None,
        last_human_activity_at: Some(now),
        last_activity_at: Some(now),
        role_maintainer: true,
        role_authored: true,
        reviews: Vec::new(),
        threads: Vec::new(),
        comments: Vec::new(),
        checks: vec![check],
        issues: Vec::new(),
        dependencies: Vec::new(),
        events: Vec::new(),
        replace_reviews: true,
        replace_threads: true,
        replace_issues: true,
        replace_cross_refs: true,
        replace_checks: true,
        replace_dependencies: false,
    }
}

async fn seed(pool: &SqlitePool) {
    let generation = storage::get_connection_generation(pool, ACCOUNT)
        .await
        .unwrap();
    let repo = DiscoveredRepoInput {
        id: "R_app".into(),
        owner: "acme".into(),
        name: "app".into(),
        full_name: "acme/app".into(),
        owner_type: "organization".into(),
        visibility: "private".into(),
        is_archived: false,
        is_fork: false,
        permission: RepoPermission::Admin,
        permission_evidence: "test".into(),
        default_branch: Some("main".into()),
    };
    storage::upsert_discovered_repos_guarded(
        pool,
        ACCOUNT,
        generation,
        "octo",
        &[repo],
        true,
        "repos",
        None,
        Utc::now(),
    )
    .await
    .unwrap();
    assert!(
        storage::select_repositories(pool, ACCOUNT, generation, "selected", &["R_app".into()])
            .await
            .unwrap()
    );
    let active_generation = storage::get_connection_generation(pool, ACCOUNT)
        .await
        .unwrap();
    storage::upsert_synced_pr_batch_guarded(
        pool,
        ACCOUNT,
        active_generation,
        &[seeded_pr()],
        Utc::now(),
    )
    .await
    .unwrap();
}

/// A new application over the same data, with empty in-memory caches.
fn app_for(pool: &SqlitePool, server: &MockServer, key: &MasterKey) -> Router {
    let client = GitHubClient::new(GitHubConfig {
        api_base_url: server.uri(),
        oauth_base_url: server.uri(),
    })
    .unwrap();
    let metrics = Arc::new(AppMetrics::new());
    let (event_tx, _) = tokio::sync::broadcast::channel(8);
    let sync = SyncCoordinator::new(
        pool.clone(),
        ACCOUNT.into(),
        client.clone(),
        Some(key.clone()),
        None,
        Arc::clone(&metrics),
        event_tx.clone(),
        Duration::from_secs(300),
        false,
    );
    let state = AppState {
        pool: pool.clone(),
        account_id: ACCOUNT.into(),
        demo_mode: false,
        allow_non_loopback: false,
        has_local_auth: false,
        bound_host: None,
        csp_header: "default-src 'self'".into(),
        metrics,
        event_tx,
        started_at: Instant::now(),
        sync_state: Arc::new(tokio::sync::Mutex::new(SyncState::default())),
    };
    let services = P1Services {
        master_key: Some(key.clone()),
        github_client: Some(client),
        sync: Some(sync),
        ..P1Services::default()
    };
    build_router_with_services(state, services)
}

async fn harness() -> Harness {
    let server = MockServer::start().await;
    let pool = storage::init_pool("sqlite::memory:").await.unwrap();
    let key = MasterKey::parse(&MasterKey::generate_base64().unwrap()).unwrap();
    connect(&pool, &key).await;
    seed(&pool).await;
    let app = app_for(&pool, &server, &key);
    Harness {
        pool,
        server,
        app,
        key,
    }
}

async fn get(app: &Router, uri: &str) -> (StatusCode, Value) {
    let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// Finds the CI details object wherever the checks response nests it.
fn ci(value: &Value) -> Option<&Value> {
    match value {
        Value::Object(map) if map.contains_key("fetch_state") && map.contains_key("workflows") => {
            Some(value)
        }
        Value::Object(map) => map.values().find_map(ci),
        Value::Array(items) => items.iter().find_map(ci),
        _ => None,
    }
}

async fn details(app: &Router, uri: &str) -> Value {
    let (status, body) = get(app, uri).await;
    assert_eq!(status, StatusCode::OK);
    ci(&body).unwrap().clone()
}

fn workflow(details: &Value, run: i64, number: i64) -> &Value {
    details["workflows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["run_id"] == run && w["attempt"] == number)
        .unwrap()
}

fn attempt(details: &Value, number: i64) -> &Value {
    workflow(details, 101, number)
}

fn job<'a>(workflow: &'a Value, name: &str) -> &'a Value {
    workflow["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|j| j["name"] == name)
        .unwrap()
}

fn job_body(id: i64, name: &str, status: &str, conclusion: Option<&str>) -> Value {
    json!({
        "id": id, "name": name, "status": status, "conclusion": conclusion,
        "labels": ["Ubuntu-24.04"], "runner_name": "secret-internal-host",
        "runner_group_name": "secret-internal-host", "steps": []
    })
}

fn timed(mut body: Value, started: i64, completed: Option<i64>) -> Value {
    body["created_at"] = json!(ago(started + 10));
    body["started_at"] = json!(ago(started));
    body["completed_at"] = json!(completed.map(ago));
    body
}

fn done_job(id: i64, name: &str, conclusion: &str) -> Value {
    timed(
        job_body(id, name, "completed", Some(conclusion)),
        600,
        Some(500),
    )
}

async fn mount_json(server: &MockServer, route: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

async fn mount_jobs(server: &MockServer, run: i64, number: i64, jobs: Vec<Value>) {
    let route = format!("/repos/acme/app/actions/runs/{run}/attempts/{number}/jobs");
    mount_json(
        server,
        &route,
        json!({"total_count": jobs.len(), "jobs": jobs}),
    )
    .await;
}

fn run_body(id: i64, number: i64, status: &str, sha: &str) -> Value {
    json!({
        "id": id, "run_attempt": number, "workflow_id": 7, "name": "CI", "head_sha": sha,
        "event": "pull_request", "status": status, "conclusion": null,
        "created_at": ago(900), "updated_at": ago(5)
    })
}

fn successful_run(id: i64, number: i64) -> Value {
    let mut body = run_body(id, number, "completed", &head());
    body["conclusion"] = json!("success");
    body
}

async fn mount_run(server: &MockServer, delay: Duration) {
    let response = ResponseTemplate::new(200)
        .set_body_json(run_body(101, 2, "in_progress", &head()))
        .set_delay(delay);
    Mock::given(method("GET"))
        .and(path(RUN_PATH))
        .respond_with(response)
        .mount(server)
        .await;
}

async fn mount_current_jobs(server: &MockServer) {
    let mut build = timed(job_body(2001, "build", "in_progress", None), 600, None);
    build["steps"] = json!([{
        "name": "compile", "number": 1, "status": "in_progress",
        "conclusion": null, "started_at": ago(500), "completed_at": null
    }]);
    let lint = job_body(2002, "lint", "completed", Some("success"));
    let mut deploy = job_body(2003, "deploy", "queued", None);
    deploy["started_at"] = json!(ago(100));
    let docs = job_body(2004, "docs", "completed", Some("skipped"));
    let jobs = vec![build, timed(lint, 590, Some(290)), deploy, docs];
    mount_jobs(server, 101, 2, jobs).await;
    let failed = job_body(1001, "build", "completed", Some("failure"));
    mount_jobs(server, 101, 1, vec![timed(failed, 900, Some(800))]).await;
}

async fn mount_history_runs(server: &MockServer, ids: &[i64]) {
    let old = "b".repeat(40);
    let runs: Vec<Value> = ids
        .iter()
        .map(|id| run_body(*id, 1, "completed", &old))
        .collect();
    Mock::given(method("GET"))
        .and(path("/repos/acme/app/actions/workflows/7/runs"))
        .and(query_param("status", "completed"))
        .and(query_param("event", "pull_request"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"workflow_runs": runs})))
        .mount(server)
        .await;
}

async fn mount_history(server: &MockServer) {
    mount_history_runs(server, &[201, 202, 203]).await;
    for (id, seconds) in [(201, 100), (202, 200), (203, 300)] {
        let body = job_body(id * 10, "build", "completed", Some("success"));
        mount_jobs(server, id, 1, vec![timed(body, 2000, Some(2000 - seconds))]).await;
    }
}

async fn mount_empty_history(server: &MockServer) {
    mount_json(
        server,
        "/repos/acme/app/actions/workflows/7/runs",
        json!({"total_count": 0, "workflow_runs": []}),
    )
    .await;
}

async fn mount_all(server: &MockServer, delay: Duration) {
    mount_run(server, delay).await;
    mount_current_jobs(server).await;
    mount_history(server).await;
}

async fn requests(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| request.url.path().to_owned())
        .collect()
}

async fn age_fetch_state(pool: &SqlitePool, seconds: i64) {
    let old = Utc::now() - TimeDelta::seconds(seconds);
    sqlx::query("UPDATE pr_ci_fetch_state SET last_fetched_at = ?1, last_attempted_at = ?1")
        .bind(old)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn lazy_loading_list_and_detail_make_zero_actions_requests() {
    let h = harness().await;
    assert_eq!(get(&h.app, "/api/v1/prs").await.0, StatusCode::OK);
    assert_eq!(get(&h.app, "/api/v1/prs/PR_1").await.0, StatusCode::OK);
    assert!(
        requests(&h.server)
            .await
            .iter()
            .all(|p| !p.contains("/actions/"))
    );
}

fn assert_jobs(details: &Value) {
    let current = attempt(details, 2);
    assert_eq!(current["revision_scope"], "current_head");
    assert_eq!(attempt(details, 1)["revision_scope"], "prior_attempt");
    let wall = current["execution_wall_seconds"].as_i64().unwrap();
    assert!((600..700).contains(&wall), "union, not sum: {wall}");
    let build = job(current, "build");
    assert_eq!(build["runner_profile"], "ubuntu-24.04");
    assert_eq!(build["active_step"]["name"], "compile");
    assert_eq!(build["baseline"]["sample_size"], 3);
    assert_eq!(build["baseline"]["median_run_seconds"], 200);
    assert_eq!(build["baseline"]["deviation"], "longer_than_usual");
    let deploy = job(current, "deploy");
    assert_eq!(deploy["wait_basis"], "approx_first_observed");
    assert!(deploy["started_at"].is_null());
    assert!(deploy["run_seconds"].is_null());
    let docs = job(current, "docs");
    assert_eq!(docs["phase"], "skipped");
    assert!(docs["run_seconds"].is_null());
}

#[tokio::test]
async fn checks_endpoint_fetches_jobs_steps_parallel_wall_clock_reruns_and_baselines() {
    let h = harness().await;
    mount_all(&h.server, Duration::ZERO).await;
    let (status, body) = get(&h.app, CHECKS).await;
    assert_eq!(status, StatusCode::OK);
    let details = ci(&body).unwrap();
    assert_eq!(details["fetch_state"], "fresh");
    assert_jobs(details);
    assert!(!body.to_string().contains("secret-internal-host"));
    let stored: Vec<String> = sqlx::query_scalar(
        "SELECT name || runner_profile || steps_json || coalesce(html_url, '')
         FROM ci_workflow_jobs",
    )
    .fetch_all(&h.pool)
    .await
    .unwrap();
    assert_ne!(stored, [] as [String; 0]);
    assert!(
        stored
            .iter()
            .all(|row| !row.contains("secret-internal-host"))
    );

    let before = requests(&h.server).await.len();
    assert_eq!(get(&h.app, CHECKS).await.0, StatusCode::OK);
    assert_eq!(requests(&h.server).await.len(), before);
}

#[tokio::test]
async fn checks_endpoint_coalesces_concurrent_requests() {
    let h = harness().await;
    mount_all(&h.server, Duration::from_millis(300)).await;
    let calls = (0..4).map(|_| get(&h.app, CHECKS));
    for (status, _) in futures_util::future::join_all(calls).await {
        assert_eq!(status, StatusCode::OK);
    }
    let run_calls = requests(&h.server)
        .await
        .iter()
        .filter(|p| *p == RUN_PATH)
        .count();
    assert_eq!(run_calls, 1);
}

async fn forbid_everything(server: &MockServer) {
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(403))
        .mount(server)
        .await;
}

#[tokio::test]
async fn forbidden_preserves_last_known_snapshot_as_stale_and_marks_unavailable_without_cache() {
    let h = harness().await;
    mount_all(&h.server, Duration::ZERO).await;
    assert_eq!(get(&h.app, CHECKS).await.0, StatusCode::OK);
    let old = Utc::now() - TimeDelta::hours(1);
    sqlx::query("UPDATE pr_ci_fetch_state SET last_fetched_at = ?1")
        .bind(old)
        .execute(&h.pool)
        .await
        .unwrap();
    h.server.reset().await;
    forbid_everything(&h.server).await;
    let stale = details(&h.app, CHECKS).await;
    assert_eq!(stale["fetch_state"], "stale");
    let kept: DateTime<Utc> = stale["last_fetched_at"].as_str().unwrap().parse().unwrap();
    assert_eq!(kept.timestamp(), old.timestamp());
    assert_ne!(attempt(&stale, 2)["jobs"].as_array().unwrap().len(), 0);

    let empty = harness().await;
    forbid_everything(&empty.server).await;
    let unavailable = details(&empty.app, CHECKS).await;
    assert_eq!(unavailable["fetch_state"], "unavailable");
    assert_eq!(unavailable["reason"], "forbidden");
    assert_eq!(unavailable["workflows"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn rerun_refreshes_in_progress_prior_attempt_and_304_preserves_conclusion() {
    let h = harness().await;
    mount_json(
        &h.server,
        RUN_PATH,
        run_body(101, 1, "in_progress", &head()),
    )
    .await;
    let running = timed(job_body(1001, "build", "in_progress", None), 600, None);
    mount_jobs(&h.server, 101, 1, vec![running]).await;
    mount_empty_history(&h.server).await;
    let first = details(&h.app, CHECKS).await;
    assert!(attempt(&first, 1)["conclusion"].is_null());

    h.server.reset().await;
    age_fetch_state(&h.pool, 3600).await;
    mount_json(&h.server, RUN_PATH, successful_run(101, 2)).await;
    mount_jobs(&h.server, 101, 1, vec![done_job(1001, "build", "failure")]).await;
    let jobs = json!({"total_count": 1, "jobs": [done_job(2001, "build", "success")]});
    Mock::given(method("GET"))
        .and(path("/repos/acme/app/actions/runs/101/attempts/2/jobs"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("etag", "\"v2\"")
                .set_body_json(jobs),
        )
        .mount(&h.server)
        .await;
    mount_empty_history(&h.server).await;
    let second = details(&h.app, CHECKS).await;
    assert_eq!(attempt(&second, 1)["conclusion"], "failure");
    assert_eq!(attempt(&second, 2)["conclusion"], "success");

    h.server.reset().await;
    age_fetch_state(&h.pool, 3600).await;
    mount_json(&h.server, RUN_PATH, successful_run(101, 2)).await;
    Mock::given(method("GET"))
        .and(path("/repos/acme/app/actions/runs/101/attempts/2/jobs"))
        .and(header("if-none-match", "\"v2\""))
        .respond_with(ResponseTemplate::new(304))
        .expect(1)
        .mount(&h.server)
        .await;
    mount_empty_history(&h.server).await;
    let third = details(&h.app, CHECKS).await;
    assert_eq!(third["fetch_state"], "fresh");
    assert_eq!(attempt(&third, 2)["conclusion"], "success");
    assert_eq!(attempt(&third, 2)["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(attempt(&third, 1)["conclusion"], "failure");
}

/// Stores run 201 a second time, as a rerun that copied the job timestamps.
async fn copy_as_second_attempt(pool: &SqlitePool) {
    let mut conn = pool.acquire().await.unwrap();
    for statement in [
        "CREATE TEMP TABLE run_copy AS SELECT * FROM ci_workflow_runs WHERE run_id = 201",
        "UPDATE run_copy SET attempt = 2",
        "INSERT INTO ci_workflow_runs SELECT * FROM run_copy",
        "CREATE TEMP TABLE job_copy AS SELECT * FROM ci_workflow_jobs WHERE run_id = 201",
        "UPDATE job_copy SET attempt = 2, job_id = job_id + 100000",
        "INSERT INTO ci_workflow_jobs SELECT * FROM job_copy",
        "DROP TABLE run_copy",
        "DROP TABLE job_copy",
    ] {
        sqlx::query(statement).execute(&mut *conn).await.unwrap();
    }
}

#[tokio::test]
async fn multijob_baseline_backfill_and_attempt_dedup() {
    let h = harness().await;
    mount_run(&h.server, Duration::ZERO).await;
    let build = timed(job_body(2001, "build", "in_progress", None), 600, None);
    mount_jobs(&h.server, 101, 2, vec![build.clone()]).await;
    mount_jobs(&h.server, 101, 1, vec![done_job(1001, "build", "failure")]).await;
    mount_history(&h.server).await;
    let first = details(&h.app, CHECKS).await;
    let first_build = job(attempt(&first, 2), "build");
    assert_eq!(first_build["baseline"]["sample_size"], 3);

    copy_as_second_attempt(&h.pool).await;
    h.server.reset().await;
    age_fetch_state(&h.pool, 3600).await;
    mount_run(&h.server, Duration::ZERO).await;
    let lint = timed(job_body(2002, "lint", "in_progress", None), 500, None);
    mount_jobs(&h.server, 101, 2, vec![build, lint]).await;
    mount_history_runs(&h.server, &[201, 202, 203, 204]).await;
    mount_jobs(&h.server, 204, 1, vec![done_job(2040, "lint", "success")]).await;
    let app = app_for(&h.pool, &h.server, &h.key);
    assert_eq!(get(&app, CHECKS).await.0, StatusCode::OK);
    assert!(
        requests(&h.server)
            .await
            .iter()
            .any(|p| p == "/repos/acme/app/actions/runs/204/attempts/1/jobs")
    );
    let second = details(&app, CHECKS).await;
    let second_build = job(attempt(&second, 2), "build");
    assert_eq!(second_build["baseline"]["sample_size"], 3);
}

#[tokio::test]
async fn stale_snapshot_freezes_active_durations_at_last_fetched_at() {
    let h = harness().await;
    mount_all(&h.server, Duration::ZERO).await;
    assert_eq!(get(&h.app, CHECKS).await.0, StatusCode::OK);
    let fetched = Utc::now() - TimeDelta::hours(1);
    let started = fetched - TimeDelta::seconds(600);
    age_fetch_state(&h.pool, 3600).await;
    sqlx::query("UPDATE ci_workflow_runs SET fetched_at = ?1")
        .bind(fetched)
        .execute(&h.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE ci_workflow_jobs SET created_at = ?1, started_at = ?1 WHERE job_id = 2001")
        .bind(started)
        .execute(&h.pool)
        .await
        .unwrap();
    h.server.reset().await;
    forbid_everything(&h.server).await;
    let stale = details(&h.app, CHECKS).await;
    assert_eq!(stale["fetch_state"], "stale");
    let seconds = job(attempt(&stale, 2), "build")["run_seconds"]
        .as_i64()
        .unwrap();
    assert!((590..700).contains(&seconds), "not frozen: {seconds}");
}

#[tokio::test]
async fn force_refresh_bypasses_terminal_ttl_after_cooldown() {
    let h = harness().await;
    sqlx::query("UPDATE check_runs SET status = 'completed', conclusion = 'success'")
        .execute(&h.pool)
        .await
        .unwrap();
    mount_json(&h.server, RUN_PATH, successful_run(101, 1)).await;
    mount_jobs(&h.server, 101, 1, vec![done_job(2001, "build", "success")]).await;
    mount_empty_history(&h.server).await;
    assert_eq!(get(&h.app, CHECKS).await.0, StatusCode::OK);

    age_fetch_state(&h.pool, 10).await;
    h.server.reset().await;
    mount_json(&h.server, RUN_PATH, successful_run(101, 1)).await;
    mount_jobs(&h.server, 101, 1, vec![done_job(2001, "build", "success")]).await;
    assert_eq!(get(&h.app, CHECKS).await.0, StatusCode::OK);
    assert_eq!(requests(&h.server).await.len(), 0);
    assert_eq!(get(&h.app, REFRESH).await.0, StatusCode::OK);
    assert!(requests(&h.server).await.iter().any(|p| p == RUN_PATH));
}

fn merge_run(id: i64, pr_number: i64) -> Value {
    let mut body = run_body(id, 1, "completed", &"c".repeat(40));
    body["conclusion"] = json!("success");
    body["event"] = json!("merge_group");
    body["head_branch"] = json!(format!("gh-readonly-queue/main/pr-{pr_number}-abc1234"));
    body
}

#[tokio::test]
async fn merge_group_discovery_classifies_merge_queue_scope() {
    let h = harness().await;
    sqlx::query("UPDATE pull_requests SET in_merge_queue = 1")
        .execute(&h.pool)
        .await
        .unwrap();
    let listed = json!({"total_count": 2, "workflow_runs": [merge_run(301, 1), merge_run(302, 2)]});
    Mock::given(method("GET"))
        .and(path("/repos/acme/app/actions/runs"))
        .and(query_param("event", "merge_group"))
        .respond_with(ResponseTemplate::new(200).set_body_json(listed))
        .mount(&h.server)
        .await;
    mount_json(&h.server, RUN_PATH, successful_run(101, 1)).await;
    mount_jobs(&h.server, 101, 1, vec![done_job(2001, "build", "success")]).await;
    mount_json(
        &h.server,
        "/repos/acme/app/actions/runs/301",
        merge_run(301, 1),
    )
    .await;
    mount_jobs(
        &h.server,
        301,
        1,
        vec![done_job(3001, "merge-check", "success")],
    )
    .await;
    mount_empty_history(&h.server).await;
    let found = details(&h.app, CHECKS).await;
    assert_eq!(workflow(&found, 301, 1)["revision_scope"], "merge_queue");
    assert!(
        found["workflows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|w| w["run_id"] != 302)
    );
    assert!(
        requests(&h.server)
            .await
            .iter()
            .all(|p| !p.contains("/runs/302"))
    );
}

#[tokio::test]
async fn skipped_step_with_equal_timestamps_has_null_duration() {
    let h = harness().await;
    let at = ago(550);
    let mut build = done_job(2001, "build", "success");
    build["steps"] = json!([{
        "name": "optional", "number": 1, "status": "completed",
        "conclusion": "skipped", "started_at": at, "completed_at": at
    }]);
    mount_json(&h.server, RUN_PATH, successful_run(101, 1)).await;
    mount_jobs(&h.server, 101, 1, vec![build]).await;
    mount_empty_history(&h.server).await;
    let found = details(&h.app, CHECKS).await;
    let step = &job(attempt(&found, 1), "build")["steps"][0];
    assert_eq!(step["name"], "optional");
    assert!(step["duration_seconds"].is_null());
}

async fn mount_merge_list(server: &MockServer, run: Value) {
    Mock::given(method("GET"))
        .and(path("/repos/acme/app/actions/runs"))
        .and(query_param("event", "merge_group"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"total_count": 1, "workflow_runs": [run]})),
        )
        .mount(server)
        .await;
}

#[tokio::test]
async fn leaving_merge_queue_finishes_cached_in_progress_merge_group_run() {
    let h = harness().await;
    sqlx::query("UPDATE pull_requests SET in_merge_queue = 1")
        .execute(&h.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE check_runs SET status = 'completed', conclusion = 'success'")
        .execute(&h.pool)
        .await
        .unwrap();
    let mut running = merge_run(301, 1);
    running["status"] = json!("in_progress");
    running["conclusion"] = Value::Null;
    mount_merge_list(&h.server, running.clone()).await;
    mount_json(&h.server, RUN_PATH, successful_run(101, 1)).await;
    mount_jobs(&h.server, 101, 1, vec![done_job(2001, "build", "success")]).await;
    mount_json(&h.server, "/repos/acme/app/actions/runs/301", running).await;
    let job = timed(
        job_body(3001, "merge-check", "in_progress", None),
        600,
        None,
    );
    mount_jobs(&h.server, 301, 1, vec![job]).await;
    mount_empty_history(&h.server).await;
    let first = details(&h.app, CHECKS).await;
    assert_eq!(workflow(&first, 301, 1)["status"], "in_progress");

    sqlx::query("UPDATE pull_requests SET in_merge_queue = 0")
        .execute(&h.pool)
        .await
        .unwrap();
    age_fetch_state(&h.pool, 20).await;
    h.server.reset().await;
    mount_json(&h.server, RUN_PATH, successful_run(101, 1)).await;
    mount_jobs(&h.server, 101, 1, vec![done_job(2001, "build", "success")]).await;
    mount_json(
        &h.server,
        "/repos/acme/app/actions/runs/301",
        merge_run(301, 1),
    )
    .await;
    mount_jobs(
        &h.server,
        301,
        1,
        vec![done_job(3001, "merge-check", "success")],
    )
    .await;
    mount_empty_history(&h.server).await;
    let second = details(&h.app, CHECKS).await;
    assert_eq!(second["fetch_state"], "fresh");
    assert_eq!(workflow(&second, 301, 1)["status"], "completed");
    assert_eq!(workflow(&second, 301, 1)["conclusion"], "success");
    assert!(
        requests(&h.server)
            .await
            .iter()
            .all(|p| p != "/repos/acme/app/actions/runs")
    );
}

/// Re-syncs the pull request in the merge queue, with eight checks of an older commit.
async fn seed_older_commit_checks(pool: &SqlitePool) {
    let mut pr = seeded_pr();
    pr.in_merge_queue = true;
    for run in 401..=408 {
        let mut check = seeded_pr().checks.remove(0);
        let job = run * 10;
        check.id = format!("{PR}:check:{job}");
        check.head_sha = "b".repeat(40);
        check.status = "completed".into();
        check.conclusion = Some("success".into());
        check.details_url = Some(format!(
            "https://github.com/acme/app/actions/runs/{run}/job/{job}"
        ));
        pr.checks.push(check);
    }
    let generation = storage::get_connection_generation(pool, ACCOUNT)
        .await
        .unwrap();
    storage::upsert_synced_pr_batch_guarded(pool, ACCOUNT, generation, &[pr], Utc::now())
        .await
        .unwrap();
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM check_runs")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(stored, 9);
}

#[tokio::test]
async fn eight_older_commit_runs_do_not_starve_merge_queue_or_force_truncated_partial() {
    let h = harness().await;
    seed_older_commit_checks(&h.pool).await;
    mount_merge_list(&h.server, merge_run(301, 1)).await;
    mount_json(&h.server, RUN_PATH, successful_run(101, 1)).await;
    mount_jobs(&h.server, 101, 1, vec![done_job(2001, "build", "success")]).await;
    mount_json(
        &h.server,
        "/repos/acme/app/actions/runs/301",
        merge_run(301, 1),
    )
    .await;
    mount_jobs(
        &h.server,
        301,
        1,
        vec![done_job(3001, "merge-check", "success")],
    )
    .await;
    for run in 401..=408 {
        let mut body = run_body(run, 1, "completed", &"b".repeat(40));
        body["conclusion"] = json!("success");
        let route = format!("/repos/acme/app/actions/runs/{run}");
        mount_json(&h.server, &route, body).await;
        mount_jobs(
            &h.server,
            run,
            1,
            vec![done_job(run * 10, "build", "success")],
        )
        .await;
    }
    mount_empty_history(&h.server).await;

    let found = details(&h.app, CHECKS).await;
    assert_eq!(found["fetch_state"], "fresh");
    assert_eq!(workflow(&found, 101, 1)["revision_scope"], "current_head");
    assert_eq!(workflow(&found, 301, 1)["revision_scope"], "merge_queue");
    let older = requests(&h.server)
        .await
        .iter()
        .filter(|p| p.starts_with("/repos/acme/app/actions/runs/40") && !p.contains("/attempts/"))
        .count();
    assert_eq!(older, 6);
}

#[tokio::test]
async fn expired_rest_reset_at_does_not_block_refresh_with_low_budget() {
    let h = harness().await;
    let expired = Utc::now() - TimeDelta::minutes(5);
    let updated = sqlx::query("UPDATE rate_budgets SET rest_remaining = 10, rest_reset_at = ?1")
        .bind(expired)
        .execute(&h.pool)
        .await
        .unwrap();
    assert_eq!(updated.rows_affected(), 1);
    mount_json(&h.server, RUN_PATH, successful_run(101, 1)).await;
    mount_jobs(&h.server, 101, 1, vec![done_job(2001, "build", "success")]).await;
    mount_empty_history(&h.server).await;

    let found = details(&h.app, CHECKS).await;
    assert_eq!(found["fetch_state"], "fresh");
    assert!(requests(&h.server).await.iter().any(|p| p == RUN_PATH));
}
