//! Stage P2 contracts: artifacts, timeline, dependency graph and merge latency.
#![recursion_limit = "256"]
#![forbid(unsafe_code)]
#![allow(clippy::too_many_lines)]

use std::sync::Arc;
use std::time::Duration;

use chrono::{TimeDelta, Utc};
use pr_horizon::auth::{MasterKey, StoredCredentials};
use pr_horizon::demo;
use pr_horizon::domain::{
    ArtifactFreshness, DependencyKind, IssueLinkKind, Mergeability, PrState, RepoPermission,
    RoleKind,
};
use pr_horizon::github::{GitHubClient, GitHubConfig, PrArtifactsFetch, empty_budget};
use pr_horizon::storage::{self, DiscoveredRepoInput, EncryptedCredentialRecord, SyncedPrInput};
use pr_horizon::sync::SyncCoordinator;
use pr_horizon::telemetry::AppMetrics;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use sqlx::sqlite::SqliteConnectOptions;
use tokio::sync::broadcast;
use wiremock::matchers::{body_string_contains, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const ACCOUNT: &str = "demo-p2";
const ARTIFACTS_PATH: &str = "/repos/octo/app/pulls/42/artifacts";

struct TestDb {
    pool: SqlitePool,
    _dir: tempfile::TempDir,
}

async fn test_db() -> TestDb {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("test.db");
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

async fn seed_account(pool: &SqlitePool, account_id: &str) -> i64 {
    demo::seed_demo_data(pool, account_id, None, Utc::now())
        .await
        .expect("seed demo data");
    storage::get_connection_generation(pool, account_id)
        .await
        .expect("generation")
}

fn synthetic_token() -> String {
    ["synthetic", "token"].join("-")
}

fn client(server: &MockServer) -> GitHubClient {
    GitHubClient::new(GitHubConfig {
        api_base_url: server.uri(),
        oauth_base_url: server.uri(),
    })
    .expect("client")
}

fn synthetic_pr() -> SyncedPrInput {
    let now = Utc::now();
    SyncedPrInput {
        id: "PR_42".to_owned(),
        base_repo_id: "R_1".to_owned(),
        number: 42,
        author_id: "U_1".to_owned(),
        author_login: "alice".to_owned(),
        author_is_bot: false,
        title: "synthetic".to_owned(),
        state: PrState::Open,
        is_draft: false,
        head_ref_deleted: false,
        head_repo_full_name: Some("octo/app".to_owned()),
        head_ref: "feature".to_owned(),
        head_sha: Some("aaa1110".to_owned()),
        base_ref: "main".to_owned(),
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
        ready_at: None,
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

async fn seed_pr(pool: &SqlitePool) -> i64 {
    let generation = seed_account(pool, ACCOUNT).await;
    let repo = DiscoveredRepoInput {
        id: "R_1".to_owned(),
        owner: "octo".to_owned(),
        name: "app".to_owned(),
        full_name: "octo/app".to_owned(),
        owner_type: "organization".to_owned(),
        visibility: "public".to_owned(),
        is_archived: false,
        is_fork: false,
        permission: RepoPermission::Write,
        default_branch: Some("main".to_owned()),
        permission_evidence: "synthetic".to_owned(),
    };
    let written =
        storage::ensure_repo_placeholder_guarded(pool, ACCOUNT, generation, &repo, Utc::now())
            .await
            .expect("repo");
    assert!(written);
    let batch = [synthetic_pr()];
    let written =
        storage::upsert_synced_pr_batch_guarded(pool, ACCOUNT, generation, &batch, Utc::now())
            .await
            .expect("pr");
    assert!(written.is_some());
    generation
}

async fn mount_head(server: &MockServer, sha: &str) {
    Mock::given(method("GET"))
        .and(path("/repos/octo/app/pulls/42"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "node_id": "PR_42", "head": { "sha": sha } })),
        )
        .mount(server)
        .await;
}

async fn mount_artifacts_status(server: &MockServer, status: u16) {
    Mock::given(method("GET"))
        .and(path(ARTIFACTS_PATH))
        .respond_with(ResponseTemplate::new(status).set_body_json(json!({ "artifacts": [] })))
        .mount(server)
        .await;
}

async fn fetch_artifacts(server: &MockServer) -> PrArtifactsFetch {
    let mut budget = empty_budget();
    client(server)
        .fetch_pr_artifacts(
            &synthetic_token(),
            "octo",
            "app",
            42,
            "aaa1110",
            "PR_42",
            &mut budget,
        )
        .await
        .expect("fetch artifacts")
}

fn normalized(key: &str) -> String {
    key.chars()
        .filter(|c| *c != '_')
        .collect::<String>()
        .to_ascii_lowercase()
}

fn field<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    value
        .as_object()?
        .iter()
        .find(|(key, _)| normalized(key) == name)
        .map(|(_, found)| found)
}

fn freshness(kind: ArtifactFreshness) -> Value {
    serde_json::to_value(kind).expect("serialize freshness")
}

/// Collects every scalar stored under a key that mentions artifacts.
fn artifact_values(value: &Value, inside: bool, out: &mut Vec<Value>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                artifact_values(child, inside || normalized(key).contains("artifact"), out);
            }
        }
        Value::Array(items) => {
            for item in items {
                artifact_values(item, inside, out);
            }
        }
        scalar if inside => out.push(scalar.clone()),
        _ => {}
    }
}

async fn assert_artifacts_unknown(pool: &SqlitePool) {
    let detail = storage::get_pr_detail(pool, ACCOUNT, "PR_42", RoleKind::Authored, Utc::now())
        .await
        .expect("detail query")
        .expect("detail");
    let detail = serde_json::to_value(&detail).expect("serialize detail");
    let mut values = Vec::new();
    artifact_values(&detail, false, &mut values);
    assert!(values.contains(&freshness(ArtifactFreshness::Unknown)));
    assert!(!values.contains(&freshness(ArtifactFreshness::Empty)));
}

#[tokio::test]
async fn artifact_fetch_drops_body_and_preserves_head_plus_newer_stale_versions() {
    let server = MockServer::start().await;
    let at = "2026-12-01T00:00:00Z";
    let head_page = json!({ "artifacts": [{
        "id": "A1", "version_id": "V1", "number": 1, "name": "bench",
        "artifact_type": "markdown", "commit_oid": "aaa1110", "actor": { "login": "alice" },
        "body": "<script>alert(1)</script> SECRET_BODY_MARKER",
        "created_at": at, "updated_at": at
    }] });
    let all_page = json!([
        {
            "id": "A1", "version_id": "V2", "number": 2, "name": "bench",
            "artifact_type": "markdown", "commit_oid": "bbb2220", "actor": { "login": "bob" },
            "body": "ANOTHER_BODY_MARKER", "created_at": at, "updated_at": at
        },
        {
            "id": "A2", "version_id": "V3", "number": 1, "name": "notes",
            "artifact_type": "html", "commit_oid": null, "body": "UNBOUND_BODY_MARKER",
            "created_at": at, "updated_at": at
        }
    ]);
    for (commit, page) in [("aaa1110", head_page), ("all", all_page)] {
        Mock::given(method("GET"))
            .and(path(ARTIFACTS_PATH))
            .and(query_param("commit_oid", commit))
            .and(query_param("per_page", "100"))
            .and(header("x-github-api-version", "2026-03-10"))
            .respond_with(ResponseTemplate::new(200).set_body_json(page))
            .expect(1)
            .mount(&server)
            .await;
    }
    mount_head(&server, "aaa1110").await;

    let PrArtifactsFetch::Loaded {
        versions,
        complete: true,
        ..
    } = fetch_artifacts(&server).await
    else {
        panic!("expected a complete artifact load");
    };
    assert_eq!(versions.len(), 3);
    let commit_of = |id: &str| {
        versions
            .iter()
            .find(|v| v.version_id == id)
            .expect("version")
            .commit_oid
            .as_deref()
    };
    assert_eq!(commit_of("V1"), Some("aaa1110"));
    assert_eq!(commit_of("V2"), Some("bbb2220"));
    assert_eq!(commit_of("V3"), None);

    let db = test_db().await;
    let generation = seed_pr(&db.pool).await;
    let written = storage::upsert_pr_artifacts_guarded(
        &db.pool,
        ACCOUNT,
        generation,
        "PR_42",
        "aaa1110",
        &versions,
        true,
        Utc::now(),
    )
    .await
    .expect("persist artifacts");
    assert!(written);

    let detail = storage::get_pr_detail(&db.pool, ACCOUNT, "PR_42", RoleKind::Authored, Utc::now())
        .await
        .expect("detail query")
        .expect("detail");
    assert_eq!(detail.artifacts.len(), 3);
    let artifacts = serde_json::to_value(&detail.artifacts).expect("serialize artifacts");
    for (id, expected) in [
        ("V1", ArtifactFreshness::Current),
        ("V2", ArtifactFreshness::Stale),
        ("V3", ArtifactFreshness::Unbound),
    ] {
        let entry = artifacts
            .as_array()
            .expect("array")
            .iter()
            .find(|a| field(a, "versionid") == Some(&json!(id)))
            .expect("artifact entry");
        assert_eq!(
            field(entry, "freshness"),
            Some(&freshness(expected)),
            "{id}"
        );
    }
    let serialized = serde_json::to_string(&detail).expect("serialize detail");
    for marker in [
        "SECRET_BODY_MARKER",
        "ANOTHER_BODY_MARKER",
        "UNBOUND_BODY_MARKER",
        "<script>",
    ] {
        assert!(!serialized.contains(marker), "leaked {marker}");
    }
}

#[tokio::test]
async fn artifact_fetch_discards_on_head_change_and_maps_404_to_unavailable() {
    let changed = MockServer::start().await;
    mount_artifacts_status(&changed, 200).await;
    mount_head(&changed, "ccc3330").await;
    let fetched = fetch_artifacts(&changed).await;
    assert!(matches!(fetched, PrArtifactsFetch::HeadChanged { .. }));

    let missing = MockServer::start().await;
    mount_artifacts_status(&missing, 404).await;
    mount_head(&missing, "aaa1110").await;
    let fetched = fetch_artifacts(&missing).await;
    assert!(matches!(fetched, PrArtifactsFetch::Unavailable { .. }));

    let db = test_db().await;
    let generation = seed_pr(&db.pool).await;
    let written = storage::upsert_pr_artifacts_guarded(
        &db.pool,
        ACCOUNT,
        generation,
        "PR_42",
        "aaa1110",
        &[],
        true,
        Utc::now(),
    )
    .await
    .expect("persist empty set");
    assert!(written);
    let written = storage::mark_pr_artifacts_unknown_guarded(
        &db.pool,
        ACCOUNT,
        generation,
        "PR_42",
        "aaa1110",
        Utc::now(),
    )
    .await
    .expect("mark unknown");
    assert!(written);
    let coverage: Option<i64> = sqlx::query_scalar(
        "SELECT artifact_coverage_complete FROM pull_requests
         WHERE account_id = ?1 AND id = 'PR_42'",
    )
    .bind(ACCOUNT)
    .fetch_one(&db.pool)
    .await
    .expect("coverage");
    assert_eq!(coverage, Some(0));
    assert_artifacts_unknown(&db.pool).await;
}

fn empty_conn() -> Value {
    json!({ "pageInfo": { "hasNextPage": false }, "nodes": [] })
}

fn pr_node(number: i64, state: &str, head: &str, base: &str) -> Value {
    let now = Utc::now().to_rfc3339();
    json!({
        "id": format!("PR_{number}"), "number": number, "title": "synthetic",
        "url": format!("https://github.com/octo/app/pull/{number}"), "state": state,
        "baseRefName": base, "headRefName": head, "headRefOid": "aaa1110",
        "headRef": { "name": head }, "headRepository": { "nameWithOwner": "octo/app" },
        "createdAt": now, "updatedAt": now,
        "author": { "__typename": "User", "id": "U_1", "login": "alice" },
        "repository": {
            "id": "R_1", "name": "app", "nameWithOwner": "octo/app", "visibility": "PUBLIC",
            "isArchived": false, "isFork": false,
            "owner": { "__typename": "Organization", "login": "octo" }
        },
        "labels": empty_conn(),
        "commits": { "totalCount": 1, "nodes": [
            { "commit": { "oid": "aaa1110", "statusCheckRollup": null } }
        ] },
        "latestReviews": empty_conn(), "reviewThreads": empty_conn(),
        "closingIssuesReferences": empty_conn(), "timelineItems": { "nodes": [] }
    })
}

/// Mounts the open and closed pages of one GraphQL pull request scan.
async fn mount_scan(server: &MockServer, root: &str, open: Vec<Value>, closed: Vec<Value>) {
    let marker = if root == "viewer" {
        "viewer { pullRequests("
    } else {
        "repository(owner: $owner"
    };
    for (states, nodes) in [(r#"["OPEN"]"#, open), (r#"["CLOSED","MERGED"]"#, closed)] {
        let connection = json!({
            "totalCount": nodes.len(),
            "pageInfo": { "hasNextPage": false, "endCursor": null },
            "nodes": nodes
        });
        let mut data = json!({ "rateLimit": {
            "cost": 1, "remaining": 4999, "limit": 5000,
            "resetAt": (Utc::now() + TimeDelta::hours(1)).to_rfc3339()
        } });
        data[root] = if root == "viewer" {
            json!({ "pullRequests": connection })
        } else {
            json!({ "id": "R_1", "defaultBranchRef": { "name": "main" },
                    "pullRequests": connection })
        };
        Mock::given(method("POST"))
            .and(path("/graphql"))
            .and(body_string_contains(marker))
            .and(body_string_contains(states))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": data })))
            .mount(server)
            .await;
    }
}

async fn mount_sync(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_string_contains("issues(first:"))
        .respond_with(|request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).expect("GraphQL request");
            let connection = json!({"totalCount": 0, "nodes": [], "pageInfo": {"hasNextPage": false, "endCursor": null}});
            let data = if body["query"].as_str().unwrap_or_default().contains("repository(owner:") {
                json!({"repository": {"id": "R_1", "issues": connection}})
            } else {
                json!({"viewer": {"issues": connection}})
            };
            ResponseTemplate::new(200).set_body_json(json!({"data": data}))
        })
        .with_priority(1)
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_string_contains("viewer { id login name avatarUrl }"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": {
            "viewer": { "id": "U_1", "login": "alice", "name": null, "avatarUrl": null }
        } })))
        .mount(server)
        .await;
    let node = pr_node(42, "OPEN", "feature", "old/base");
    let mut closed = pr_node(9, "CLOSED", "old/base", "main");
    closed["headRef"] = Value::Null;
    closed["closedAt"] = json!(Utc::now().to_rfc3339());
    mount_scan(server, "viewer", vec![node.clone()], Vec::new()).await;
    mount_scan(server, "repository", vec![node], vec![closed]).await;
    Mock::given(method("GET"))
        .and(path("/user/repos"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
            "node_id": "R_1", "name": "app", "full_name": "octo/app",
            "owner": { "login": "octo", "type": "Organization" }, "private": false,
            "default_branch": "main", "permissions": { "maintain": true, "push": true, "pull": true }
        }])))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/search/issues"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "total_count": 1, "incomplete_results": false
        })))
        .mount(server)
        .await;
    mount_artifacts_status(server, 404).await;
    mount_head(server, "aaa1110").await;
}

async fn run_sync(artifacts_enabled: bool) {
    let server = MockServer::start().await;
    mount_sync(&server).await;
    let db = test_db().await;
    let generation = seed_account(&db.pool, ACCOUNT).await;
    // Keep the seeded demo repositories and pull requests out of this pass.
    for sql in [
        "UPDATE repo_scopes SET included = 0 WHERE account_id = ?1",
        "DELETE FROM pr_roles WHERE account_id = ?1",
    ] {
        sqlx::query(sql)
            .bind(ACCOUNT)
            .execute(&db.pool)
            .await
            .expect("isolate demo data");
    }
    let key = MasterKey::parse("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=").expect("key");
    let credentials = StoredCredentials {
        access_token: synthetic_token(),
        refresh_token: None,
    };
    let blob = key
        .encrypt_credentials(ACCOUNT, "pat", &credentials)
        .expect("encrypt");
    let record = EncryptedCredentialRecord {
        auth_mode: "pat".to_owned(),
        nonce_b64: blob.nonce_b64,
        ciphertext_b64: blob.ciphertext_b64,
        access_expires_at: None,
        refresh_expires_at: None,
        updated_at: Utc::now(),
        generation,
    };
    storage::save_encrypted_credentials(&db.pool, ACCOUNT, &record)
        .await
        .expect("save credentials");
    let (events, _receiver) = broadcast::channel(16);
    let sync = SyncCoordinator::new(
        db.pool.clone(),
        ACCOUNT.to_owned(),
        client(&server),
        Some(key),
        None,
        Arc::new(AppMetrics::new()),
        events,
        Duration::from_secs(60),
        artifacts_enabled,
    );

    let done = sync.run_once().await.expect("sync");
    assert_eq!(done.phase, "done");
    assert!(done.coverage_complete);
    assert!(sync.last_error().await.is_none());
    for scheduled in [false, true] {
        if scheduled {
            assert!(sync.run_scheduled().await.unwrap().coverage_complete);
        }
        let parents:Vec<String> = sqlx::query_scalar(
            "SELECT parent_pr_id FROM dependency_edges WHERE account_id=?1 AND pr_id='PR_42' AND kind='deleted_branch'"
        ).bind(ACCOUNT).fetch_all(&db.pool).await.unwrap();
        assert_eq!(parents, vec!["PR_9"], "scheduled={scheduled}");
    }
    let requests = server.received_requests().await.expect("recording");
    let artifact_hits = requests
        .iter()
        .filter(|r| r.url.path().ends_with("/artifacts"))
        .count();
    if artifacts_enabled {
        assert!(artifact_hits > 0);
        assert_artifacts_unknown(&db.pool).await;
    } else {
        assert_eq!(artifact_hits, 0);
    }
}

#[tokio::test]
async fn sync_respects_artifacts_disabled_flag_and_handles_preview_404_nonfatally() {
    run_sync(false).await;
    run_sync(true).await;
}

#[tokio::test]
async fn extended_timeline_deleted_head_and_stacked_dependency_graph() {
    let server = MockServer::start().await;
    let at = Utc::now().to_rfc3339();
    let mut base = pr_node(10, "OPEN", "stack/base", "main");
    base["timelineItems"] = json!({ "nodes": [
        { "__typename": "ReadyForReviewEvent", "id": "E1", "createdAt": at },
        { "__typename": "HeadRefForcePushedEvent", "id": "E2", "createdAt": at },
        { "__typename": "CrossReferencedEvent", "id": "E3", "createdAt": at, "source": {
            "__typename": "Issue", "id": "I_99", "number": 99, "title": "tracked",
            "state": "OPEN", "url": "https://github.com/octo/app/issues/99",
            "repository": { "nameWithOwner": "octo/app" }
        } },
        { "__typename": "CrossReferencedEvent", "id": "E4", "createdAt": at, "source": {
            "__typename": "PullRequest", "id": "PR_11", "number": 11
        } }
    ] });
    let child = pr_node(11, "OPEN", "stack/child", "stack/base");
    let mut invisible_pr = pr_node(15, "OPEN", "stack/hidden", "unknown/parent");
    invisible_pr["timelineItems"] = json!({ "nodes": [
        { "__typename": "CrossReferencedEvent", "id": "E5", "createdAt": at,
          "source": { "__typename": "PullRequest" } }
    ] });
    let mut closed = pr_node(9, "CLOSED", "old/base", "main");
    closed["headRef"] = Value::Null;
    closed["closedAt"] = json!(at);
    let open = vec![
        base,
        child,
        invisible_pr,
        pr_node(12, "OPEN", "cyc/a", "cyc/b"),
        pr_node(13, "OPEN", "cyc/b", "cyc/a"),
        pr_node(14, "OPEN", "follow-up", "old/base"),
    ];
    mount_scan(&server, "repository", open, vec![closed]).await;

    let since = Utc::now() - TimeDelta::days(30);
    let result = client(&server)
        .fetch_repo_prs(
            &synthetic_token(),
            "octo",
            "app",
            "R_1",
            "U_1",
            since,
            Some("main"),
        )
        .await
        .expect("scan");
    let unknown = client(&server)
        .fetch_repo_prs(&synthetic_token(), "octo", "app", "R_1", "U_1", since, None)
        .await
        .expect("scan without default branch");
    assert!(!unknown.complete);
    assert!(unknown.prs.iter().all(|pr| !pr.replace_dependencies));
    assert!(
        serde_json::to_string(&unknown.report)
            .unwrap()
            .contains("default_branch")
    );
    let mismatch = client(&server)
        .fetch_repo_prs(
            &synthetic_token(),
            "octo",
            "app",
            "R_other",
            "U_1",
            since,
            Some("main"),
        )
        .await;
    assert!(mismatch.is_err());
    let requests = server.received_requests().await.unwrap();
    assert!(
        requests
            .iter()
            .all(|request| !String::from_utf8_lossy(&request.body).contains("defaultBranchRef"))
    );
    let pr = |number: i64| {
        result
            .prs
            .iter()
            .find(|p| p.number == number)
            .expect("pull request")
    };
    let has_edge = |number: i64, kind: fn(&DependencyKind) -> bool, parent: Option<&str>| {
        pr(number)
            .dependencies
            .iter()
            .any(|e| kind(&e.kind) && e.parent_pr_id.as_deref() == parent)
    };

    assert!(pr(10).ready_at.is_some());
    for wanted in ["ready_for_review", "force_pushed"] {
        assert!(pr(10).events.iter().any(|e| e.event_type == wanted));
    }
    assert!(
        pr(10).issues.iter().any(|i| {
            i.issue_number == 99 && matches!(i.link_kind, IssueLinkKind::CrossReference)
        })
    );
    let verified = |k: &DependencyKind| matches!(k, DependencyKind::Verified);
    let invisible = |k: &DependencyKind| matches!(k, DependencyKind::InvisibleParent);
    let cycle = |k: &DependencyKind| matches!(k, DependencyKind::Cycle);
    let deleted = |k: &DependencyKind| matches!(k, DependencyKind::DeletedBranch);
    assert!(has_edge(11, verified, Some("PR_10")));
    assert!(!has_edge(11, invisible, None));
    assert!(has_edge(15, invisible, None));
    assert!(has_edge(12, cycle, Some("PR_13")));
    assert!(has_edge(13, cycle, Some("PR_12")));
    assert!(pr(9).head_ref_deleted);
    assert!(has_edge(14, deleted, Some("PR_9")));
}

#[tokio::test]
async fn analytics_computes_merge_latency_strictly_over_merged_prs() {
    let db = test_db().await;
    seed_account(&db.pool, ACCOUNT).await;
    let analytics = storage::get_analytics(&db.pool, ACCOUNT, 90, Utc::now())
        .await
        .expect("analytics");
    let latency = &analytics.merge_latency;
    assert!(latency.sample_size > 0);
    let p50 = latency.p50_hours.expect("p50");
    let p90 = latency.p90_hours.expect("p90");
    assert!(p90 >= p50);

    let open_only = test_db().await;
    seed_account(&open_only.pool, ACCOUNT).await;
    sqlx::query(
        "UPDATE pull_requests SET state = 'open', merged_at = NULL, closed_at = NULL
         WHERE account_id = ?1",
    )
    .bind(ACCOUNT)
    .execute(&open_only.pool)
    .await
    .expect("reopen all");
    sqlx::query(
        "UPDATE pull_requests SET state = 'closed', closed_at = CURRENT_TIMESTAMP, merged_at = NULL
         WHERE account_id = ?1 AND rowid = (
             SELECT MIN(rowid) FROM pull_requests WHERE account_id = ?1
         )",
    )
    .bind(ACCOUNT)
    .execute(&open_only.pool)
    .await
    .expect("close one unmerged");
    let analytics = storage::get_analytics(&open_only.pool, ACCOUNT, 90, Utc::now())
        .await
        .expect("analytics");
    assert_eq!(analytics.merge_latency.sample_size, 0);
    assert!(analytics.merge_latency.p50_hours.is_none());
    assert!(analytics.merge_latency.p90_hours.is_none());
}
