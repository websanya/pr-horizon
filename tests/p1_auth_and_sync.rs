//! P1 integration tests: real `SQLite` plus a `wiremock` GitHub.

#![forbid(unsafe_code)]
#![recursion_limit = "256"]
#![allow(clippy::too_many_lines)]

#[path = "p1_auth_and_sync/manifest.rs"]
mod manifest;

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use chrono::{DateTime, TimeDelta, Utc};
use pr_horizon::assets;
use pr_horizon::auth::{
    LocalPasswordVerifier, MasterKey, StoredCredentials, hash_password_argon2id,
};
use pr_horizon::github::{GitHubAppConfig, GitHubClient, GitHubConfig};
use pr_horizon::http_api::{AppState, P1Services, SyncState, build_router_with_services};
use pr_horizon::storage;
use pr_horizon::sync::SyncCoordinator;
use pr_horizon::telemetry::AppMetrics;
use secrecy::SecretString;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tempfile::TempDir;
use tokio::sync::{Mutex, broadcast};
use tower::ServiceExt;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Respond, ResponseTemplate};

const ACCOUNT: &str = "local";

const INITIAL: u8 = 0;
const MERGED: u8 = 1;
const REPO_REVOKED: u8 = 2;
const REFRESH_REVOKED: u8 = 3;

struct Fixture {
    dir: TempDir,
    pool: SqlitePool,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}?mode=rwc", dir.path().join("p1.db").display());
    let pool = storage::init_pool(&url).await.unwrap();
    Fixture { dir, pool }
}

fn router(pool: &SqlitePool, has_local_auth: bool, services: P1Services) -> Router {
    let (event_tx, _) = broadcast::channel(64);
    let state = AppState {
        pool: pool.clone(),
        account_id: ACCOUNT.to_owned(),
        demo_mode: false,
        allow_non_loopback: false,
        has_local_auth,
        bound_host: None,
        csp_header: assets::compute_csp_header(),
        metrics: Arc::new(AppMetrics::new()),
        event_tx,
        started_at: Instant::now(),
        sync_state: Arc::new(Mutex::new(SyncState::default())),
    };
    build_router_with_services(state, services)
}

async fn call(
    router: &Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "127.0.0.1");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let response = router
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let value = if headers
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"text/html"))
    {
        Value::String(String::from_utf8(bytes.to_vec()).unwrap())
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, headers, value)
}

fn master_key() -> MasterKey {
    MasterKey::parse(&MasterKey::generate_base64().unwrap()).unwrap()
}

fn github_app() -> GitHubAppConfig {
    GitHubAppConfig {
        client_id: "Iv1.test".to_owned(),
        client_secret: SecretString::from("app-secret".to_owned()),
        redirect_url: "http://127.0.0.1:8787/api/v1/auth/github/callback".to_owned(),
    }
}

fn client(server: &MockServer) -> GitHubClient {
    GitHubClient::new(GitHubConfig {
        api_base_url: server.uri(),
        oauth_base_url: server.uri(),
    })
    .unwrap()
}

fn coordinator(
    pool: &SqlitePool,
    server: &MockServer,
    key: MasterKey,
    app: Option<GitHubAppConfig>,
) -> SyncCoordinator {
    let (event_tx, _) = broadcast::channel(64);
    SyncCoordinator::new(
        pool.clone(),
        ACCOUNT.to_owned(),
        client(server),
        Some(key),
        app,
        Arc::new(AppMetrics::new()),
        event_tx,
        Duration::from_secs(120),
        false,
    )
}

async fn count(pool: &SqlitePool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

async fn stored_credentials(pool: &SqlitePool, key: &MasterKey) -> StoredCredentials {
    let record = storage::load_encrypted_credentials(pool, ACCOUNT)
        .await
        .unwrap()
        .expect("credentials stored");
    let blob = pr_horizon::auth::EncryptedBlob {
        nonce_b64: record.nonce_b64,
        ciphertext_b64: record.ciphertext_b64,
    };
    key.decrypt_credentials(ACCOUNT, &record.auth_mode, &blob)
        .unwrap()
}

#[derive(Clone)]
struct FakeGitHub {
    base: String,
    phase: Arc<AtomicU8>,
    now: DateTime<Utc>,
}

impl FakeGitHub {
    async fn mount(server: &MockServer) -> Arc<AtomicU8> {
        let phase = Arc::new(AtomicU8::new(INITIAL));
        let fake = Self {
            base: server.uri(),
            phase: Arc::clone(&phase),
            now: Utc::now(),
        };
        Mock::given(any()).respond_with(fake).mount(server).await;
        phase
    }

    fn ago(&self, hours: i64) -> String {
        (self.now - TimeDelta::hours(hours)).to_rfc3339()
    }

    fn rest_repo(id: &str, name: &str) -> Value {
        json!({
            "id": 1, "node_id": id, "name": name, "full_name": format!("octo/{name}"),
            "owner": { "login": "octo", "type": "User" }, "private": true,
            "visibility": "private", "archived": false, "fork": false, "default_branch": "main",
            "permissions": { "admin": true, "maintain": true, "push": true,
                             "triage": true, "pull": true }
        })
    }

    fn repos(&self, request: &wiremock::Request) -> ResponseTemplate {
        let revoked = self.phase.load(Ordering::SeqCst) >= REPO_REVOKED;
        let etag = if revoked { "\"v2\"" } else { "\"v1\"" };
        if request
            .url
            .query_pairs()
            .any(|(k, v)| k == "page" && v == "2")
        {
            return ResponseTemplate::new(200)
                .set_body_json(json!([Self::rest_repo("R_lib", "lib")]));
        }
        let matches = request
            .headers
            .get("if-none-match")
            .and_then(|v| v.to_str().ok())
            == Some(etag);
        if matches {
            return ResponseTemplate::new(304).insert_header("etag", etag);
        }
        if revoked {
            return ResponseTemplate::new(200)
                .insert_header("etag", etag)
                .set_body_json(json!([Self::rest_repo("R_lib", "lib")]));
        }
        let next = format!("<{}/user/repos?page=2>; rel=\"next\"", self.base);
        ResponseTemplate::new(200)
            .insert_header("etag", etag)
            .insert_header("link", next.as_str())
            .set_body_json(json!([Self::rest_repo("R_app", "app")]))
    }

    fn pr(&self, id: &str, number: i64, head: &str, base: &str, external: bool) -> Value {
        let (repo_id, owner, name, visibility) = if external {
            ("R_ext", "other", "public", "PUBLIC")
        } else {
            ("R_app", "octo", "app", "PRIVATE")
        };
        let repo = json!({
            "id": repo_id, "name": name, "nameWithOwner": format!("{owner}/{name}"),
            "owner": { "__typename": "User", "login": owner },
            "isPrivate": !external, "visibility": visibility,
            "isArchived": false, "isFork": false, "viewerPermission": "ADMIN"
        });
        let page = json!({ "hasNextPage": false, "endCursor": null });
        let author = if number == 2 {
            json!({ "__typename": "User", "id": "U_other", "login": "contrib" })
        } else {
            json!({ "__typename": "User", "id": "U_viewer", "login": "octo" })
        };
        let reviewer = json!({ "__typename": "User", "id": "U_rev", "login": "rev" });
        let sha = format!("sha-{number}");
        let first = number == 1;
        let checks = if first {
            json!([{
                "__typename": "CheckRun", "id": "CR_1", "databaseId": 1, "name": "test",
                "status": "COMPLETED", "conclusion": "FAILURE", "isRequired": true,
                "startedAt": self.ago(3), "completedAt": self.ago(2),
                "detailsUrl": "https://ci.example/1",
                "checkSuite": { "app": { "name": "CI", "slug": "ci" } }
            }])
        } else {
            json!([])
        };
        let reviews = if first {
            json!([{
                "id": "RV_1", "state": "CHANGES_REQUESTED", "body": "please fix",
                "submittedAt": self.ago(2), "author": reviewer.clone(),
                "commit": { "oid": sha.clone() }
            }])
        } else {
            json!([])
        };
        let threads = if first {
            json!([{
                "id": "TH_1", "path": "src/a.rs", "line": 3, "isResolved": false,
                "isOutdated": false,
                "comments": { "pageInfo": page.clone(), "nodes": [{
                    "id": "C_1", "body": "nit", "createdAt": self.ago(2),
                    "updatedAt": self.ago(2), "author": reviewer
                }] }
            }])
        } else {
            json!([])
        };
        let issues = if first {
            json!([{
                "id": "I_9", "number": 9, "title": "bug", "state": "OPEN",
                "url": "https://github.com/octo/app/issues/9",
                "repository": { "nameWithOwner": "octo/app" }
            }])
        } else {
            json!([])
        };
        let empty = json!({ "totalCount": 0, "pageInfo": page.clone(), "nodes": [] });
        json!({
            "__typename": "PullRequest", "id": id, "number": number,
            "title": format!("change {number}"),
            "url": format!("https://github.com/{owner}/{name}/pull/{number}"),
            "state": "OPEN", "isDraft": false, "isInMergeQueue": false,
            "createdAt": self.ago(48), "updatedAt": self.ago(1),
            "closedAt": null, "mergedAt": null, "mergeable": "MERGEABLE",
            "mergeQueueEntry": null,
            "reviewDecision": if first { json!("CHANGES_REQUESTED") } else { Value::Null },
            "additions": 1, "deletions": 1, "changedFiles": 1,
            "author": author,
            "headRefName": head, "headRefOid": sha.clone(), "headRef": { "name": head },
            "headRepository": repo.clone(),
            "baseRefName": base, "baseRefOid": "base-sha",
            "baseRepository": repo.clone(), "repository": repo,
            "labels": empty.clone(), "comments": empty.clone(), "timelineItems": empty,
            "reviews": { "pageInfo": page.clone(), "nodes": reviews },
            "latestReviews": { "pageInfo": page.clone(), "nodes": reviews },
            "reviewThreads": { "pageInfo": page.clone(), "nodes": threads },
            "closingIssuesReferences": { "pageInfo": page.clone(), "nodes": issues },
            "commits": { "totalCount": 1, "pageInfo": page.clone(), "nodes": [{ "commit": {
                "oid": sha, "committedDate": self.ago(3),
                "statusCheckRollup": {
                    "state": if first { "FAILURE" } else { "SUCCESS" },
                    "contexts": { "pageInfo": page, "nodes": checks }
                }
            } }] }
        })
    }

    fn graphql(&self, request: &wiremock::Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        let query = body["query"].as_str().unwrap_or_default();
        let phase = self.phase.load(Ordering::SeqCst);

        let first = self.pr("PR_1", 1, "feature-a", "main", false);
        let stacked = self.pr("PR_2", 2, "feature-b", "feature-a", false);
        let external = self.pr("PR_7", 7, "patch", "main", true);
        let (app, authored) = match phase {
            INITIAL => (
                vec![first.clone(), stacked.clone()],
                vec![first.clone(), external.clone()],
            ),
            MERGED => (vec![first.clone()], vec![first.clone(), external.clone()]),
            _ => (Vec::new(), vec![external.clone()]),
        };
        // A refresh-token test only needs repository rows, not pull requests.
        let page = json!({ "hasNextPage": false, "endCursor": null });
        let connection = |nodes: &[Value]| {
            json!({ "nodes": nodes, "pageInfo": page, "totalCount": nodes.len(),
                    "issueCount": nodes.len() })
        };
        let rate = json!({ "cost": 1, "limit": 5000, "remaining": 4999,
                           "resetAt": (self.now + TimeDelta::hours(1)).to_rfc3339() });

        let data = if query.contains("nodes(ids") {
            let mut merged = stacked;
            merged["state"] = json!("MERGED");
            merged["mergedAt"] = json!(self.ago(0));
            merged["closedAt"] = json!(self.ago(0));
            merged["updatedAt"] = json!(self.ago(0));
            let known = match phase {
                INITIAL | MERGED => vec![first, merged, external],
                _ => vec![external],
            };
            let nodes: Vec<Value> = body["variables"]["ids"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|id| {
                    known
                        .iter()
                        .find(|pr| pr["id"] == *id)
                        .cloned()
                        .unwrap_or(Value::Null)
                })
                .collect();
            json!({ "nodes": nodes, "rateLimit": rate })
        } else if query.contains("repository(") {
            let is_app = body["variables"]["name"] == "app";
            let is_open = body["variables"]["states"]
                .as_array()
                .is_none_or(|states| states.iter().any(|s| s == "OPEN"));
            let nodes: &[Value] = if is_app && is_open { &app } else { &[] };
            json!({ "repository": { "id": if is_app { "R_app" } else { "R_lib" },
                                    "defaultBranchRef": { "name": "main" },
                                    "issues": connection(&[]),
                                    "pullRequests": connection(nodes) },
                    "rateLimit": rate })
        } else {
            json!({
                "viewer": { "id": "U_viewer", "login": "octo", "name": "Octo",
                            "avatarUrl": "https://example/a.png",
                            "issues": connection(&[]), "pullRequests": connection(&authored) },
                "node": { "id": "U_viewer", "issues": connection(&[]), "pullRequests": connection(&authored) },
                "search": connection(&authored),
                "rateLimit": rate
            })
        };
        ResponseTemplate::new(200).set_body_json(json!({ "data": data }))
    }

    fn token(&self, request: &wiremock::Request) -> ResponseTemplate {
        let refresh = String::from_utf8_lossy(&request.body).contains("refresh_token");
        if refresh && self.phase.load(Ordering::SeqCst) == REFRESH_REVOKED {
            return ResponseTemplate::new(200)
                .set_body_json(json!({ "error": "bad_refresh_token" }));
        }
        let (access, refresh_token, expires_in) = if refresh {
            ("ghu_second", "ghr_second", 28_800)
        } else {
            ("ghu_first", "ghr_first", 1)
        };
        ResponseTemplate::new(200).set_body_json(json!({
            "access_token": access, "refresh_token": refresh_token, "token_type": "bearer",
            "expires_in": expires_in, "refresh_token_expires_in": 15_897_600
        }))
    }
}

impl Respond for FakeGitHub {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        match request.url.path() {
            "/graphql" => self.graphql(request),
            "/user/repos" => self.repos(request),
            "/search/issues" => {
                let total = if self.phase.load(Ordering::SeqCst) >= REPO_REVOKED {
                    1
                } else {
                    2
                };
                ResponseTemplate::new(200)
                    .set_body_json(json!({"total_count":total,"incomplete_results":false}))
            }
            "/user" => ResponseTemplate::new(200).set_body_json(json!({
                "id": 1, "node_id": "U_viewer", "login": "octo", "name": "Octo",
                "avatar_url": "https://example/a.png"
            })),
            "/login/oauth/access_token" => self.token(request),
            _ => ResponseTemplate::new(404),
        }
    }
}

#[test]
fn master_key_roundtrip_and_aad_isolation() {
    let key = master_key();
    let credentials = StoredCredentials {
        access_token: "access".to_owned(),
        refresh_token: None,
    };
    let blob = key
        .encrypt_credentials(ACCOUNT, "pat", &credentials)
        .unwrap();
    let back = key.decrypt_credentials(ACCOUNT, "pat", &blob).unwrap();
    assert_eq!(back.access_token, "access");
    assert!(key.decrypt_credentials("other", "pat", &blob).is_err());
    assert!(
        key.decrypt_credentials(ACCOUNT, "github_app", &blob)
            .is_err()
    );
    assert!(
        master_key()
            .decrypt_credentials(ACCOUNT, "pat", &blob)
            .is_err()
    );
}

#[tokio::test]
async fn local_auth_login_csrf_and_logout_flow() {
    let fx = fixture().await;
    let pass = ["synthetic", "local", "input"].join("-");
    let mismatch = ["other", "local", "input"].join("-");
    let hash = hash_password_argon2id(&pass).unwrap();
    let services = P1Services {
        password_verifier: Some(LocalPasswordVerifier::parse(&hash).unwrap()),
        ..P1Services::default()
    };
    let app = router(&fx.pool, true, services);

    for uri in [
        "/api/v1/preferences",
        "/api/v1/sync/settings",
        "/events",
        "/metrics",
    ] {
        let (status, _, _) = call(&app, "GET", uri, &[], None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    let (status, _, body) = call(&app, "GET", "/api/v1/auth/status", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["authenticated"], false);
    assert!(body["csrf_token"].is_null());

    let wrong = Some(json!({ "password": mismatch }));
    let (status, _, _) = call(&app, "POST", "/api/v1/auth/login", &[], wrong).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let right = Some(json!({ "password": pass }));
    let (status, headers, body) = call(&app, "POST", "/api/v1/auth/login", &[], right).await;
    assert_eq!(status, StatusCode::OK);
    let set_cookie = headers[header::SET_COOKIE].to_str().unwrap();
    assert!(set_cookie.contains("HttpOnly"));
    let cookie = set_cookie.split(';').next().unwrap().to_owned();
    let csrf = body["csrf_token"].as_str().unwrap().to_owned();

    let (_, _, body) = call(
        &app,
        "GET",
        "/api/v1/auth/status",
        &[("cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(body["authenticated"], true);
    assert_eq!(body["csrf_token"], csrf.as_str());

    let views = json!({ "saved_views": [
        { "name": "mine" },
        { "id": "bugs", "name": "Bugs", "params": {"view":"mine"},
          "issueFilters": {"state":"open","bucket":"assigned","label":"bug","q":"","repo":"octo/app"} }
    ] });
    for headers in [
        vec![("cookie", cookie.as_str())],
        vec![("cookie", cookie.as_str()), ("x-csrf-token", "wrong")],
    ] {
        let (status, _, _) = call(
            &app,
            "PATCH",
            "/api/v1/preferences",
            &headers,
            Some(views.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let (status, _, _) = call(
        &app,
        "PATCH",
        "/api/v1/sync/settings",
        &[("cookie", &cookie)],
        Some(json!({"mode":"fixed", "interval_seconds":600})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let authed = [("cookie", cookie.as_str()), ("x-csrf-token", csrf.as_str())];
    let (status, _, _) = call(
        &app,
        "PATCH",
        "/api/v1/preferences",
        &authed,
        Some(views.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, body) = call(&app, "GET", "/api/v1/preferences", &authed, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["saved_views"], views["saved_views"]);

    let (status, headers, _) = call(&app, "POST", "/api/v1/auth/logout", &authed, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    let (status, _, _) = call(&app, "GET", "/api/v1/preferences", &authed, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn oauth_pkce_exchange_refresh_and_revocation_purge() {
    let fx = fixture().await;
    let server = MockServer::start().await;
    let phase = FakeGitHub::mount(&server).await;
    let key = master_key();
    let sync = coordinator(&fx.pool, &server, key.clone(), Some(github_app()));
    let services = P1Services {
        sync: Some(sync.clone()),
        master_key: Some(key.clone()),
        github_app: Some(github_app()),
        github_client: Some(client(&server)),
        ..P1Services::default()
    };
    let app = router(&fx.pool, false, services);

    let (status, _, start_body) = call(&app, "POST", "/api/v1/auth/github/start", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    let url = reqwest::Url::parse(start_body["authorize_url"].as_str().unwrap()).unwrap();
    let param = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    let state = param("state").unwrap();
    assert!(param("code_challenge").is_some());

    let callback = format!("/api/v1/auth/github/callback?code=abc&state={state}");
    let cross_site = [("sec-fetch-site", "cross-site")];
    let (status, headers, _) = call(&app, "GET", &callback, &cross_site, None).await;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(headers[header::LOCATION], "/");
    assert_eq!(
        stored_credentials(&fx.pool, &key).await.access_token,
        "ghu_first"
    );
    let (_, headers, _) = call(&app, "GET", &callback, &[], None).await;
    assert_eq!(headers[header::LOCATION], "/?auth_error=invalid_state");
    let denied = "/api/v1/auth/github/callback?error=access_denied";
    let (_, headers, _) = call(&app, "GET", denied, &[], None).await;
    assert_eq!(headers[header::LOCATION], "/?auth_error=access_denied");

    let (_, _, status) = call(&app, "GET", "/api/v1/auth/status", &[], None).await;
    assert_eq!(status["sync_in_progress"], true);
    sync.run_once().await.unwrap();
    assert!(!sync.is_sync_in_progress());
    let refreshed = stored_credentials(&fx.pool, &key).await;
    assert_eq!(refreshed.access_token, "ghu_second");
    assert_eq!(refreshed.refresh_token.as_deref(), Some("ghr_second"));
    assert!(count(&fx.pool, "SELECT COUNT(*) FROM repositories").await > 0);

    opt_in_automatic(&app, &[]).await;
    sync.run_once().await.unwrap();
    phase.store(REFRESH_REVOKED, Ordering::SeqCst);
    sqlx::query("UPDATE encrypted_credentials SET access_expires_at = ?1")
        .bind(Utc::now() - TimeDelta::hours(1))
        .execute(&fx.pool)
        .await
        .unwrap();
    // On refresh revocation, credentials are cleared for re-auth while cached data is kept
    // so a lost refresh rotation never wipes local state.
    let _ = sync.run_once().await;
    assert!(
        storage::load_encrypted_credentials(&fx.pool, ACCOUNT)
            .await
            .unwrap()
            .is_none()
    );
    let (auth_mode, coverage): (String, bool) =
        sqlx::query_as("SELECT auth_mode, coverage_complete FROM accounts WHERE id = ?1")
            .bind(ACCOUNT)
            .fetch_one(&fx.pool)
            .await
            .unwrap();
    assert_eq!(auth_mode, "unconfigured");
    assert!(!coverage);
    assert_eq!(
        count(&fx.pool, "SELECT COUNT(*) FROM repositories").await,
        3
    );
}

async fn list(app: &Router, query: &str) -> Vec<Value> {
    let uri = format!("/api/v1/prs?{query}");
    let (status, _, body) = call(app, "GET", &uri, &[], None).await;
    assert_eq!(status, StatusCode::OK);
    body["items"].as_array().unwrap().clone()
}

fn by_number(items: &[Value], number: i64) -> &Value {
    items
        .iter()
        .find(|item| item["number"] == number)
        .unwrap_or_else(|| panic!("pull request #{number} missing"))
}

#[tokio::test]
async fn local_login_first_sync_and_no_restart_after_success() {
    let fx = fixture().await;
    let server = MockServer::start().await;
    FakeGitHub::mount(&server).await;
    let key = master_key();
    // Connect via PAT without a coordinator: connected, never synced, and
    // nothing queued or running.
    let connect = router(
        &fx.pool,
        false,
        P1Services {
            master_key: Some(key.clone()),
            github_client: Some(client(&server)),
            ..P1Services::default()
        },
    );
    let (status, _, body) = call(
        &connect,
        "POST",
        "/api/v1/auth/pat",
        &[],
        Some(json!({ "token": "synthetic_input" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["github_connected"], true);
    assert!(body["last_sync_at"].is_null());

    let pass = ["synthetic", "local", "input"].join("-");
    let hash = hash_password_argon2id(&pass).unwrap();
    let sync = coordinator(&fx.pool, &server, key.clone(), None);
    let services = P1Services {
        password_verifier: Some(LocalPasswordVerifier::parse(&hash).unwrap()),
        master_key: Some(key),
        github_client: Some(client(&server)),
        sync: Some(sync.clone()),
        ..P1Services::default()
    };
    let app = router(&fx.pool, true, services);

    // The first local login schedules the initial pass and reports it.
    let (status, headers, body) = call(
        &app,
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(json!({ "password": pass })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["sync_in_progress"], true);
    let session = headers[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let cookie = [("cookie", session.as_str())];
    let (_, _, public) = call(&app, "GET", "/api/v1/auth/status", &[], None).await;
    assert_eq!(public["sync_in_progress"], false);

    // GET auth/status stays read-only: still queued, nothing synced yet.
    let (status, _, body) = call(&app, "GET", "/api/v1/auth/status", &cookie, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["authenticated"], true);
    assert_eq!(body["sync_in_progress"], true);
    assert!(body["last_sync_at"].is_null());

    // Discovery alone cannot count as a completed sync, even after a fresh login.
    sync.run_once().await.unwrap();
    let (_, _, status) = call(&app, "GET", "/api/v1/auth/status", &cookie, None).await;
    assert_eq!(status["repository_mode"], "pending");
    assert!(status["last_sync_at"].is_null());
    let auth = [
        cookie[0],
        ("x-csrf-token", status["csrf_token"].as_str().unwrap()),
    ];
    opt_in_automatic(&app, &auth).await;
    sync.run_once().await.unwrap();
    let (status, _, body) = call(&app, "GET", "/api/v1/auth/status", &cookie, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["sync_in_progress"], false);
    assert!(!body["last_sync_at"].is_null());

    // A later login must not schedule another pass.
    let (status, _, body) = call(
        &app,
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(json!({ "password": pass })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["sync_in_progress"], false);
}

#[tokio::test]
async fn pat_onboarding_full_sync_and_reconciliation() {
    let fx = fixture().await;
    let server = MockServer::start().await;
    let phase = FakeGitHub::mount(&server).await;
    let key = master_key();
    // No coordinator in the router, so only the explicit `run_once` calls sync.
    let services = P1Services {
        master_key: Some(key.clone()),
        github_client: Some(client(&server)),
        ..P1Services::default()
    };
    let app = router(&fx.pool, false, services);

    let token = Some(json!({ "token": "ghp_test" }));
    let (status, _, body) = call(&app, "POST", "/api/v1/auth/pat", &[], token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["github_connected"], true);
    assert_eq!(body["auth_mode"], "pat");
    assert!(!body.to_string().contains("ghp_test"));

    storage::put_etag(&fx.pool, ACCOUNT, "user_repos", "\"v1\"", Utc::now())
        .await
        .unwrap();
    let sync = coordinator(&fx.pool, &server, key, None);
    opt_in_automatic(&app, &[]).await;
    sync.run_once().await.unwrap();

    let maintained = list(&app, "view=maintainer").await;
    assert_eq!(maintained.len(), 2);
    let first = by_number(&maintained, 1);
    assert_eq!(first["roles"].as_array().unwrap().len(), 2);
    assert_eq!(first["check_state"], "failure");
    assert_eq!(first["changes_requested"], 1);
    assert_eq!(first["unresolved_threads"], 1);
    assert_eq!(first["issue_count"], 1);
    assert_eq!(by_number(&maintained, 2)["dependency_count"], 1);
    let mine = list(&app, "view=authored").await;
    assert_eq!(mine.len(), 2);
    by_number(&mine, 7);
    assert_eq!(
        count(&fx.pool, "SELECT COUNT(*) FROM pull_requests").await,
        3
    );

    // A multi-page discovery must not cache a page-1 ETag for later pages.
    sync.run_once().await.unwrap();
    let requests = server.received_requests().await.unwrap();
    assert!(
        !requests
            .iter()
            .any(|r| { r.url.path() == "/user/repos" && r.headers.contains_key("if-none-match") })
    );
    assert_eq!(list(&app, "view=maintainer").await.len(), 2);

    phase.store(MERGED, Ordering::SeqCst);
    sync.run_once().await.unwrap();
    assert_eq!(list(&app, "view=maintainer").await.len(), 1);
    let merged = list(&app, "view=maintainer&state=merged").await;
    assert_eq!(by_number(&merged, 2)["state"], "merged");

    phase.store(REPO_REVOKED, Ordering::SeqCst);
    // First complete miss increments the counter and suppresses ETag caching; the repository
    // stays until a second complete discovery confirms it is gone.
    sync.run_once().await.unwrap();
    assert_eq!(
        count(
            &fx.pool,
            "SELECT COUNT(*) FROM repositories WHERE id = 'R_app'"
        )
        .await,
        1
    );
    sync.run_once().await.unwrap();
    assert_eq!(
        count(
            &fx.pool,
            "SELECT COUNT(*) FROM repositories WHERE id = 'R_app'"
        )
        .await,
        0
    );
    // Now discovery fits on one page with nothing awaiting purge, so the next sync sends If-None-Match.
    sync.run_once().await.unwrap();
    let requests = server.received_requests().await.unwrap();
    assert!(
        requests
            .iter()
            .any(|r| { r.url.path() == "/user/repos" && r.headers.contains_key("if-none-match") })
    );
    assert_eq!(list(&app, "view=maintainer").await, [] as [Value; 0]);
    let mine = list(&app, "view=authored").await;
    assert_eq!(mine.len(), 1);
    by_number(&mine, 7);

    let views = json!({ "saved_views": [{ "name": "hot" }] });
    let (status, _, _) = call(
        &app,
        "PATCH",
        "/api/v1/preferences",
        &[],
        Some(views.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, _, body) = call(&app, "GET", "/api/v1/preferences", &[], None).await;
    assert_eq!(body["saved_views"], views["saved_views"]);

    let (status, _, body) = call(&app, "POST", "/api/v1/auth/disconnect", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["github_connected"], false);
    for sql in [
        "SELECT COUNT(*) FROM encrypted_credentials",
        "SELECT COUNT(*) FROM repositories",
        "SELECT COUNT(*) FROM pull_requests",
        "SELECT COUNT(*) FROM http_etags",
    ] {
        assert_eq!(count(&fx.pool, sql).await, 0, "{sql}");
    }
    let (status, _, body) = call(&app, "POST", "/api/v1/sync", &[], None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "github_not_connected");
}

#[tokio::test]
async fn rate_limit_429_sets_backoff_and_halts() {
    let fx = fixture().await;
    let server = MockServer::start().await;
    FakeGitHub::mount(&server).await;
    let key = master_key();
    let services = P1Services {
        master_key: Some(key.clone()),
        github_client: Some(client(&server)),
        ..P1Services::default()
    };
    let app = router(&fx.pool, false, services);
    let token = Some(json!({ "token": "ghp_test" }));
    let (status, _, _) = call(&app, "POST", "/api/v1/auth/pat", &[], token).await;
    assert_eq!(status, StatusCode::OK);

    server.reset().await;
    Mock::given(any())
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "60")
                .insert_header("x-ratelimit-remaining", "0"),
        )
        .mount(&server)
        .await;

    let sync = coordinator(&fx.pool, &server, key, None);
    let _ = sync.run_once().await;
    let budget = storage::get_rate_budget(&fx.pool, ACCOUNT)
        .await
        .unwrap()
        .unwrap();
    assert!(budget.backoff_until.is_some_and(|until| until > Utc::now()));
    assert!(sync.last_error().await.is_some());

    let before = server.received_requests().await.unwrap().len();
    let _ = sync.run_once().await;
    assert_eq!(server.received_requests().await.unwrap().len(), before);
}

#[tokio::test]
async fn preferences_rejects_oversized_or_non_array() {
    let fx = fixture().await;
    let app = router(&fx.pool, false, P1Services::default());
    for views in [
        json!({ "name": "not an array" }),
        json!("text"),
        json!(["x".repeat(33 * 1024)]),
    ] {
        let body = Some(json!({ "saved_views": views }));
        let (status, _, _) = call(&app, "PATCH", "/api/v1/preferences", &[], body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn pat_ui_connection_suppresses_env_bootstrap() {
    let fx = fixture().await;
    let server = MockServer::start().await;
    FakeGitHub::mount(&server).await;
    let services = P1Services {
        master_key: Some(master_key()),
        github_client: Some(client(&server)),
        ..P1Services::default()
    };
    let app = router(&fx.pool, false, services);

    let token = Some(json!({ "token": "ghp_test" }));
    let (status, _, _) = call(&app, "POST", "/api/v1/auth/pat", &[], token).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        storage::is_bootstrap_suppressed(&fx.pool, ACCOUNT)
            .await
            .unwrap()
    );
}

/// Behaves like `FakeGitHub`, except that repository discovery is filtered by SAML SSO.
struct SsoPartialGitHub(FakeGitHub);

impl Respond for SsoPartialGitHub {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        if request.url.path() != "/user/repos" {
            return self.0.respond(request);
        }
        ResponseTemplate::new(200)
            .insert_header("x-github-sso", "partial-results; organizations=123")
            .insert_header("etag", "\"sso-partial\"")
            .set_body_json(json!([]))
    }
}

#[tokio::test]
async fn sso_partial_discovery_skips_etag_and_purge() {
    const APP_ROWS: &str = "SELECT COUNT(*) FROM repositories WHERE id = 'R_app'";
    const APP_MISSES: &str = "SELECT missing_discovery_count FROM repositories WHERE id = 'R_app'";
    let fx = fixture().await;
    let server = MockServer::start().await;
    FakeGitHub::mount(&server).await;
    let key = master_key();
    let sync = coordinator(&fx.pool, &server, key.clone(), None);
    let services = P1Services {
        sync: Some(sync.clone()),
        master_key: Some(key.clone()),
        github_client: Some(client(&server)),
        ..P1Services::default()
    };
    let app = router(&fx.pool, false, services);

    let token = Some(json!({ "token": "ghp_test" }));
    let (status, _, _) = call(&app, "POST", "/api/v1/auth/pat", &[], token).await;
    assert_eq!(status, StatusCode::OK);
    opt_in_automatic(&app, &[]).await;
    sync.run_once().await.unwrap();
    assert_eq!(count(&fx.pool, APP_ROWS).await, 1);

    server.reset().await;
    // In this phase no pull request refers to `R_app`, so a complete discovery would purge it.
    let fake = FakeGitHub {
        base: server.uri(),
        phase: Arc::new(AtomicU8::new(REPO_REVOKED)),
        now: Utc::now(),
    };
    Mock::given(any())
        .respond_with(SsoPartialGitHub(fake))
        .mount(&server)
        .await;
    sync.run_once().await.unwrap();
    sync.run_once().await.unwrap();

    assert_eq!(count(&fx.pool, APP_ROWS).await, 1);
    assert_eq!(count(&fx.pool, APP_MISSES).await, 0);
    let (_, _, issue_page) = call(&app, "GET", "/api/v1/issues", &[], None).await;
    assert_eq!(issue_page["complete"], false);
    assert_eq!(
        count(
            &fx.pool,
            "SELECT COUNT(*) FROM repositories WHERE id = 'R_app' AND default_branch IS NULL"
        )
        .await,
        1
    );
    assert_eq!(count(&fx.pool, "SELECT COUNT(*) FROM http_etags").await, 0);
    let requests = server.received_requests().await.unwrap();
    let discoveries: Vec<_> = requests
        .iter()
        .filter(|r| r.url.path() == "/user/repos")
        .collect();
    assert!(discoveries.len() >= 2);
    assert!(
        discoveries
            .iter()
            .all(|r| !r.headers.contains_key("if-none-match"))
    );

    let (_, _, status) = call(&app, "GET", "/api/v1/auth/status", &[], None).await;
    assert_eq!(status["coverage_complete"], false);
    let issue = &status["coverage_issues"][0];
    assert_eq!(issue["stage"], "Repositories");
    assert!(issue["reason"].as_str().unwrap().contains("SSO"));
    assert_eq!(status["coverage_omitted"], 0);
    let gated = router(
        &fx.pool,
        true,
        P1Services {
            sync: Some(sync.clone()),
            ..P1Services::default()
        },
    );
    let (_, _, public) = call(&gated, "GET", "/api/v1/auth/status", &[], None).await;
    assert_eq!(public["coverage_issues"], json!([]));
    assert!(public["sync_error"].is_null());

    server.reset().await;
    FakeGitHub::mount(&server).await;
    sync.run_once().await.unwrap();
    let (_, _, status) = call(&app, "GET", "/api/v1/auth/status", &[], None).await;
    assert_eq!(status["coverage_complete"], true);
    assert_eq!(status["coverage_issues"], json!([]));
    assert!(sync.last_error().await.is_none());

    // Disconnect without clearing the in-memory report. Its generation is no longer visible.
    server.reset().await;
    Mock::given(any())
        .respond_with(SsoPartialGitHub(FakeGitHub {
            base: server.uri(),
            phase: Arc::new(AtomicU8::new(INITIAL)),
            now: Utc::now(),
        }))
        .mount(&server)
        .await;
    sync.run_once().await.unwrap();
    assert!(sync.last_error().await.is_some());
    storage::purge_account_github_data(&fx.pool, ACCOUNT)
        .await
        .unwrap();
    assert!(sync.last_error().await.is_none());
}

#[tokio::test]
async fn coverage_reports_readable_context_without_raw_graphql_errors() {
    let server = MockServer::start().await;
    let fake = FakeGitHub {
        base: server.uri(),
        phase: Arc::new(AtomicU8::new(INITIAL)),
        now: Utc::now(),
    };
    let since = fake.now - TimeDelta::days(30);
    Mock::given(any())
        .respond_with(move |req: &wiremock::Request| {
            if req.url.path() == "/search/issues" {
                return ResponseTemplate::new(200)
                    .set_body_json(json!({"total_count":2,"incomplete_results":false}));
            }
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            let mut prs = vec![];
            let mut errors = vec![];
            if body["variables"]["states"][0] == "OPEN" {
                let mut pr = fake.pr("PR_7", 7, "feature", "main", true);
                pr["labels"]["pageInfo"]["hasNextPage"] = json!(true);
                prs.push(pr);
                for field in ["headRef", "timelineItems"] {
                    errors.push(json!({"type":"FORBIDDEN", "message":"private payload",
                    "path":["viewer","pullRequests","nodes",0,field,"private path"]}));
                }
            }
            ResponseTemplate::new(200).set_body_json(json!({"data":{"viewer":{"pullRequests":{
            "nodes":prs,"totalCount":prs.len(),"pageInfo":{"hasNextPage":false}
        }}},"errors":errors}))
        })
        .mount(&server)
        .await;
    let result = client(&server)
        .fetch_authored_prs("test", "U_viewer", since)
        .await
        .unwrap();
    assert!(!result.complete);
    let report = serde_json::to_value(result.report).unwrap();
    assert!(!report.to_string().contains("private"));
    let issues = report["coverage_issues"].as_array().unwrap();
    assert_eq!(issues.len(), 3);
    assert_eq!(issues[0]["repository"], "other/public");
    assert_eq!(issues[0]["pr_number"], 7);
    assert_eq!(issues[0]["field"], "headRef");
    assert!(issues[0]["reason"].as_str().unwrap().contains("FORBIDDEN"));
    assert_eq!(issues[1]["field"], "search");
    assert!(issues[1]["reason"].as_str().unwrap().contains("reported 2"));
    assert_eq!(issues[2]["field"], "labels");
}

#[tokio::test]
async fn coverage_authored_history_reaches_the_cutoff_on_page_six() {
    check_authored_history(None, 0).await;
}

#[tokio::test]
async fn coverage_bounds_extra_requests_without_dropping_history() {
    check_authored_history(Some(404), 50).await;
    check_authored_history(Some(403), 1).await;
}

async fn check_authored_history(page_error: Option<u16>, extra_requests: u64) {
    let server = MockServer::start().await;
    let fake = FakeGitHub {
        base: server.uri(),
        phase: Arc::new(AtomicU8::new(INITIAL)),
        now: Utc::now(),
    };
    let since = fake.now - TimeDelta::days(30);
    Mock::given(any())
        .respond_with(move |req: &wiremock::Request| {
            if req.url.path() == "/search/issues" {
                return ResponseTemplate::new(200)
                    .set_body_json(json!({"total_count": 0, "incomplete_results": false}));
            }
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            let vars = &body["variables"];
            if vars["id"].is_string() {
                return ResponseTemplate::new(page_error.unwrap());
            }
            let closed = vars["states"][0] == "CLOSED";
            let offset = vars["cursor"]
                .as_str()
                .map_or(0, |s| s.parse::<i64>().unwrap());
            let mut nodes = Vec::new();
            if closed {
                for n in offset..offset + vars["first"].as_i64().unwrap() {
                    let mut pr = fake.pr(&format!("PR_{n}"), n + 10, "feat", "main", true);
                    pr["state"] = json!("CLOSED");
                    pr["updatedAt"] = json!(fake.ago(if n < 129 { 1 } else { 31 * 24 }));
                    pr["closedAt"] = pr["updatedAt"].clone();
                    if page_error.is_some() {
                        let commit = &mut pr["commits"]["nodes"][0]["commit"];
                        commit["id"] = json!(format!("C_{n}"));
                        commit["statusCheckRollup"]["contexts"] = json!({
                            "totalCount":31, "nodes":check_runs(1..=30),
                            "pageInfo":{"hasNextPage":true,"endCursor":"after-30"}
                        });
                    }
                    nodes.push(pr);
                }
            }
            ResponseTemplate::new(200).set_body_json(json!({"data":{"viewer":{"pullRequests":{
                "nodes": nodes, "totalCount": if closed { 200 } else { 0 },
                "pageInfo":{"hasNextPage":closed,"endCursor":(offset + 25).to_string()}
            }}}}))
        })
        .expect(8 + extra_requests)
        .mount(&server)
        .await;
    let res = client(&server)
        .fetch_authored_prs("test", "U_viewer", since)
        .await
        .unwrap();
    assert_eq!(res.items.len(), 129);
    assert_eq!(res.items.last().unwrap().pr.id, "PR_128");
    assert_eq!(res.complete, page_error.is_none());
    if page_error.is_some() {
        let report = serde_json::to_value(res.report).unwrap();
        assert_eq!(
            report["coverage_issues"][0]["field"],
            "statusCheckRollup.contexts"
        );
        assert!(
            report["coverage_issues"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("30 checks")
        );
        assert_eq!(report["coverage_omitted"], 97);
    }
}

fn check_runs(ids: std::ops::RangeInclusive<i64>) -> Vec<Value> {
    ids.map(|id| {
        json!({
            "__typename": "CheckRun", "name": format!("ci-{id}"), "databaseId": id,
            "status": "COMPLETED", "conclusion": if id == 113 { "FAILURE" } else { "SUCCESS" }
        })
    })
    .collect()
}

fn last_check_page() -> Value {
    json!({"data":{
        "node":{"oid":"sha-10","statusCheckRollup":{"contexts":{
            "totalCount":113, "nodes":check_runs(31..=113), "pageInfo":{"hasNextPage":false}
        }}},
        "rateLimit":{"remaining":4999}
    }})
}

async fn checks_server(remaining: i64, continuation: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    let fake = FakeGitHub {
        base: server.uri(),
        phase: Arc::new(AtomicU8::new(INITIAL)),
        now: Utc::now(),
    };
    let mut pr = fake.pr("P10", 10, "feat", "main", false);
    let commit = &mut pr["commits"]["nodes"][0]["commit"];
    commit["id"] = json!("C10");
    commit["statusCheckRollup"]["contexts"] = json!({
        "totalCount":113, "nodes":check_runs(1..=30),
        "pageInfo":{"hasNextPage":true,"endCursor":"after-30"}
    });
    Mock::given(any())
        .respond_with(move |req: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            let vars = &body["variables"];
            if vars["id"] == "C10" && vars["cursor"] == "after-30" {
                return continuation.clone();
            }
            let rate = json!({"remaining": remaining});
            let data = if vars["ids"] == json!(["P10"]) {
                json!({"nodes":[pr],"rateLimit":rate})
            } else {
                let nodes = if vars["states"][0] == "OPEN" {
                    json!([pr])
                } else {
                    json!([])
                };
                json!({"repository":{"id":"R_app","pullRequests":{
                    "nodes":nodes, "pageInfo":{"hasNextPage":false}
                }},"rateLimit":rate})
            };
            ResponseTemplate::new(200).set_body_json(json!({"data":data}))
        })
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn coverage_reconcile_reads_the_late_failure_and_budget() {
    let server = checks_server(
        5000,
        ResponseTemplate::new(200).set_body_json(last_check_page()),
    )
    .await;
    let result = client(&server)
        .reconcile_open_nodes("test", "U_viewer", &["P10".into()])
        .await
        .unwrap();
    let pr = &result.items[0].pr;
    assert_eq!(pr.checks.len(), 113);
    assert_eq!(pr.checks[112].conclusion.as_deref(), Some("failure"));
    assert!(pr.checks_observable && result.complete);
    assert_eq!(result.rate_budget.graphql_remaining, Some(4999));
}

#[tokio::test]
async fn coverage_inconsistent_check_pages_leave_the_pr_partial() {
    let mut wrong_head = last_check_page();
    wrong_head["data"]["node"]["oid"] = json!("other");
    let mut different_total = last_check_page();
    different_total["data"]["node"]["statusCheckRollup"]["contexts"]["totalCount"] = json!(114);
    let mut repeated_cursor = last_check_page();
    repeated_cursor["data"]["node"]["statusCheckRollup"]["contexts"]["pageInfo"] =
        json!({"hasNextPage":true,"endCursor":"after-30"});
    let mut duplicate = last_check_page();
    duplicate["data"]["node"]["statusCheckRollup"]["contexts"]["nodes"][0]["databaseId"] = json!(1);
    for (page, accepted) in [
        (wrong_head, 30),
        (different_total, 30),
        (repeated_cursor, 113),
        (duplicate, 112),
    ] {
        let server = checks_server(5000, ResponseTemplate::new(200).set_body_json(page)).await;
        let result = client(&server)
            .reconcile_open_nodes("test", "U_viewer", &["P10".into()])
            .await
            .unwrap();
        assert!(!result.complete);
        assert!(!result.items[0].pr.checks_observable);
        assert_eq!(result.items[0].pr.checks.len(), accepted);
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }
}

#[tokio::test]
async fn coverage_check_paging_obeys_the_reserve_and_retry_after() {
    let limited = ResponseTemplate::new(429).insert_header("retry-after", "60");
    let server = checks_server(199, limited.clone()).await;
    let result = client(&server)
        .reconcile_open_nodes("test", "U_viewer", &["P10".into()])
        .await
        .unwrap();
    assert!(!result.complete && !result.items[0].pr.checks_observable);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    let server = checks_server(5000, limited).await;
    let err = client(&server)
        .reconcile_open_nodes("test", "U_viewer", &["P10".into()])
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        pr_horizon::github::GitHubError::RateLimited {
            retry_after_secs: Some(60)
        }
    ));
}

#[tokio::test]
async fn coverage_incomplete_resync_keeps_known_failures_on_the_same_head() {
    let fx = fixture().await;
    let now = Utc::now();
    storage::upsert_account(
        &fx.pool, ACCOUNT, "U_viewer", "octo", None, None, "pat", now,
    )
    .await
    .unwrap();
    let mut page = last_check_page();
    let extra = &mut page["data"]["node"]["statusCheckRollup"]["contexts"]["nodes"];
    extra[81]["name"] = json!("ci-late");
    extra[81]["checkSuite"] = json!({"app":{"slug":"status"}});
    extra[82] =
        json!({"__typename":"StatusContext","id":"S113","context":"ci-late","state":"FAILURE"});
    let server = checks_server(5000, ResponseTemplate::new(200).set_body_json(&page)).await;
    let repo = client(&server)
        .reconcile_open_nodes("test", "U_viewer", &["P10".into()])
        .await
        .unwrap()
        .items
        .remove(0)
        .repo;
    storage::upsert_discovered_repos(&fx.pool, ACCOUNT, "octo", &[repo], true, now)
        .await
        .unwrap();

    let mut error = page.clone();
    error["errors"] = json!([{"type":"FORBIDDEN", "message":"cannot read checks"}]);
    let broken = checks_server(5000, ResponseTemplate::new(200).set_body_json(error)).await;
    page["data"]["node"]["statusCheckRollup"]["contexts"]["nodes"][82]["id"] = json!("S114");
    page["data"]["node"]["statusCheckRollup"]["contexts"]["nodes"][82]["context"] =
        json!("CI-Late");
    page["data"]["node"]["statusCheckRollup"]["contexts"]["nodes"][82]["state"] = json!("SUCCESS");
    let mut partial = page.clone();
    partial["data"]["node"]["statusCheckRollup"]["contexts"]["nodes"][0] = Value::Null;
    let replaced = checks_server(5000, ResponseTemplate::new(200).set_body_json(partial)).await;
    page["data"]["node"]["statusCheckRollup"]["contexts"]["nodes"][82]["id"] = json!("S115");
    let recovered = checks_server(5000, ResponseTemplate::new(200).set_body_json(page)).await;
    for (server, received, failures) in [
        (&server, 113, 1),
        (&broken, 30, 1),
        (&replaced, 112, 0),
        (&recovered, 113, 0),
    ] {
        let result = client(server)
            .fetch_repo_prs(
                "test",
                "octo",
                "app",
                "R_app",
                "U_viewer",
                now - TimeDelta::days(30),
                Some("main"),
            )
            .await
            .unwrap();
        assert_eq!(result.complete, received == 113);
        assert_eq!(result.prs[0].checks_observable, received == 113);
        assert_eq!(result.prs[0].checks.len(), received);
        storage::upsert_synced_pr_batch(&fx.pool, ACCOUNT, &result.prs, Utc::now())
            .await
            .unwrap();
        assert_eq!(
            count(&fx.pool, "SELECT COUNT(*) FROM check_runs").await,
            113
        );
        assert_eq!(
            count(
                &fx.pool,
                "SELECT COUNT(*) FROM check_runs WHERE conclusion = 'failure'"
            )
            .await,
            failures
        );
    }
}

struct MissingDefaultBranch(FakeGitHub);

impl Respond for MissingDefaultBranch {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        if request.url.path() != "/user/repos" {
            return self.0.respond(request);
        }
        let mut repo = FakeGitHub::rest_repo("R_app", "app");
        repo.as_object_mut().unwrap().remove("default_branch");
        ResponseTemplate::new(200)
            .insert_header("etag", "\"missing-branch\"")
            .set_body_json(json!([repo, FakeGitHub::rest_repo("R_lib", "lib")]))
    }
}

#[tokio::test]
async fn missing_default_branch_preserves_dependencies_and_forces_rediscovery() {
    let fx = fixture().await;
    let server = MockServer::start().await;
    FakeGitHub::mount(&server).await;
    let key = master_key();
    let sync = coordinator(&fx.pool, &server, key.clone(), None);
    let services = P1Services {
        sync: Some(sync.clone()),
        master_key: Some(key.clone()),
        github_client: Some(client(&server)),
        ..P1Services::default()
    };
    let app = router(&fx.pool, false, services);
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/v1/auth/pat",
        &[],
        Some(json!({"token": "ghp_test"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    opt_in_automatic(&app, &[]).await;
    sync.run_once().await.unwrap();
    let before = list(&app, "view=maintainer").await;
    assert_eq!(by_number(&before, 2)["dependency_count"], 1);

    server.reset().await;
    Mock::given(any())
        .respond_with(MissingDefaultBranch(FakeGitHub {
            base: server.uri(),
            phase: Arc::new(AtomicU8::new(INITIAL)),
            now: Utc::now(),
        }))
        .mount(&server)
        .await;
    sync.run_once().await.unwrap();
    let branch: Option<String> = sqlx::query_scalar(
        "SELECT default_branch FROM repositories WHERE account_id = ?1 AND id = 'R_app'",
    )
    .bind(ACCOUNT)
    .fetch_one(&fx.pool)
    .await
    .unwrap();
    assert_eq!(branch, None);
    let after = list(&app, "view=maintainer").await;
    assert_eq!(by_number(&after, 2)["dependency_count"], 1);
    let (_, _, status) = call(&app, "GET", "/api/v1/auth/status", &[], None).await;
    assert_eq!(status["coverage_complete"], false);
    assert!(
        status["coverage_issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue["field"] == "default_branch")
    );
    sync.run_once().await.unwrap();
    let requests = server.received_requests().await.unwrap();
    assert!(
        requests
            .iter()
            .filter(|r| r.url.path() == "/user/repos")
            .all(|r| !r.headers.contains_key("if-none-match"))
    );
}

async fn opt_in_automatic(app: &Router, headers: &[(&str, &str)]) {
    let (_, _, status) = call(app, "GET", "/api/v1/auth/status", headers, None).await;
    let generation = status["selection_generation"]
        .as_u64()
        .expect("selection_generation in auth/status");
    let (code, _, _) = call(
        app,
        "POST",
        "/api/v1/scopes/select",
        headers,
        Some(json!({
            "generation": generation,
            "mode": "automatic",
            "repo_ids": [],
        })),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
}

#[tokio::test]
async fn scopes_select_validation_scoping_and_stale_generation() {
    let fx = fixture().await;
    let server = MockServer::start().await;
    FakeGitHub::mount(&server).await;
    let key = master_key();
    let services = P1Services {
        master_key: Some(key.clone()),
        github_client: Some(client(&server)),
        ..P1Services::default()
    };
    let sync = coordinator(&fx.pool, &server, key, None);
    let app = router(
        &fx.pool,
        false,
        P1Services {
            sync: Some(sync.clone()),
            ..services
        },
    );

    // Onboarding: PAT account starts in pending repository mode.
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/v1/auth/pat",
        &[],
        Some(json!({ "token": "ghp_test" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (_, _, public) = call(&app, "GET", "/api/v1/auth/status", &[], None).await;
    assert_eq!(public["repository_mode"], "pending");
    let generation = public["selection_generation"]
        .as_u64()
        .expect("selection_generation");

    // First pass while pending: repo discovery only, nothing synced.
    sync.run_once().await.unwrap();
    let (_, _, body) = call(&app, "GET", "/api/v1/auth/status", &[], None).await;
    assert!(body["last_sync_at"].is_null());
    assert_eq!(list(&app, "view=maintainer").await.len(), 0);

    assert_eq!(
        count(&fx.pool, "SELECT COUNT(*) FROM pull_requests").await,
        0
    );
    assert_eq!(
        count(
            &fx.pool,
            "SELECT COUNT(*) FROM repo_scopes WHERE included = 1"
        )
        .await,
        0
    );
    for req in server.received_requests().await.unwrap() {
        assert_ne!(req.url.path(), "/search/issues");
        if req.url.path() == "/graphql" {
            let payload: Value = serde_json::from_slice(&req.body).unwrap();
            assert!(!payload["query"].as_str().unwrap().contains("pullRequests"));
            assert!(!payload["query"].as_str().unwrap().contains("issues(first:"));
        }
    }

    // selected mode rejects empty and unknown repo ids.
    let (code, _, body) = call(
        &app,
        "POST",
        "/api/v1/scopes/select",
        &[],
        Some(json!({ "generation": generation, "mode": "selected", "repo_ids": [] })),
    )
    .await;
    assert!(code.is_client_error(), "empty repo_ids: {body}");

    let (code, _, body) = call(
        &app,
        "POST",
        "/api/v1/scopes/select",
        &[],
        Some(json!({ "generation": generation, "mode": "selected", "repo_ids": ["R_nope"] })),
    )
    .await;
    assert!(code.is_client_error(), "unknown repo id: {body}");

    // Opt in to R_app.
    let (code, _, body) = call(
        &app,
        "POST",
        "/api/v1/scopes/select",
        &[],
        Some(json!({ "generation": generation, "mode": "selected", "repo_ids": ["R_app"] })),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let (_, _, public) = call(&app, "GET", "/api/v1/auth/status", &[], None).await;
    assert_eq!(public["repository_mode"], "selected");

    let (code, _, ids) = call(&app, "GET", "/api/v1/scopes/select", &[], None).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(ids, json!(["R_app"]));

    // Rerun: both queues sync, scoped to R_app only.
    let before = server.received_requests().await.unwrap().len();
    sync.run_once().await.unwrap();
    let (_, _, body) = call(&app, "GET", "/api/v1/auth/status", &[], None).await;
    assert!(!body["last_sync_at"].is_null());

    let maintained = list(&app, "view=maintainer").await;
    let authored = list(&app, "view=authored").await;
    assert_eq!(maintained.len(), 2);
    assert_eq!(authored.len(), 1);
    for pr in maintained.iter().chain(authored.iter()) {
        assert_eq!(pr["repo_id"], "R_app");
    }

    // The viewer identity probe is allowed, but no global authored query.
    let requests = server.received_requests().await.unwrap();
    let mut scoped = 0;
    let mut scoped_issues = 0;
    for request in &requests[before..] {
        assert_ne!(request.url.path(), "/search/issues");
        if request.url.path() != "/graphql" {
            continue;
        }
        let payload: Value = serde_json::from_slice(&request.body).unwrap();
        let query = payload["query"].as_str().unwrap_or_default();
        if query.contains("pullRequests") {
            assert_eq!(payload["variables"]["name"], "app");
            scoped += 1;
        }
        if query.contains("issues(first:") {
            assert_eq!(payload["variables"]["name"], "app");
            scoped_issues += 1;
        }
    }
    assert_eq!(scoped, 2);
    assert_eq!(scoped_issues, 2);

    // Generation rotated by the select: the old one is stale and rejected.
    let (code, _, body) = call(
        &app,
        "POST",
        "/api/v1/scopes/select",
        &[],
        Some(json!({ "generation": generation, "mode": "automatic", "repo_ids": [] })),
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    let (code, _, _) = call(&app,"POST","/api/v1/scopes/select",&[],
        Some(json!({"generation":public["selection_generation"],"mode":"selected","repo_ids":["R_lib"]}))).await;
    assert_eq!(code, StatusCode::OK);
    sync.run_once().await.unwrap();
    assert_eq!(
        count(&fx.pool, "SELECT COUNT(*) FROM pull_requests").await,
        2
    );
    assert_eq!(list(&app, "view=authored").await.len(), 0);
}

#[tokio::test]
async fn issue_sync_respects_modes_and_preserves_partial_data() {
    let fx = fixture().await;
    let server = MockServer::start().await;
    FakeGitHub::mount(&server).await;
    let partial = Arc::new(AtomicU8::new(0));
    let issue_partial = Arc::clone(&partial);
    let node_partial = Arc::clone(&partial);
    Mock::given(wiremock::matchers::path("/graphql"))
        .and(wiremock::matchers::body_string_contains("... on Issue { ...IssueFields }"))
        .respond_with(move |request: &wiremock::Request| {
            let payload: Value = serde_json::from_slice(&request.body).unwrap();
            let ids = payload["variables"]["ids"].as_array().unwrap();
            if node_partial.load(Ordering::SeqCst) == 6 {
                return ResponseTemplate::new(200).set_body_json(json!({
                    "data": {"nodes": [null, null]},
                    "errors": [
                        {"type": "NOT_FOUND", "path": ["nodes", 0]},
                        {"type": "INTERNAL", "path": ["nodes", 1, "comments"]}
                    ]
                }));
            }
            let errors: Vec<Value> = ids.iter().enumerate().map(|(index, _)| json!({
                "type": if node_partial.load(Ordering::SeqCst) == 2 { "NOT_FOUND" } else { "FORBIDDEN" },
                "path": ["nodes", index]
            })).collect();
            ResponseTemplate::new(200).set_body_json(json!({"data": {"nodes": vec![Value::Null; ids.len()]}, "errors": errors}))
        }).with_priority(1).mount(&server).await;
    Mock::given(wiremock::matchers::path("/graphql"))
        .and(wiremock::matchers::body_string_contains("issues(first:"))
        .respond_with(move |request: &wiremock::Request| {
            if matches!(issue_partial.load(Ordering::SeqCst), 1 | 6) {
                return ResponseTemplate::new(200).set_body_json(json!({"data": {}, "errors": [{"type": "FORBIDDEN"}]}));
            }
            let payload: Value = serde_json::from_slice(&request.body).unwrap();
            let query = payload["query"].as_str().unwrap();
            let repository = query.contains("repository(owner:");
            let is_app = payload["variables"]["name"] == "app";
            let is_open = payload["variables"]["states"][0] == "OPEN" && issue_partial.load(Ordering::SeqCst) != 2;
            let node = |id: &str, repo_id: &str, name: &str| json!({
                "id": id, "number": 19, "title": "Example issue", "state": "OPEN", "stateReason": null,
                "author": {"id": "U_viewer", "login": "octo"}, "body": "Details", "locked": false,
                "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z", "closedAt": null,
                "repository": {"id": repo_id, "name": name, "nameWithOwner": format!("octo/{name}"), "visibility": "PUBLIC", "isArchived": false, "isFork": false, "owner": {"__typename": "User", "login": "octo"}},
                "labels": {"nodes": [{"name": "bug"}], "pageInfo": {"hasNextPage": false}},
                "assignees": {"nodes": [{"login": "octo"}], "pageInfo": {"hasNextPage": false}},
                "milestone": null, "comments": {"totalCount": 1, "nodes": [{"id": "C_1", "author": {"login": "octo"}, "body": "Comment", "createdAt": "2026-01-01T00:00:00Z"}]}
            });
            let phase = issue_partial.load(Ordering::SeqCst);
            if phase == 4 && !is_open {
                return ResponseTemplate::new(500);
            }
            let mut nodes = if !is_open { vec![] } else if repository && is_app { vec![node("I_app", "R_app", "app")] } else if repository { vec![] } else { vec![node("I_external", "R_external", "external")] };
            if phase == 5 && !nodes.is_empty() {
                nodes.push(nodes[0].clone());
            }
            let connection = json!({"nodes": nodes, "totalCount": nodes.len(), "pageInfo": {"hasNextPage": issue_partial.load(Ordering::SeqCst) == 3, "endCursor": null}});
            let data = if repository { json!({"repository": {"id": if is_app { "R_app" } else { "R_lib" }, "issues": connection}}) } else { json!({"viewer": {"issues": connection}}) };
            ResponseTemplate::new(200).set_body_json(json!({"data": data}))
        })
        .with_priority(1).mount(&server).await;
    let key = master_key();
    let app = router(
        &fx.pool,
        false,
        P1Services {
            master_key: Some(key.clone()),
            github_client: Some(client(&server)),
            ..P1Services::default()
        },
    );
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/v1/auth/pat",
        &[],
        Some(json!({"token": "ghp_test"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let sync = coordinator(&fx.pool, &server, key, None);
    sync.run_once().await.unwrap();
    let requests = server.received_requests().await.unwrap();
    assert!(
        !requests
            .iter()
            .any(|r| String::from_utf8_lossy(&r.body).contains("issues(first:"))
    );
    opt_in_automatic(&app, &[]).await;
    assert_eq!(sync.run_once().await.unwrap().phase, "done");
    assert_eq!(count(&fx.pool, "SELECT COUNT(*) FROM issues").await, 2);
    let detail: String = sqlx::query_scalar("SELECT detail_json FROM issues WHERE id = 'I_app'")
        .fetch_one(&fx.pool)
        .await
        .unwrap();
    let detail: Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(detail["description"], "Details");
    assert_eq!(detail["comments"][0]["text"], "Comment");
    partial.store(3, Ordering::SeqCst);
    assert_eq!(sync.run_once().await.unwrap().phase, "partial");
    assert_eq!(count(&fx.pool, "SELECT COUNT(*) FROM issues").await, 2);
    partial.store(1, Ordering::SeqCst);
    assert_eq!(sync.run_once().await.unwrap().phase, "partial");
    assert_eq!(count(&fx.pool, "SELECT COUNT(*) FROM issues").await, 2);
    assert_eq!(
        count(&fx.pool, "SELECT COUNT(*) FROM visible_issues").await,
        0
    );
    partial.store(0, Ordering::SeqCst);
    assert_eq!(sync.run_once().await.unwrap().phase, "done");
    assert_eq!(
        count(&fx.pool, "SELECT COUNT(*) FROM visible_issues").await,
        2
    );
    partial.store(6, Ordering::SeqCst);
    assert_eq!(sync.run_once().await.unwrap().phase, "partial");
    assert_eq!(
        count(&fx.pool, "SELECT COUNT(*) FROM visible_issues").await,
        1
    );
    assert_eq!(count(&fx.pool, "SELECT COUNT(*) FROM issues").await, 2);
    partial.store(5, Ordering::SeqCst);
    assert_eq!(sync.run_once().await.unwrap().phase, "partial");
    sqlx::query("UPDATE issues SET state = 'closed'")
        .execute(&fx.pool)
        .await
        .unwrap();
    partial.store(2, Ordering::SeqCst);
    assert_eq!(sync.run_once().await.unwrap().phase, "done");
    assert_eq!(count(&fx.pool, "SELECT COUNT(*) FROM issues").await, 0);
    partial.store(4, Ordering::SeqCst);
    assert_eq!(sync.run_once().await.unwrap().phase, "partial");
    assert_eq!(
        count(&fx.pool, "SELECT COUNT(*) FROM visible_issues").await,
        2
    );
}

#[tokio::test]
async fn pr_scans_can_skip_closed_history() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(|req: &wiremock::Request| {
            if req.url.path() == "/search/issues" {
                return ResponseTemplate::new(200)
                    .set_body_json(json!({"total_count": 0, "incomplete_results": false}));
            }
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            assert_eq!(body["variables"]["states"], json!(["OPEN"]));
            let connection = json!({"nodes": [], "totalCount": 0,
                "pageInfo": {"hasNextPage": false, "endCursor": null}});
            ResponseTemplate::new(200).set_body_json(json!({"data": {
                "repository": {"id": "R_1", "pullRequests": connection},
                "viewer": {"pullRequests": connection}
            }}))
        })
        .mount(&server)
        .await;
    let github = client(&server);
    assert!(
        github
            .fetch_repo_prs("test", "octo", "app", "R_1", "U_1", None, Some("main"))
            .await
            .unwrap()
            .complete
    );
    assert!(
        github
            .fetch_authored_prs("test", "U_1", None)
            .await
            .unwrap()
            .complete
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
}

#[tokio::test]
async fn sync_settings_validate_and_persist_per_account() {
    let fx = fixture().await;
    let app = router(&fx.pool, false, P1Services::default());
    let path = "/api/v1/sync/settings";
    for bad in [
        json!({"mode":"turbo","interval_seconds":60}),
        json!({"mode":"fixed","interval_seconds":59}),
        json!({"mode":"automatic","interval_seconds":86401}),
        json!({"mode":"fixed","interval_seconds":"fast"}),
        json!({"mode":"fixed","interval_seconds":600,"account_id":"other"}),
    ] {
        let (status, _, _) = call(&app, "PATCH", path, &[], Some(bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    for interval in [60, 86400] {
        let (status, _, out) = call(
            &app,
            "PATCH",
            path,
            &[],
            Some(json!({"mode":"fixed","interval_seconds":interval})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(out["effective_interval_seconds"], interval);
        assert!(out["last_cost"].is_null());
        let next = router(&fx.pool, false, P1Services::default());
        let (_, _, saved) = call(&next, "GET", path, &[], None).await;
        assert_eq!(saved["mode"], "fixed");
        assert_eq!(saved["interval_seconds"], interval);
    }
    pr_horizon::http_api::ensure_account(&fx.pool, "other")
        .await
        .unwrap();
    let other: Option<i64> =
        sqlx::query_scalar("SELECT sync_interval_seconds FROM accounts WHERE id='other'")
            .fetch_one(&fx.pool)
            .await
            .unwrap();
    assert!(other.is_none());
}

#[tokio::test]
async fn sync_settings_report_full_scheduled_and_manual_costs() {
    let fx = fixture().await;
    let server = MockServer::start().await;
    FakeGitHub::mount(&server).await;
    let key = master_key();
    let sync = coordinator(&fx.pool, &server, key.clone(), None);
    let app = router(
        &fx.pool,
        false,
        P1Services {
            sync: Some(sync.clone()),
            master_key: Some(key),
            github_client: Some(client(&server)),
            ..P1Services::default()
        },
    );
    let path = "/api/v1/sync/settings";
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/v1/auth/pat",
        &[],
        Some(json!({"token":"synthetic_input"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    opt_in_automatic(&app, &[]).await;
    sync.run_once().await.unwrap();
    let (_, _, first) = call(&app, "GET", path, &[], None).await;
    assert_eq!(first["mode"], "automatic");
    assert_eq!(first["interval_seconds"], 120);
    assert_eq!(first["included_history"], true);
    assert!(first["next_sync_at"].is_string());
    assert!(first["prs_at"].is_string());
    assert!(first["issues_at"].is_string());
    assert!(first["history_at"].is_string());
    let history = first["history_cost"].as_i64().unwrap();
    assert!(history > 0);
    sync.run_scheduled().await.unwrap();
    let (_, _, scheduled) = call(&app, "GET", path, &[], None).await;
    assert_eq!(scheduled["included_history"], false);
    assert_eq!(scheduled["history_at"], first["history_at"]);
    assert_eq!(scheduled["history_cost"], 0);
    assert_eq!(
        scheduled["last_cost"],
        first["last_cost"].as_i64().unwrap() - history
    );
    sync.run_once().await.unwrap();
    let (_, _, manual) = call(&app, "GET", path, &[], None).await;
    assert_eq!(manual["included_history"], true);
    assert_eq!(manual["history_cost"], history);
    let (_, _, saved) = call(
        &app,
        "PATCH",
        path,
        &[],
        Some(json!({"mode":"fixed","interval_seconds":600})),
    )
    .await;
    assert_ne!(saved["next_sync_at"], manual["next_sync_at"]);
    assert_eq!(saved["history_at"], manual["history_at"]);
}
