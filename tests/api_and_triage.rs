//! HTTP API and triage integration tests on a real `SQLite` WAL database.
//!
//! Assumes the library crate is `pr_horizon`, `AppMetrics::new()` returns `Self`, and
//! `tower` (feature `util`) and `http-body-util` are available to tests.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, Method, Request, StatusCode, header};
use chrono::{Duration, SecondsFormat, Utc};
use http_body_util::BodyExt;
use pr_horizon::demo::{seed_demo_data, seed_second_account_isolation_fixture};
use pr_horizon::domain::{BlockerKind, Mergeability, PrState, RoleKind};
use pr_horizon::github_spike::AuthToken;
use pr_horizon::http_api::{AppState, SyncState, build_router};
use pr_horizon::storage::init_pool;
use pr_horizon::telemetry::AppMetrics;
use pr_horizon::triage::{TriageInput, compute_triage};
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tokio::sync::{Mutex, broadcast};
use tower::ServiceExt;

const ACCOUNT_A: &str = "account-a";
const ACCOUNT_B: &str = "account-b";
const CSP: &str = "default-src 'self'; script-src 'self'; connect-src 'self'; object-src 'none'";

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = Utc::now().timestamp_nanos_opt().unwrap_or_default();
        let path = std::env::temp_dir().join(format!(
            "pr-horizon-api-{}-{nanos}-{serial}",
            std::process::id()
        ));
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

struct App {
    pool: SqlitePool,
    router: Router,
    _dir: TempDir,
}

fn router_for(pool: &SqlitePool, account_id: &str) -> Router {
    let (event_tx, _) = broadcast::channel(16);
    build_router(AppState {
        pool: pool.clone(),
        account_id: account_id.to_owned(),
        demo_mode: true,
        allow_non_loopback: false,
        has_local_auth: false,
        bound_host: None,
        csp_header: CSP.to_owned(),
        metrics: Arc::new(AppMetrics::new()),
        event_tx,
        started_at: Instant::now(),
        sync_state: Arc::new(Mutex::new(SyncState::default())),
    })
}

async fn setup() -> App {
    let dir = TempDir::new();
    let url = format!("sqlite://{}", dir.0.join("test.db").display());
    let pool = init_pool(&url).await.expect("init pool");
    seed_demo_data(&pool, ACCOUNT_A, None, Utc::now())
        .await
        .expect("seed demo data");
    let router = router_for(&pool, ACCOUNT_A);
    App {
        pool,
        router,
        _dir: dir,
    }
}

async fn send(
    router: &Router,
    method: Method,
    uri: &str,
    payload: Option<&Value>,
) -> (StatusCode, HeaderMap, String) {
    let mut builder = Request::builder().method(method).uri(uri);
    if payload.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    let body = payload.map_or_else(Body::empty, |value| Body::from(value.to_string()));
    let request = builder.body(body).expect("build request");
    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("router response");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("read body")
        .to_bytes();
    let text = String::from_utf8(bytes.to_vec()).expect("utf-8 body");
    (status, headers, text)
}

async fn status_with_headers(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(HeaderName, &str)],
) -> StatusCode {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(name, *value);
    }
    let request = builder.body(Body::empty()).expect("build request");
    router
        .clone()
        .oneshot(request)
        .await
        .expect("router response")
        .status()
}

async fn get_json(router: &Router, uri: &str) -> Value {
    let (status, _, text) = send(router, Method::GET, uri, None).await;
    assert_eq!(status, StatusCode::OK, "GET {uri}: {text}");
    serde_json::from_str(&text).expect("json body")
}

async fn status_of(router: &Router, uri: &str) -> StatusCode {
    send(router, Method::GET, uri, None).await.0
}

async fn post_ok(router: &Router, uri: &str, payload: &Value) {
    let (status, _, text) = send(router, Method::POST, uri, Some(payload)).await;
    assert_eq!(status, StatusCode::OK, "POST {uri}: {text}");
}

async fn detail(router: &Router, id: &str) -> Value {
    get_json(router, &format!("/api/v1/prs/{id}")).await
}

fn array(value: &Value) -> &[Value] {
    value.as_array().expect("json array")
}

fn text_set(values: &[Value], key: &str) -> BTreeSet<String> {
    values
        .iter()
        .map(|item| item[key].as_str().expect("string field").to_owned())
        .collect()
}

fn has_signal(pr: &Value, kind: &str) -> bool {
    array(&pr["triage"]["all_signals"])
        .iter()
        .any(|signal| signal["kind"] == kind)
}

fn assert_no_body_key(value: &Value) {
    match value {
        Value::Object(map) => {
            assert!(!map.contains_key("body"), "unexpected `body` key");
            map.values().for_each(assert_no_body_key);
        }
        Value::Array(items) => items.iter().for_each(assert_no_body_key),
        _ => {}
    }
}

#[tokio::test]
async fn default_seed_has_repositories_and_edge_cases() {
    let app = setup().await;
    let scopes = get_json(&app.router, "/api/v1/scopes").await;
    assert_eq!(array(&scopes).len(), 22);

    let list = get_json(&app.router, "/api/v1/prs?view=maintainer&limit=200").await;
    assert!(array(&list["items"]).len() > 50);
    assert_eq!(list["coverage_complete"], true);

    let me = get_json(&app.router, "/api/v1/me").await;
    assert_eq!(me["login"], "demo-dev");
}

#[tokio::test]
async fn dual_role_pr_is_listed_twice_but_counted_once() {
    let app = setup().await;
    let maintainer = get_json(&app.router, "/api/v1/prs?view=maintainer&limit=200").await;
    let mine = get_json(&app.router, "/api/v1/prs?view=mine&limit=200").await;
    for list in [&maintainer, &mine] {
        assert_eq!(
            list["filtered_total"].as_u64(),
            u64::try_from(array(&list["items"]).len()).ok(),
            "one page must hold the whole view"
        );
    }
    let maintainer_ids = text_set(array(&maintainer["items"]), "id");
    let mine_ids = text_set(array(&mine["items"]), "id");
    assert!(maintainer_ids.contains("PR_edge_03"));
    assert!(mine_ids.contains("PR_edge_03"));

    // Neither view may ask the author to review their own pull request.
    for view in ["maintainer", "mine"] {
        let own = get_json(&app.router, &format!("/api/v1/prs/PR_edge_03?view={view}")).await;
        assert!(
            array(&own["pr"]["triage"]["all_signals"])
                .iter()
                .filter(|s| s["kind"] == "review_required")
                .all(|s| s["attention_side"] != "needs_my_attention"),
            "{view} view requests a self-review"
        );
    }

    let analytics = get_json(&app.router, "/api/v1/analytics?days=90").await;
    let aged: Vec<&str> = array(&analytics["aging"])
        .iter()
        .flat_map(|bucket| array(&bucket["pr_ids"]))
        .filter_map(Value::as_str)
        .collect();
    let unique: BTreeSet<String> = aged.iter().map(|id| (*id).to_owned()).collect();
    let union: BTreeSet<String> = maintainer_ids.union(&mine_ids).cloned().collect();

    assert_eq!(aged.len(), unique.len(), "a PR was counted twice");
    assert_eq!(unique, union);
    assert_eq!(
        analytics["open_total"].as_u64(),
        u64::try_from(union.len()).ok()
    );
    assert!(union.len() < maintainer_ids.len() + mine_ids.len());
}

#[tokio::test]
async fn heatmap_queue_counts_exclude_snoozed_pull_requests() {
    let app = setup().await;
    let state = detail(&app.router, "PR_edge_03").await;
    let version = state["pr"]["version"].as_i64().expect("version");
    let until = (Utc::now() + Duration::days(3)).to_rfc3339_opts(SecondsFormat::Secs, true);
    post_ok(
        &app.router,
        "/api/v1/prs/PR_edge_03/snooze",
        &json!({ "until": until, "current_version": version }),
    )
    .await;

    let analytics = get_json(&app.router, "/api/v1/analytics").await;
    let cells = array(&analytics["heatmap"]);
    assert!(
        cells
            .iter()
            .any(|cell| array(&cell["pr_ids"]).iter().any(|id| id == "PR_edge_03"))
    );

    for (view, field) in [("maintainer", "maintainer_count"), ("mine", "mine_count")] {
        let uri = format!("/api/v1/prs?view={view}&limit=200");
        let list = get_json(&app.router, &uri).await;
        let items = array(&list["items"]);
        assert_eq!(list["filtered_total"], items.len());
        assert!(!items.iter().any(|pr| pr["id"] == "PR_edge_03"));

        let mut total = 0;
        for cell in cells {
            let expected = items
                .iter()
                .filter(|pr| {
                    pr["repo_full_name"] == cell["repo_full_name"]
                        && pr["triage"]["primary_blocker"] == cell["blocker"]
                })
                .count();
            assert_eq!(cell[field], expected, "{view}: {cell}");
            assert_eq!(cell["count"], array(&cell["pr_ids"]).len());
            total += expected;
        }
        assert_eq!(total, items.len());
    }
}

#[tokio::test]
async fn review_and_check_edge_cases() {
    let app = setup().await;

    let incoming = detail(&app.router, "PR_edge_01").await;
    assert_eq!(
        incoming["pr"]["triage"]["primary_blocker"],
        "review_required"
    );
    assert_eq!(
        incoming["pr"]["triage"]["attention_side"],
        "needs_my_attention"
    );

    let fork = detail(&app.router, "PR_edge_02").await;
    assert_eq!(fork["pr"]["head_repo_full_name"], "jonas-w/http-proxy");

    let dismissed = detail(&app.router, "PR_edge_04").await;
    assert_eq!(dismissed["pr"]["approvals"], 0);
    assert_eq!(
        dismissed["pr"]["triage"]["primary_blocker"],
        "review_required"
    );
    let timeline = get_json(&app.router, "/api/v1/prs/PR_edge_04/timeline").await;
    assert!(text_set(array(&timeline["items"]), "event_type").contains("review_dismissed"));

    let changes = detail(&app.router, "PR_edge_05").await;
    assert_eq!(
        changes["pr"]["triage"]["primary_blocker"],
        "changes_requested"
    );
    let reason = changes["pr"]["triage"]["reason_text"]
        .as_str()
        .expect("reason");
    assert!(reason.contains("re-review pending"));
    assert_eq!(changes["reviews"][0]["on_current_head"], false);

    let failed = detail(&app.router, "PR_edge_06").await;
    assert_eq!(failed["pr"]["triage"]["primary_blocker"], "ci_failed");
    let checks = get_json(&app.router, "/api/v1/prs/PR_edge_06/checks").await;
    assert_eq!(checks["state"], "failure");
    assert_eq!(array(&checks["items"]).len(), 2);
    assert!(
        array(&checks["items"])
            .iter()
            .any(|check| { check["on_current_head"] == false && check["conclusion"] == "success" })
    );
}

#[tokio::test]
async fn mergeability_checks_and_thread_edge_cases() {
    let app = setup().await;

    let unknown = detail(&app.router, "PR_edge_07a").await;
    assert_eq!(unknown["pr"]["mergeability"], "unknown");
    assert!(has_signal(&unknown["pr"], "unknown"));
    assert!(!has_signal(&unknown["pr"], "ready_candidate"));

    let conflict = detail(&app.router, "PR_edge_07b").await;
    assert_eq!(
        conflict["pr"]["triage"]["primary_blocker"],
        "merge_conflict"
    );

    let none = detail(&app.router, "PR_edge_08a").await;
    assert_eq!(none["pr"]["check_state"], "none");
    assert!(has_signal(&none["pr"], "no_checks"));

    let unreadable = detail(&app.router, "PR_edge_08b").await;
    assert_eq!(unreadable["pr"]["check_state"], "unknown");

    let threads = detail(&app.router, "PR_edge_09").await;
    assert_eq!(threads["pr"]["unresolved_threads"], 2);
    assert_eq!(threads["pr"]["outdated_threads"], 1);
    assert_eq!(
        threads["pr"]["triage"]["primary_blocker"],
        "unresolved_threads"
    );

    let bot = detail(&app.router, "PR_edge_10").await;
    assert_ne!(
        bot["pr"]["last_human_activity_at"],
        bot["pr"]["last_activity_at"]
    );
    assert!(
        array(&bot["comments"])
            .iter()
            .any(|c| c["author_is_bot"] == true)
    );
    assert!(has_signal(&bot["pr"], "stale"), "bot comment hid staleness");
}

#[tokio::test]
async fn issue_links_and_dependencies() {
    let app = setup().await;

    let issues = detail(&app.router, "PR_edge_11").await;
    let kinds = text_set(array(&issues["issues"]), "link_kind");
    assert_eq!(
        kinds,
        BTreeSet::from(["closing".to_owned(), "mention".to_owned()])
    );

    for (id, kind) in [
        ("PR_edge_12_9", "branch_heuristic"),
        ("PR_edge_12_10", "cycle"),
        ("PR_edge_12_12", "deleted_branch"),
    ] {
        let found = detail(&app.router, id).await;
        assert!(
            text_set(array(&found["dependencies"]), "kind").contains(kind),
            "{id} lacks {kind}"
        );
        assert_eq!(
            found["pr"]["dependency_count"].as_u64(),
            u64::try_from(array(&found["dependencies"]).len()).ok(),
            "{id} count differs from detail"
        );
    }
}

#[tokio::test]
async fn artifacts_report_five_states_without_bodies() {
    let app = setup().await;
    let mut states = BTreeSet::new();
    for (id, expected) in [
        ("PR_edge_13a", "current"),
        ("PR_edge_13b", "stale"),
        ("PR_edge_13c", "unbound"),
        ("PR_edge_13d", "unknown"),
        ("PR_edge_13e", "empty"),
        ("PR_edge_13f", "current"),
    ] {
        let found = detail(&app.router, id).await;
        assert_eq!(found["pr"]["artifact_freshness"], expected, "{id}");
        assert_no_body_key(&found);
        states.insert(expected);
    }
    assert_eq!(states.len(), 5);

    let list = get_json(&app.router, "/api/v1/prs?q=artifact%3A&limit=200").await;
    assert_eq!(array(&list["items"]).len(), 6);
    assert_no_body_key(&list);
}

#[tokio::test]
async fn scope_patch_changes_visibility() {
    let app = setup().await;
    let uri = "/api/v1/scopes/R_orbit-rs_orbit-core";

    let exclude = json!({ "included": false });
    let (status, _, _) = send(&app.router, Method::PATCH, uri, Some(&exclude)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        status_of(&app.router, "/api/v1/prs/PR_edge_01").await,
        StatusCode::NOT_FOUND
    );

    let restore = json!({ "clear_override": true });
    let (status, _, _) = send(&app.router, Method::PATCH, uri, Some(&restore)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        status_of(&app.router, "/api/v1/prs/PR_edge_01").await,
        StatusCode::OK
    );

    let opt_in = json!({ "write_opt_in": true });
    let docs = "/api/v1/scopes/R_orbit-rs_orbit-docs";
    let (status, _, _) = send(&app.router, Method::PATCH, docs, Some(&opt_in)).await;
    assert_eq!(status, StatusCode::OK);
    let scopes = get_json(&app.router, "/api/v1/scopes").await;
    let scope = array(&scopes)
        .iter()
        .find(|s| s["repo_id"] == "R_orbit-rs_orbit-docs")
        .expect("docs scope");
    assert_eq!(scope["included"], true);
    assert_eq!(scope["reason"], "write_opt_in");

    let missing = "/api/v1/scopes/R_missing";
    let (status, _, _) = send(&app.router, Method::PATCH, missing, Some(&opt_in)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn pin_and_snooze_persist_until_a_new_blocker() {
    let app = setup().await;
    let base = "/api/v1/prs/PR_edge_01";
    let before = detail(&app.router, "PR_edge_01").await;
    assert_eq!(before["pr"]["unread"], true);
    let version = before["pr"]["version"].as_i64().expect("version");

    post_ok(
        &app.router,
        &format!("{base}/seen"),
        &json!({ "version": version }),
    )
    .await;
    post_ok(
        &app.router,
        &format!("{base}/pin"),
        &json!({ "pinned": true }),
    )
    .await;
    let until = (Utc::now() + Duration::days(3)).to_rfc3339_opts(SecondsFormat::Secs, true);
    post_ok(
        &app.router,
        &format!("{base}/snooze"),
        &json!({ "until": until, "current_version": version }),
    )
    .await;

    // A fresh router reads the state back from the database.
    let reopened = router_for(&app.pool, ACCOUNT_A);
    let after = detail(&reopened, "PR_edge_01").await;
    assert_eq!(after["pr"]["unread"], false);
    assert_eq!(after["pr"]["pinned"], true);
    assert_eq!(after["pr"]["snoozed"], true);
    let visible = get_json(&reopened, "/api/v1/prs?limit=200").await;
    assert!(!text_set(array(&visible["items"]), "id").contains("PR_edge_01"));
    let snoozed = get_json(&reopened, "/api/v1/prs?snoozed=true").await;
    assert!(text_set(array(&snoozed["items"]), "id").contains("PR_edge_01"));

    sqlx::query(
        "UPDATE pull_requests SET version = version + 1, mergeable = 'conflicting'
         WHERE account_id = ?1 AND id = 'PR_edge_01'",
    )
    .bind(ACCOUNT_A)
    .execute(&app.pool)
    .await
    .expect("add blocker");

    let broken = detail(&reopened, "PR_edge_01").await;
    assert_eq!(broken["pr"]["snoozed"], false);
    assert_eq!(broken["pr"]["unread"], true);
    assert_eq!(broken["pr"]["triage"]["primary_blocker"], "merge_conflict");
    assert_eq!(broken["changed_since_seen"], true);
}

#[tokio::test]
async fn newer_event_breaks_the_seen_watermark() {
    let app = setup().await;
    let uri = "/api/v1/prs/PR_edge_02/seen";
    let before = detail(&app.router, "PR_edge_02").await;
    let version = before["pr"]["version"].as_i64().expect("version");

    post_ok(&app.router, uri, &json!({ "version": version - 1 })).await;
    let stale = detail(&app.router, "PR_edge_02").await;
    assert_eq!(
        stale["pr"]["unread"], true,
        "stale version must not mark read"
    );

    post_ok(&app.router, uri, &json!({ "version": version })).await;
    assert_eq!(
        detail(&app.router, "PR_edge_02").await["pr"]["unread"],
        false
    );

    sqlx::query(
        "UPDATE pull_requests SET last_meaningful_event_at = ?2
         WHERE account_id = ?1 AND id = 'PR_edge_02'",
    )
    .bind(ACCOUNT_A)
    .bind(Utc::now() + Duration::minutes(1))
    .execute(&app.pool)
    .await
    .expect("add event");
    assert_eq!(
        detail(&app.router, "PR_edge_02").await["pr"]["unread"],
        true
    );
}

#[tokio::test]
async fn accounts_are_isolated() {
    let app = setup().await;
    seed_second_account_isolation_fixture(&app.pool, ACCOUNT_B)
        .await
        .expect("second account");

    let other = router_for(&app.pool, ACCOUNT_B);
    let own = get_json(&other, "/api/v1/prs").await;
    assert!(text_set(array(&own["items"]), "id").contains("PR_secret_01"));

    for uri in [
        "/api/v1/prs?limit=200",
        "/api/v1/scopes",
        "/api/v1/analytics",
    ] {
        let (status, _, text) = send(&app.router, Method::GET, uri, None).await;
        assert_eq!(status, StatusCode::OK);
        for needle in ["PR_secret_01", "secret-org", "SECRET second account"] {
            assert!(
                !text.contains(needle),
                "{uri} leaked an isolated account entry"
            );
        }
    }
    let search = get_json(&app.router, "/api/v1/prs?q=secret%20second").await;
    assert_eq!(search["filtered_total"], 0);

    for suffix in ["", "/checks", "/timeline"] {
        let uri = format!("/api/v1/prs/PR_secret_01{suffix}");
        assert_eq!(status_of(&app.router, &uri).await, StatusCode::NOT_FOUND);
    }
    let pin = json!({ "pinned": true });
    let (status, _, _) = send(
        &app.router,
        Method::POST,
        "/api/v1/prs/PR_secret_01/pin",
        Some(&pin),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let exclude = json!({ "included": false });
    let (status, _, _) = send(
        &app.router,
        Method::PATCH,
        "/api/v1/scopes/R_secret-org_private-vault",
        Some(&exclude),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The colliding ID resolves to each account's own pull request.
    let mine = detail(&app.router, "PR_edge_01").await;
    assert_eq!(mine["pr"]["repo_full_name"], "orbit-rs/orbit-core");
    let theirs = detail(&other, "PR_edge_01").await;
    assert_eq!(theirs["pr"]["repo_full_name"], "secret-org/private-vault");
}

#[tokio::test]
async fn security_headers_are_set() {
    let app = setup().await;
    for uri in [
        "/healthz",
        "/api/v1/me",
        "/api/v1/prs",
        "/api/v1/prs/absent",
    ] {
        let (_, headers, _) = send(&app.router, Method::GET, uri, None).await;
        let value = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        let csp = value("content-security-policy").expect("CSP header");
        assert!(csp.contains("script-src 'self'"), "{uri}");
        assert!(csp.contains("connect-src 'self'"), "{uri}");
        assert_eq!(value("x-content-type-options"), Some("nosniff"), "{uri}");
        assert_eq!(value("x-frame-options"), Some("DENY"), "{uri}");
        assert_eq!(value("cache-control"), Some("no-store"), "{uri}");
    }
}

#[tokio::test]
async fn foreign_host_and_origin_are_refused() {
    let app = setup().await;
    let rebound = [(header::HOST, "evil.example:8787")];
    for (method, uri) in [
        (Method::GET, "/api/v1/me"),
        (Method::GET, "/metrics"),
        (Method::POST, "/api/v1/sync"),
    ] {
        assert_eq!(
            status_with_headers(&app.router, method, uri, &rebound).await,
            StatusCode::MISDIRECTED_REQUEST,
            "{uri}"
        );
    }
    for host in ["127.0.0.1:8787", "localhost", "[::1]:9000"] {
        assert_eq!(
            status_with_headers(
                &app.router,
                Method::GET,
                "/api/v1/me",
                &[(header::HOST, host)]
            )
            .await,
            StatusCode::OK,
            "{host}"
        );
    }
    let cross = [
        (header::HOST, "localhost:8787"),
        (header::ORIGIN, "http://evil.example"),
    ];
    assert_eq!(
        status_with_headers(&app.router, Method::POST, "/api/v1/sync", &cross).await,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn metrics_are_low_cardinality() {
    let app = setup().await;
    get_json(&app.router, "/api/v1/prs?q=incoming").await;
    detail(&app.router, "PR_edge_01").await;

    let (status, _, text) = send(&app.router, Method::GET, "/metrics", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text.contains("# TYPE"));
    for private in [
        "orbit-core",
        "demo-dev",
        "PR_edge",
        "Incoming PR",
        "incoming",
        ACCOUNT_A,
    ] {
        assert!(!text.contains(private), "metrics leaked {private}");
    }
}

#[test]
fn approval_of_an_old_commit_is_not_ready() {
    let now = Utc::now();
    let mut input = TriageInput {
        state: PrState::Open,
        is_draft: false,
        mergeability: Mergeability::Mergeable,
        head_sha: Some("new".to_owned()),
        pr_url: "https://github.com/o/r/pull/1".to_owned(),
        created_at: now,
        updated_at: now,
        last_activity_at: Some(now),
        last_human_activity_at: Some(now),
        observed_at: now,
        in_merge_queue: false,
        review_decision: None,
        approvals: 1,
        approvals_on_head: 0,
        changes_requested: 0,
        changes_requested_at: None,
        pushed_since_changes_requested: false,
        unresolved_threads: 0,
        checks_observable: true,
        checks: Vec::new(),
        viewer_is_author: false,
        viewer_is_maintainer: true,
        blocking_dependency: None,
    };
    let old = compute_triage(&input, RoleKind::Maintainer, now);
    assert_eq!(old.primary_blocker, BlockerKind::ReviewRequired);
    assert!(old.reason_text.contains("approval is for an older commit"));
    assert!(
        old.all_signals
            .iter()
            .all(|s| s.kind != BlockerKind::ReadyCandidate)
    );

    input.approvals_on_head = 1;
    let current = compute_triage(&input, RoleKind::Maintainer, now);
    assert_eq!(current.primary_blocker, BlockerKind::ReadyCandidate);
}

#[test]
fn pat_debug_output_is_redacted() {
    let token = AuthToken::new("ghp_fake_api_test_token".to_owned());
    assert_eq!(format!("{token:?}"), "[REDACTED]");
}

#[tokio::test]
async fn issue_routes_filter_by_role_and_reject_stale_or_invalid_actions() {
    let app = setup().await;
    let page = get_json(&app.router, "/api/v1/issues?view=mine&state=open&limit=1").await;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let issue = &page["items"][0];
    assert_eq!(issue["authored"], true);
    assert_eq!(issue["description"], "");
    let url = format!("/api/v1/issues/{}", issue["id"].as_str().unwrap());
    let detail = get_json(&app.router, &url).await;
    assert_ne!(detail["description"].as_str().unwrap(), "");
    let data = json!({"version":detail["version"],"action":"pin"});
    let patch = |body| send(&app.router, Method::PATCH, &url, Some(body));
    assert_eq!(patch(&data).await.0, StatusCode::OK);
    assert_eq!(patch(&data).await.0, StatusCode::CONFLICT);
    let pinned = get_json(&app.router, &url).await;
    assert_eq!(pinned["pinned"], true);
    let bad = json!({"version":pinned["version"],"action":"close"});
    assert_eq!(patch(&bad).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        send(
            &app.router,
            Method::GET,
            "/api/v1/issues?state=merged",
            None
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(&app.router, Method::GET, "/api/v1/issues/missing", None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}
