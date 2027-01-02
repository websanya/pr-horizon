//! Issue #37 contracts: native GitHub pull request stacks.
//!
//! Mirrors `tests/p2_artifacts_timeline_and_graph.rs`: throwaway SQLite file in a
//! temp dir, foreign keys on, real migrations. No network — the REST client is
//! exercised against `wiremock`, the storage layer against guarded upserts only.
#![recursion_limit = "256"]
#![forbid(unsafe_code)]
#![allow(clippy::too_many_lines)]

use chrono::Utc;
use pr_horizon::domain::{DependencyKind, Mergeability, PrState, RoleKind};
use pr_horizon::github::{
    GitHubClient, GitHubConfig, NativeStack, NativeStackEntry, RepoStacksFetch, empty_budget,
};
use pr_horizon::storage::{
    SyncedCheckInput, SyncedDepEdgeInput, SyncedPrInput, get_connection_generation,
    mark_repo_stacks_incomplete_guarded, reconcile_repo_stacks_not_modified_guarded,
    replace_repo_stacks_guarded, upsert_synced_pr_batch_guarded,
};
use serde_json::json;
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const ACCOUNT: &str = "issue-37-stacks";
const REPO: &str = "R_STACKS";
const STACK_ETS: &str = "native-stacks";

struct TestDb {
    pool: SqlitePool,
    _dir: tempfile::TempDir,
}

async fn test_db() -> TestDb {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("native_stacks.db");
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePool::connect_with(options).await.expect("open db");
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("migrate");
    TestDb { pool, _dir: dir }
}

/// Schema-exact seeding: the guarded repo upserts need a discovered repo payload
/// (`migrations/0001_init.sql` + `0003_default_branch.sql`), while these tests
/// only care about a repo that exists.
async fn setup_repo(
    pool: &SqlitePool,
    account_id: &str,
    repo_id: &str,
    full_name: &str,
    default_branch: &str,
) -> i64 {
    let now = Utc::now();
    let (owner, name) = full_name.split_once('/').expect("owner/name");
    sqlx::query(
        "INSERT INTO accounts (id, github_node_id, login, auth_mode, created_at) \
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(account_id)
    .bind(format!("AC_{account_id}"))
    .bind(account_id)
    .bind("pat")
    .bind(now)
    .execute(pool)
    .await
    .expect("insert account");
    sqlx::query(
        "INSERT INTO repositories (account_id, id, owner, name, full_name, owner_type, \
         visibility, is_archived, is_fork, permission, last_auth_check, default_branch) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(account_id)
    .bind(repo_id)
    .bind(owner)
    .bind(name)
    .bind(full_name)
    .bind("Organization")
    .bind("public")
    .bind(0)
    .bind(0)
    .bind("admin")
    .bind(now)
    .bind(default_branch)
    .execute(pool)
    .await
    .expect("insert repository");
    sqlx::query(
        "INSERT INTO repo_scopes (account_id, repo_id, included, reason, permission_evidence, \
         checked_at) VALUES (?, ?, 1, 'owned', 'admin', ?)",
    )
    .bind(account_id)
    .bind(repo_id)
    .bind(now)
    .execute(pool)
    .await
    .expect("insert repo scope");
    get_connection_generation(pool, account_id)
        .await
        .expect("generation")
}

fn pr(repo_id: &str, number: i64, head_ref: &str, base_ref: &str, state: PrState) -> SyncedPrInput {
    let now = Utc::now();
    SyncedPrInput {
        id: format!("PR_{number}"),
        base_repo_id: repo_id.to_owned(),
        number,
        author_id: "U_1".to_owned(),
        author_login: "alice".to_owned(),
        author_is_bot: false,
        title: format!("synthetic {number}"),
        state,
        is_draft: false,
        head_repo_full_name: Some("octo/app".to_owned()),
        head_ref: head_ref.to_owned(),
        head_sha: Some(format!("sha{number}")),
        head_ref_deleted: false,
        base_ref: base_ref.to_owned(),
        base_sha: None,
        mergeable: Mergeability::Unknown,
        in_merge_queue: false,
        review_decision: None,
        checks_observable: false,
        additions: 0,
        deletions: 0,
        changed_files: 0,
        commits: 1,
        labels: Vec::new(),
        created_at: now,
        updated_at: now,
        ready_at: Some(now),
        closed_at: None,
        merged_at: None,
        last_human_activity_at: Some(now),
        last_activity_at: Some(now),
        role_maintainer: false,
        role_authored: true,
        reviews: Vec::new(),
        threads: Vec::new(),
        comments: Vec::new(),
        checks: Vec::new(),
        issues: Vec::new(),
        dependencies: Vec::new(),
        events: Vec::new(),
        replace_reviews: true,
        replace_threads: true,
        replace_issues: true,
        replace_cross_refs: true,
        replace_checks: false,
        replace_dependencies: false,
    }
}

fn green_ci(pr_id: &str, head_sha: &str) -> SyncedCheckInput {
    let now = Utc::now();
    SyncedCheckInput {
        id: format!("CHK_{pr_id}"),
        head_sha: head_sha.to_owned(),
        name: "synthetic/ci".to_owned(),
        provider: "github-actions".to_owned(),
        status: "completed".to_owned(),
        conclusion: Some("success".to_owned()),
        is_required: Some(true),
        attempt: 1,
        details_url: None,
        started_at: Some(now),
        completed_at: Some(now),
    }
}

fn stack(id: &str, number: i64, trunk_ref: &str, entries: Vec<NativeStackEntry>) -> NativeStack {
    NativeStack {
        id: id.to_owned(),
        number,
        trunk_ref: trunk_ref.to_owned(),
        is_open: true,
        entries,
    }
}

fn entry(
    position: u32,
    pr_number: i64,
    state: &str,
    head_ref: &str,
    head_sha: &str,
) -> NativeStackEntry {
    NativeStackEntry {
        position,
        pr_number,
        state: state.to_owned(),
        draft: false,
        head_ref: Some(head_ref.to_owned()),
        head_sha: Some(head_sha.to_owned()),
    }
}

fn heuristic_edge(id: &str, pr_number: i64, parent_number: i64) -> SyncedDepEdgeInput {
    SyncedDepEdgeInput {
        id: id.to_owned(),
        parent_pr_id: Some(format!("PR_{parent_number}")),
        parent_label: format!("#{parent_number}"),
        kind: DependencyKind::BranchHeuristic,
        evidence: format!("heuristic {pr_number}<-{parent_number}"),
    }
}

fn refs_pr(blob: &str, number: i64) -> bool {
    blob.contains(&format!("PR_{number}"))
        || blob.contains(&format!("\"{number}\""))
        || blob.contains(&format!(":{number}"))
}

/// Exact `kind` values of every dependency edge attached to the PR, in order.
fn edge_kinds(blob: &serde_json::Value) -> Vec<&str> {
    blob["dependencies"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|edge| edge["kind"].as_str())
        .collect()
}

async fn detail(pool: &SqlitePool, pr_id: &str) -> serde_json::Value {
    detail_for(pool, ACCOUNT, pr_id).await
}

async fn detail_for(pool: &SqlitePool, account_id: &str, pr_id: &str) -> serde_json::Value {
    let pr =
        pr_horizon::storage::get_pr_detail(pool, account_id, pr_id, RoleKind::Authored, Utc::now())
            .await
            .expect("pr detail")
            .expect("pr exists");
    serde_json::to_value(&pr).expect("detail serializes")
}

// ---------------------------------------------------------------------------
// 1. Closed middle PR blocks the top layer
// ---------------------------------------------------------------------------

#[tokio::test]
async fn closed_middle_pr_blocks_top_layer_even_with_live_branch_and_green_ci() {
    let db = test_db().await;
    let generation = setup_repo(&db.pool, ACCOUNT, REPO, "octo/app", "main").await;
    let now = Utc::now();

    let bottom = pr(REPO, 101, "feature-101", "main", PrState::Open);
    let middle = pr(REPO, 102, "feature-102", "feature-101", PrState::Closed);
    let mut top = pr(REPO, 103, "feature-103", "feature-102", PrState::Open);
    top.review_decision = Some("APPROVED".to_owned());
    top.mergeable = Mergeability::Mergeable;
    top.checks_observable = true;
    top.replace_checks = true;
    top.checks = vec![green_ci("PR_103", "sha103")];

    upsert_synced_pr_batch_guarded(&db.pool, ACCOUNT, generation, &[bottom, middle, top], now)
        .await
        .expect("seed prs");

    let stacks = vec![stack(
        "S_1",
        1,
        "main",
        vec![
            entry(1, 101, "open", "feature-101", "sha101"),
            entry(2, 102, "closed", "feature-102", "sha102"),
            entry(3, 103, "open", "feature-103", "sha103"),
        ],
    )];
    replace_repo_stacks_guarded(
        &db.pool,
        ACCOUNT,
        generation,
        REPO,
        &stacks,
        STACK_ETS,
        Some("\"s/1\""),
        true,
        now,
    )
    .await
    .expect("seed stacks");

    let blob = detail(&db.pool, "PR_103").await;
    let summary = &blob["pr"]["stack"];
    assert_eq!(summary["position"].as_i64(), Some(3));
    assert_eq!(summary["size"].as_i64(), Some(3));
    assert_eq!(summary["blocked_by_lower_layer"].as_bool(), Some(true));
    assert_eq!(summary["incomplete"].as_bool(), Some(false));

    let layers = blob["stack_layers"].as_array().expect("layers");
    assert_eq!(layers.len(), 3);
    let order: Vec<i64> = layers
        .iter()
        .map(|layer| layer["pr_number"].as_i64().expect("pr_number"))
        .collect();
    assert_eq!(order, vec![101, 102, 103]);

    let deps = blob["dependencies"].to_string();
    assert!(
        edge_kinds(&blob).contains(&"closed_parent"),
        "a closed middle layer must block with a closed-parent edge: {deps}"
    );
    assert!(
        refs_pr(&deps, 102),
        "closed parent edge must point at #102: {deps}"
    );

    assert_ne!(
        blob["pr"]["triage"]["primary_blocker"].as_str(),
        Some("ready_candidate"),
        "a closed lower layer must not be a ready candidate"
    );

    // Second, complete refresh: #102 leaves the stack, #101 is merged underneath.
    let mut merged = pr(REPO, 101, "feature-101", "main", PrState::Merged);
    merged.merged_at = Some(now);
    upsert_synced_pr_batch_guarded(&db.pool, ACCOUNT, generation, &[merged], now)
        .await
        .expect("merge #101");

    replace_repo_stacks_guarded(
        &db.pool,
        ACCOUNT,
        generation,
        REPO,
        &[stack(
            "S_1",
            1,
            "main",
            vec![
                entry(1, 101, "merged", "feature-101", "sha101"),
                entry(2, 103, "open", "feature-103", "sha103"),
            ],
        )],
        STACK_ETS,
        Some("\"s/2\""),
        true,
        now,
    )
    .await
    .expect("rewrite stacks");

    let blob = detail(&db.pool, "PR_103").await;
    let summary = &blob["pr"]["stack"];
    assert_eq!(summary["blocked_by_lower_layer"].as_bool(), Some(false));
    assert_eq!(summary["size"].as_i64(), Some(2));

    let deps = blob["dependencies"].to_string();
    assert!(
        !refs_pr(&deps, 102),
        "the dropped #102 must not stay a parent: {deps}"
    );
    assert!(
        edge_kinds(&blob).contains(&"native_stack"),
        "top layer is now a plain native-stack dependency: {deps}"
    );
    assert_eq!(
        blob["pr"]["triage"]["primary_blocker"].as_str(),
        Some("ready_candidate")
    );
}

// ---------------------------------------------------------------------------
// 2. Plain branch stack stays heuristic
// ---------------------------------------------------------------------------

#[tokio::test]
async fn plain_branch_stack_stays_heuristic_not_native() {
    let db = test_db().await;
    let generation = setup_repo(&db.pool, ACCOUNT, REPO, "octo/app", "main").await;
    let now = Utc::now();

    let first = pr(REPO, 201, "topic", "main", PrState::Open);
    let mut second = pr(REPO, 202, "topic-next", "topic", PrState::Open);
    second.dependencies = vec![heuristic_edge("E_202", 202, 201)];
    second.replace_dependencies = true;

    upsert_synced_pr_batch_guarded(&db.pool, ACCOUNT, generation, &[first, second], now)
        .await
        .expect("seed prs");

    let blob = detail(&db.pool, "PR_202").await;
    assert!(blob["pr"]["stack"].is_null());
    assert_eq!(blob["stack_layers"].as_array().map(Vec::len), Some(0));

    let deps = blob["dependencies"].to_string();
    let kinds = edge_kinds(&blob);
    assert!(
        kinds.contains(&"branch_heuristic"),
        "heuristic edge must survive: {deps}"
    );
    assert!(
        !kinds.contains(&"native_stack"),
        "a plain branch stack must never be promoted to a native edge: {deps}"
    );
}

// ---------------------------------------------------------------------------
// 3. Non-default trunk drives the order
// ---------------------------------------------------------------------------

#[tokio::test]
async fn non_default_trunk_branch_drives_stack_order() {
    let db = test_db().await;
    // The repository default branch stays `main`; the stack lives on a release line.
    let generation = setup_repo(&db.pool, ACCOUNT, REPO, "octo/app", "main").await;
    let now = Utc::now();

    // PR #300 is an external, unstacked open PR whose head is the stack trunk; PR #301's
    // heuristic edge to it must survive the stack refresh because the stack root does not
    // own that edge.
    let trunk_parent = pr(REPO, 300, "release/1.x", "main", PrState::Open);
    let mut base = pr(REPO, 301, "release-301", "release/1.x", PrState::Open);
    base.dependencies = vec![
        heuristic_edge("E_301", 301, 300),
        SyncedDepEdgeInput {
            id: "E_301_DEL".to_owned(),
            parent_pr_id: Some("PR_300".to_owned()),
            parent_label: "#300".to_owned(),
            kind: DependencyKind::DeletedBranch,
            evidence: "deleted branch 301<-300".to_owned(),
        },
    ];
    base.replace_dependencies = true;
    let top = pr(REPO, 302, "release-302", "release-301", PrState::Open);
    upsert_synced_pr_batch_guarded(
        &db.pool,
        ACCOUNT,
        generation,
        &[trunk_parent, base, top],
        now,
    )
    .await
    .expect("seed prs");

    replace_repo_stacks_guarded(
        &db.pool,
        ACCOUNT,
        generation,
        REPO,
        &[stack(
            "S_3",
            3,
            "release/1.x",
            vec![
                entry(1, 301, "open", "release-301", "sha301"),
                entry(2, 302, "open", "release-302", "sha302"),
            ],
        )],
        STACK_ETS,
        Some("\"s/3\""),
        true,
        now,
    )
    .await
    .expect("seed stacks");

    let blob = detail(&db.pool, "PR_301").await;
    let deps = blob["dependencies"].to_string();
    let kinds = edge_kinds(&blob);
    assert!(
        kinds.contains(&"branch_heuristic"),
        "the external heuristic edge to PR_300 must survive the stack refresh: {deps}"
    );
    assert!(
        refs_pr(&deps, 300),
        "the heuristic edge must still point at PR_300: {deps}"
    );
    assert_eq!(
        blob["pr"]["stack"]["trunk_ref"].as_str(),
        Some("release/1.x"),
        "the stack trunk is the release line, not the repo default branch"
    );

    let blob = detail(&db.pool, "PR_302").await;
    let deps = blob["dependencies"].to_string();
    assert!(edge_kinds(&blob).contains(&"native_stack"));
    assert!(refs_pr(&deps, 301));
    assert_eq!(
        blob["pr"]["stack"]["blocked_by_lower_layer"].as_bool(),
        Some(true)
    );
}

// ---------------------------------------------------------------------------
// 4. Failed / truncated refresh keeps the confirmed stack
// ---------------------------------------------------------------------------

#[tokio::test]
async fn failed_or_truncated_refresh_preserves_confirmed_stack_without_duplicates() {
    let db = test_db().await;
    let generation = setup_repo(&db.pool, ACCOUNT, REPO, "octo/app", "main").await;
    let now = Utc::now();

    let bottom = pr(REPO, 401, "feature-401", "main", PrState::Open);
    let mut second = pr(REPO, 402, "feature-402", "feature-401", PrState::Open);
    second.dependencies = vec![heuristic_edge("E_402", 402, 401)];
    second.replace_dependencies = true;
    upsert_synced_pr_batch_guarded(&db.pool, ACCOUNT, generation, &[bottom, second], now)
        .await
        .expect("seed prs");

    let confirmed = vec![stack(
        "S_4",
        4,
        "main",
        vec![
            entry(1, 401, "open", "feature-401", "sha401"),
            entry(2, 402, "open", "feature-402", "sha402"),
        ],
    )];
    replace_repo_stacks_guarded(
        &db.pool,
        ACCOUNT,
        generation,
        REPO,
        &confirmed,
        STACK_ETS,
        Some("\"s/4\""),
        true,
        now,
    )
    .await
    .expect("confirm stacks");

    // 403 / timeout: the confirmed stack must stay, only flagged incomplete.
    let marked =
        mark_repo_stacks_incomplete_guarded(&db.pool, ACCOUNT, generation, REPO, STACK_ETS)
            .await
            .expect("mark incomplete");
    assert!(marked);

    let blob = detail(&db.pool, "PR_402").await;
    assert_eq!(blob["pr"]["stack"]["incomplete"].as_bool(), Some(true));
    assert_eq!(blob["stack_layers"].as_array().map(Vec::len), Some(2));
    assert!(edge_kinds(&blob).contains(&"native_stack"));

    // A noisy refresh with `replace_dependencies` must not wipe the native edge,
    // and the duplicate heuristic edge must be suppressed: #402 sits inside a
    // stored native stack, so the heuristic edge never materialises.
    let mut refresh = pr(REPO, 402, "feature-402", "feature-401", PrState::Open);
    refresh.dependencies = vec![heuristic_edge("E_402", 402, 401)];
    refresh.replace_dependencies = true;
    upsert_synced_pr_batch_guarded(&db.pool, ACCOUNT, generation, &[refresh], now)
        .await
        .expect("noisy refresh");

    let blob = detail(&db.pool, "PR_402").await;
    let deps = blob["dependencies"].to_string();
    let kinds = edge_kinds(&blob);
    let native = kinds.iter().filter(|kind| **kind == "native_stack").count();
    let heuristic = kinds
        .iter()
        .filter(|kind| **kind == "branch_heuristic")
        .count();
    assert!(native >= 1, "native edge survived the refresh: {deps}");
    assert_eq!(
        heuristic, 0,
        "heuristic edge is suppressed inside a native stack: {deps}"
    );
    assert_eq!(blob["stack_layers"].as_array().map(Vec::len), Some(2));

    // Truncated pagination: the partial payload is NOT written — #401 and #402
    // keep the confirmed two-layer stack, only the incomplete flag is set.
    replace_repo_stacks_guarded(
        &db.pool,
        ACCOUNT,
        generation,
        REPO,
        &[stack(
            "S_4",
            4,
            "main",
            vec![entry(1, 401, "open", "feature-401", "sha401")],
        )],
        STACK_ETS,
        Some("\"s/4\""),
        false,
        now,
    )
    .await
    .expect("truncated refresh");

    let blob = detail(&db.pool, "PR_401").await;
    assert_eq!(blob["pr"]["stack"]["incomplete"].as_bool(), Some(true));
    assert_eq!(blob["stack_layers"].as_array().map(Vec::len), Some(2));
    let blob = detail(&db.pool, "PR_402").await;
    assert_eq!(blob["stack_layers"].as_array().map(Vec::len), Some(2));

    // Same etag again: nothing changed, the flag clears.
    let reconciled =
        reconcile_repo_stacks_not_modified_guarded(&db.pool, ACCOUNT, generation, REPO)
            .await
            .expect("reconcile");
    assert!(reconciled);
    let blob = detail(&db.pool, "PR_401").await;
    assert_eq!(blob["pr"]["stack"]["incomplete"].as_bool(), Some(false));
}

// ---------------------------------------------------------------------------
// 5. REST client: 404 / 403 / ETag / 304 / Link truncation
// ---------------------------------------------------------------------------

fn client(server: &MockServer) -> GitHubClient {
    GitHubClient::new(GitHubConfig {
        api_base_url: server.uri(),
        oauth_base_url: server.uri(),
    })
    .expect("client")
}

fn synthetic_token() -> String {
    ["synthetic", "token"].join("-")
}

async fn stacks_mock(server: &MockServer, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path("/repos/octo/app/stacks"))
        .and(query_param("per_page", "100"))
        .and(query_param("page", "1"))
        .respond_with(response)
        .mount(server)
        .await;
}

#[tokio::test]
async fn rest_stacks_client_handles_404_403_304_and_truncation() {
    let server = MockServer::start().await;
    let token = synthetic_token();
    let mut budget = empty_budget();

    // 404 — the stacks endpoint reports not found: a distinct NotFound, not an
    // empty Loaded (an empty page would be indistinguishable from "no stacks").
    server.reset().await;
    stacks_mock(&server, ResponseTemplate::new(404)).await;
    match client(&server)
        .fetch_repo_stacks(&token, "octo", "app", None, &mut budget)
        .await
        .expect("fetch")
    {
        RepoStacksFetch::NotFound { .. } => {}
        other => panic!("expected NotFound for 404, got {other:?}"),
    }

    // A short first page that still carries `rel="next"`: the client follows the
    // link, and the short final page (no next link) confirms completeness.
    server.reset().await;
    stacks_mock(
        &server,
        ResponseTemplate::new(200)
            .insert_header("link", r#"<http://127.0.0.1/next>; rel="next""#)
            .set_body_json(json!([
                {
                    "id": 1,
                    "node_id": "S_1",
                    "number": 1,
                    "open": true,
                    "base": { "ref": "main" },
                    "pull_requests": [{
                        "number": 801,
                        "state": "open",
                        "merged_at": null,
                        "draft": false,
                        "head": { "ref": "feature-801", "sha": "sha801" }
                    }]
                },
                {
                    "id": 2,
                    "node_id": "S_2",
                    "number": 2,
                    "open": true,
                    "base": { "ref": "main" },
                    "pull_requests": [{
                        "number": 802,
                        "state": "open",
                        "merged_at": null,
                        "draft": false,
                        "head": { "ref": "feature-802", "sha": "sha802" }
                    }]
                }
            ])),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/repos/octo/app/stacks"))
        .and(query_param("per_page", "100"))
        .and(query_param("page", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {
                "id": 3,
                "node_id": "S_3",
                "number": 3,
                "open": true,
                "base": { "ref": "main" },
                "pull_requests": [{
                    "number": 803,
                    "state": "open",
                    "merged_at": null,
                    "draft": false,
                    "head": { "ref": "feature-803", "sha": "sha803" }
                }]
            }
        ])))
        .mount(&server)
        .await;
    match client(&server)
        .fetch_repo_stacks(&token, "octo", "app", None, &mut budget)
        .await
        .expect("fetch")
    {
        RepoStacksFetch::Loaded {
            stacks, complete, ..
        } => {
            assert_eq!(stacks.len(), 3, "the linked short page must be followed");
            assert!(complete, "a short page without a next link ends pagination");
        }
        other => panic!("expected Loaded for short linked pages, got {other:?}"),
    }

    // A stack object without `pull_requests` is a malformed payload: the fetch
    // degrades to a coverage report instead of silently dropping the stack.
    server.reset().await;
    stacks_mock(
        &server,
        ResponseTemplate::new(200).set_body_json(json!([{
            "id": 9,
            "node_id": "S_9",
            "number": 9,
            "open": true,
            "base": { "ref": "main" }
        }])),
    )
    .await;
    match client(&server)
        .fetch_repo_stacks(&token, "octo", "app", None, &mut budget)
        .await
        .expect("fetch")
    {
        RepoStacksFetch::Unavailable { .. } => {}
        other => panic!("expected Unavailable for a missing pull_requests field, got {other:?}"),
    }

    // 403 — an optional source degrades to a redacted coverage report.
    server.reset().await;
    stacks_mock(&server, ResponseTemplate::new(403)).await;
    match client(&server)
        .fetch_repo_stacks(&token, "octo", "app", None, &mut budget)
        .await
        .expect("fetch")
    {
        RepoStacksFetch::Unavailable { report, .. } => {
            let rendered = format!("{report:?}");
            assert!(!rendered.is_empty(), "coverage report must explain the gap");
            assert!(
                !rendered.contains(&token),
                "coverage report must not leak the token"
            );
        }
        other => panic!("expected Unavailable for 403, got {other:?}"),
    }

    // 200 + ETag: the body is a raw GitHub JSON array, matching `src/github/stacks.rs`.
    server.reset().await;
    stacks_mock(
        &server,
        ResponseTemplate::new(200)
            .insert_header("etag", "\"w/1\"")
            .set_body_json(json!([{
                "id": 5,
                "node_id": "S_5",
                "number": 5,
                "open": true,
                "base": { "ref": "main" },
                "pull_requests": [{
                    "number": 501,
                    "state": "open",
                    "merged_at": null,
                    "draft": false,
                    "head": { "ref": "feature-501", "sha": "sha501" }
                }]
            }])),
    )
    .await;
    match client(&server)
        .fetch_repo_stacks(&token, "octo", "app", None, &mut budget)
        .await
        .expect("fetch")
    {
        RepoStacksFetch::Loaded {
            stacks,
            etag,
            complete,
            ..
        } => {
            assert_eq!(stacks.len(), 1);
            assert_eq!(stacks[0].trunk_ref, "main");
            assert_eq!(stacks[0].entries[0].pr_number, 501);
            assert_eq!(etag.as_deref(), Some("\"w/1\""));
            assert!(complete);
        }
        other => panic!("expected Loaded for 200, got {other:?}"),
    }

    // 304 with the stored etag.
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/repos/octo/app/stacks"))
        .and(query_param("per_page", "100"))
        .and(query_param("page", "1"))
        .and(header("if-none-match", "\"w/1\""))
        .respond_with(ResponseTemplate::new(304))
        .mount(&server)
        .await;
    match client(&server)
        .fetch_repo_stacks(&token, "octo", "app", Some("\"w/1\""), &mut budget)
        .await
        .expect("fetch")
    {
        RepoStacksFetch::NotModified { .. } => {}
        other => panic!("expected NotModified for 304, got {other:?}"),
    }

    // Truncation: every page returns a full 100-stack array plus a
    // `Link: rel="next"` header, so `fetch_repo_stacks` walks all ten pages.
    server.reset().await;
    let page_body: Vec<serde_json::Value> = (0..100)
        .map(|i| {
            json!({
                "id": i + 1,
                "node_id": format!("S_{}", i + 1),
                "number": i + 1,
                "open": true,
                "base": { "ref": "main" },
                "pull_requests": [{
                    "number": 500 + i,
                    "state": "open",
                    "merged_at": null,
                    "draft": false,
                    "head": { "ref": format!("feature-{}", 500 + i), "sha": format!("sha{}", 500 + i) }
                }]
            })
        })
        .collect();
    Mock::given(method("GET"))
        .and(path("/repos/octo/app/stacks"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("link", r#"<http://127.0.0.1/next>; rel="next""#)
                .set_body_json(page_body),
        )
        .mount(&server)
        .await;
    match client(&server)
        .fetch_repo_stacks(&token, "octo", "app", None, &mut budget)
        .await
        .expect("fetch")
    {
        RepoStacksFetch::Loaded {
            stacks, complete, ..
        } => {
            assert_eq!(stacks.len(), 1000);
            assert!(!complete, "ten linked pages are never confirmed complete");
        }
        other => panic!("expected Loaded for linked pages, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// 6. A closed stack is coverage, never a blocker
// ---------------------------------------------------------------------------

#[tokio::test]
async fn closed_stack_does_not_block_upper_pr() {
    let db = test_db().await;
    let generation = setup_repo(&db.pool, ACCOUNT, REPO, "octo/app", "main").await;
    let now = Utc::now();

    let bottom = pr(REPO, 501, "feature-501", "main", PrState::Open);
    let middle = pr(REPO, 502, "feature-502", "feature-501", PrState::Closed);
    let top = pr(REPO, 503, "feature-503", "feature-502", PrState::Open);
    upsert_synced_pr_batch_guarded(&db.pool, ACCOUNT, generation, &[bottom, middle, top], now)
        .await
        .expect("seed prs");

    let mut closed = stack(
        "S_5",
        5,
        "main",
        vec![
            entry(1, 501, "open", "feature-501", "sha501"),
            entry(2, 502, "closed", "feature-502", "sha502"),
            entry(3, 503, "open", "feature-503", "sha503"),
        ],
    );
    closed.is_open = false;
    replace_repo_stacks_guarded(
        &db.pool,
        ACCOUNT,
        generation,
        REPO,
        &[closed],
        STACK_ETS,
        Some("\"s/5\""),
        true,
        now,
    )
    .await
    .expect("seed closed stack");

    let blob = detail(&db.pool, "PR_503").await;
    assert!(
        blob["pr"]["stack"].is_null(),
        "a closed stack must not attach a summary: {}",
        blob["pr"]["stack"]
    );
    assert_eq!(
        blob["stack_layers"].as_array().map(Vec::len),
        Some(0),
        "a closed stack must not expose layers"
    );
    assert!(
        !edge_kinds(&blob).contains(&"closed_parent"),
        "a closed stack must not emit closed-parent edges: {}",
        blob["dependencies"]
    );
}

// ---------------------------------------------------------------------------
// 7. Reopening the parent clears the blocker without a stack refresh
// ---------------------------------------------------------------------------

#[tokio::test]
async fn reopened_parent_clears_closed_parent_blocker_without_stack_refresh() {
    let db = test_db().await;
    let generation = setup_repo(&db.pool, ACCOUNT, REPO, "octo/app", "main").await;
    let now = Utc::now();

    let parent = pr(REPO, 601, "feature-601", "main", PrState::Closed);
    let child = pr(REPO, 602, "feature-602", "feature-601", PrState::Open);
    upsert_synced_pr_batch_guarded(&db.pool, ACCOUNT, generation, &[parent, child], now)
        .await
        .expect("seed prs");

    replace_repo_stacks_guarded(
        &db.pool,
        ACCOUNT,
        generation,
        REPO,
        &[stack(
            "S_6",
            6,
            "main",
            vec![
                entry(1, 601, "closed", "feature-601", "sha601"),
                entry(2, 602, "open", "feature-602", "sha602"),
            ],
        )],
        STACK_ETS,
        Some("\"s/6\""),
        true,
        now,
    )
    .await
    .expect("seed stacks");

    let blob = detail(&db.pool, "PR_602").await;
    assert!(
        edge_kinds(&blob).contains(&"closed_parent"),
        "a closed parent must block with a closed-parent edge: {}",
        blob["dependencies"]
    );

    // Reopen #601 through a plain PR sync. No stack refresh happens: the stored
    // stack still says `closed`, but the live PR state must win.
    let reopened = pr(REPO, 601, "feature-601", "main", PrState::Open);
    upsert_synced_pr_batch_guarded(&db.pool, ACCOUNT, generation, &[reopened], now)
        .await
        .expect("reopen parent");

    let blob = detail(&db.pool, "PR_602").await;
    let kinds = edge_kinds(&blob);
    assert!(
        kinds.contains(&"native_stack"),
        "the edge must be rebuilt from the live stack state: {}",
        blob["dependencies"]
    );
    assert!(
        !kinds.contains(&"closed_parent"),
        "a reopened parent must not stay a closed-parent blocker: {}",
        blob["dependencies"]
    );
    assert!(
        blob.to_string()
            .contains("lower pull request in stack is still open"),
        "the live parent state must drive the blocking hint: {}",
        blob["pr"]
    );
}

// ---------------------------------------------------------------------------
// 8. Stale generations are rejected and accounts stay isolated
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stale_generation_is_rejected_and_accounts_are_isolated() {
    let db = test_db().await;
    let generation = setup_repo(&db.pool, ACCOUNT, REPO, "octo/app", "main").await;
    let now = Utc::now();

    let bottom = pr(REPO, 701, "feature-701", "main", PrState::Open);
    upsert_synced_pr_batch_guarded(&db.pool, ACCOUNT, generation, &[bottom], now)
        .await
        .expect("seed prs");
    let stacks = vec![stack(
        "S_7",
        7,
        "main",
        vec![entry(1, 701, "open", "feature-701", "sha701")],
    )];
    replace_repo_stacks_guarded(
        &db.pool,
        ACCOUNT,
        generation,
        REPO,
        &stacks,
        STACK_ETS,
        Some("\"s/7\""),
        true,
        now,
    )
    .await
    .expect("seed stacks");

    // A generation that no longer matches the connection rejects every guarded
    // stack mutation instead of writing through it.
    let stale = generation + 1;
    let stale_stacks = vec![stack(
        "S_99",
        99,
        "main",
        vec![entry(1, 701, "open", "feature-701", "sha701")],
    )];
    let stale_write = replace_repo_stacks_guarded(
        &db.pool,
        ACCOUNT,
        stale,
        REPO,
        &stale_stacks,
        STACK_ETS,
        Some("\"s/99\""),
        true,
        now,
    )
    .await;
    assert!(
        matches!(stale_write, Ok(None)),
        "a stale generation must be rejected with Ok(None)"
    );
    assert!(
        !mark_repo_stacks_incomplete_guarded(&db.pool, ACCOUNT, stale, REPO, STACK_ETS)
            .await
            .expect("stale mark")
    );
    assert!(
        !reconcile_repo_stacks_not_modified_guarded(&db.pool, ACCOUNT, stale, REPO)
            .await
            .expect("stale reconcile")
    );
    let blob = detail(&db.pool, "PR_701").await;
    assert_eq!(
        blob["pr"]["stack"]["stack_id"].as_str(),
        Some("S_7"),
        "the rejected writes must leave the confirmed stack untouched"
    );
    assert_eq!(blob["pr"]["stack"]["incomplete"].as_bool(), Some(false));

    // The same repository id under a second account: stack data must never
    // leak across accounts.
    let other = "issue-37-stacks-2";
    let other_generation = setup_repo(&db.pool, other, REPO, "octo/app", "main").await;
    let other_pr = pr(REPO, 702, "feature-702", "main", PrState::Open);
    upsert_synced_pr_batch_guarded(&db.pool, other, other_generation, &[other_pr], now)
        .await
        .expect("seed other account");
    replace_repo_stacks_guarded(
        &db.pool,
        other,
        other_generation,
        REPO,
        &[stack(
            "S_8",
            8,
            "main",
            vec![entry(1, 702, "open", "feature-702", "sha702")],
        )],
        STACK_ETS,
        Some("\"s/8\""),
        true,
        now,
    )
    .await
    .expect("seed other account stacks");

    let blob = detail(&db.pool, "PR_701").await;
    assert_eq!(
        blob["pr"]["stack"]["stack_id"].as_str(),
        Some("S_7"),
        "account A must keep seeing its own stack: {}",
        blob["pr"]["stack"]
    );
    let other_blob = detail_for(&db.pool, other, "PR_702").await;
    assert_eq!(
        other_blob["pr"]["stack"]["stack_id"].as_str(),
        Some("S_8"),
        "account B must see its own stack and never A's: {}",
        other_blob["pr"]["stack"]
    );
    assert_eq!(
        other_blob["stack_layers"].as_array().map(Vec::len),
        Some(1),
        "account B's layers come from its own stack only"
    );
}

// ---------------------------------------------------------------------------
// 9. Merged stack entry stays terminal when live parent PR lags open
// ---------------------------------------------------------------------------

#[tokio::test]
async fn merged_stack_entry_stays_terminal_when_live_parent_lags_open() {
    let db = test_db().await;
    let generation = setup_repo(&db.pool, ACCOUNT, REPO, "octo/app", "main").await;
    let now = Utc::now();

    let parent = pr(REPO, 801, "feature-801", "main", PrState::Open);
    let mut child = pr(REPO, 802, "feature-802", "feature-801", PrState::Open);
    child.review_decision = Some("APPROVED".to_owned());
    child.mergeable = Mergeability::Mergeable;
    child.checks_observable = true;
    child.replace_checks = true;
    child.checks = vec![green_ci("PR_802", "sha802")];

    upsert_synced_pr_batch_guarded(&db.pool, ACCOUNT, generation, &[parent, child], now)
        .await
        .expect("seed prs");

    let stacks = vec![stack(
        "S_800",
        800,
        "main",
        vec![
            entry(1, 801, "merged", "feature-801", "sha801"),
            entry(2, 802, "open", "feature-802", "sha802"),
        ],
    )];
    replace_repo_stacks_guarded(
        &db.pool,
        ACCOUNT,
        generation,
        REPO,
        &stacks,
        STACK_ETS,
        Some("\"s/800\""),
        true,
        now,
    )
    .await
    .expect("seed stacks");

    let blob = detail(&db.pool, "PR_802").await;
    let deps = blob["dependencies"].to_string();

    assert_eq!(
        blob["pr"]["stack"]["blocked_by_lower_layer"].as_bool(),
        Some(false),
        "a merged stack entry stays terminal even while the live parent PR lags open: {deps}"
    );
    assert!(
        !edge_kinds(&blob).contains(&"closed_parent"),
        "a merged parent must not produce a closed-parent edge: {deps}"
    );
    assert_eq!(
        blob["pr"]["triage"]["primary_blocker"].as_str(),
        Some("ready_candidate"),
        "the child must be triaged as a ready candidate: {deps}"
    );
    assert_eq!(
        blob["stack_layers"][0]["state"].as_str(),
        Some("merged"),
        "layer 1 keeps its terminal merged state from the native stack"
    );

    let edges = blob["dependencies"].as_array().expect("dependencies");
    let parent_edge = edges
        .iter()
        .find(|edge| edge["parent_pr_id"].as_str() == Some("PR_801"))
        .expect("dependency edge pointing at parent #801");
    assert_eq!(
        parent_edge["kind"].as_str(),
        Some("native_stack"),
        "the parent edge must be a native_stack edge: {deps}"
    );
}

// ---------------------------------------------------------------------------
// 10. Dissolved stack preserves heuristic edges in the same sync pass
// ---------------------------------------------------------------------------

#[tokio::test]
async fn dissolved_stack_preserves_heuristic_edge_when_cleared_before_pr_batch() {
    let db = test_db().await;
    let generation = setup_repo(&db.pool, ACCOUNT, REPO, "octo/app", "main").await;
    let now = Utc::now();

    let bottom = pr(REPO, 901, "feature-901", "main", PrState::Open);
    let top = pr(REPO, 902, "feature-902", "feature-901", PrState::Open);
    upsert_synced_pr_batch_guarded(&db.pool, ACCOUNT, generation, &[bottom, top], now)
        .await
        .expect("seed prs");

    replace_repo_stacks_guarded(
        &db.pool,
        ACCOUNT,
        generation,
        REPO,
        &[stack(
            "S_10",
            10,
            "main",
            vec![
                entry(1, 901, "open", "feature-901", "sha901"),
                entry(2, 902, "open", "feature-902", "sha902"),
            ],
        )],
        STACK_ETS,
        Some("\"s/10\""),
        true,
        now,
    )
    .await
    .expect("seed stacks");

    // The stack dissolves before the next PR batch arrives.
    replace_repo_stacks_guarded(
        &db.pool,
        ACCOUNT,
        generation,
        REPO,
        &[],
        STACK_ETS,
        Some("\"s/10-clear\""),
        true,
        now,
    )
    .await
    .expect("dissolve stacks");

    let mut top = pr(REPO, 902, "feature-902", "feature-901", PrState::Open);
    top.dependencies = vec![heuristic_edge("E_902", 902, 901)];
    top.replace_dependencies = true;
    upsert_synced_pr_batch_guarded(&db.pool, ACCOUNT, generation, &[top], now)
        .await
        .expect("re-upsert pr");

    let blob = detail(&db.pool, "PR_902").await;
    let deps = blob["dependencies"].to_string();
    assert!(
        edge_kinds(&blob).contains(&"branch_heuristic"),
        "the heuristic edge must survive the dissolved stack: {deps}"
    );
    assert!(
        refs_pr(&deps, 901),
        "the heuristic edge must still point at PR_901: {deps}"
    );
    assert!(
        blob["pr"]["stack"].is_null(),
        "the dissolved stack must clear the summary: {deps}"
    );
}

// ---------------------------------------------------------------------------
// 11. PR in two open stacks uses the first stack only
// ---------------------------------------------------------------------------

#[tokio::test]
async fn pr_in_two_open_stacks_uses_first_stack_only() {
    let db = test_db().await;
    let generation = setup_repo(&db.pool, ACCOUNT, REPO, "octo/app", "main").await;
    let now = Utc::now();

    let prs = vec![
        pr(REPO, 911, "feature-911", "main", PrState::Open),
        pr(REPO, 912, "feature-912", "main", PrState::Open),
        pr(REPO, 913, "feature-913", "feature-911", PrState::Open),
    ];
    upsert_synced_pr_batch_guarded(&db.pool, ACCOUNT, generation, &prs, now)
        .await
        .expect("seed prs");

    replace_repo_stacks_guarded(
        &db.pool,
        ACCOUNT,
        generation,
        REPO,
        &[
            stack(
                "S_11",
                11,
                "main",
                vec![
                    entry(1, 911, "open", "feature-911", "sha911"),
                    entry(2, 913, "open", "feature-913", "sha913"),
                ],
            ),
            stack(
                "S_12",
                12,
                "main",
                vec![
                    entry(1, 912, "open", "feature-912", "sha912"),
                    entry(2, 913, "open", "feature-913", "sha913"),
                ],
            ),
        ],
        STACK_ETS,
        Some("\"s/11\""),
        true,
        now,
    )
    .await
    .expect("seed stacks");

    let blob = detail(&db.pool, "PR_913").await;
    let deps = blob["dependencies"].to_string();
    let native_stack_count = edge_kinds(&blob)
        .into_iter()
        .filter(|kind| *kind == "native_stack")
        .count();
    assert_eq!(
        native_stack_count, 1,
        "only the first stack may own PR_913's native_stack edge: {deps}"
    );
    assert!(
        refs_pr(&deps, 911),
        "the native_stack edge must point at PR_911 from the first stack: {deps}"
    );
    assert_eq!(
        blob["pr"]["stack"]["stack_id"].as_str(),
        Some("S_11"),
        "the summary must resolve to the first stack: {deps}"
    );
}
