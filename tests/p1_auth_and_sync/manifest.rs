//! Manifest registration uses a synthetic GitHub host, never a real app.
use super::{
    FakeGitHub, LocalPasswordVerifier, Mock, MockServer, P1Services, ResponseTemplate, Router,
    StatusCode, Value, call, client, coordinator, count, fixture, github_app,
    hash_password_argon2id, header, json, master_key, router, stored_credentials,
};
use wiremock::matchers::{method, path};

const FORGET: &str = "/api/v1/auth/github/manifest/forget";
const START: &str = "/api/v1/auth/github/manifest/start";
const CALLBACK: &str = "/api/v1/auth/github/manifest/callback";
const AUTH: &str = "/api/v1/auth/status";
const INSTALL: &str = "https://github.com/apps/pr-horizon-example/installations/new";
const ORIGIN: &str = "https://dashboard.example.test";

static LOGIN_INPUT: std::sync::LazyLock<zeroize::Zeroizing<String>> =
    std::sync::LazyLock::new(|| pr_horizon::auth::mint_token().unwrap());

fn services(server: &MockServer) -> P1Services {
    let phc_hash = hash_password_argon2id(LOGIN_INPUT.as_str()).unwrap();
    P1Services {
        master_key: Some(master_key()),
        github_client: Some(client(server)),
        public_origin: Some(ORIGIN.to_owned()),
        password_verifier: Some(LocalPasswordVerifier::parse(&phc_hash).unwrap()),
        ..P1Services::default()
    }
}

async fn login(app: &Router) -> (String, String) {
    let (status, headers, body) = call(
        app,
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(json!({"password":LOGIN_INPUT.as_str()})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let cookie = headers[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    (cookie, body["csrf_token"].as_str().unwrap().to_owned())
}

fn permissions() -> Value {
    json!({"checks":"read","statuses":"read","pull_requests":"read","issues":"read","metadata":"read","actions":"read"})
}

async fn register(app: &Router, auth: &[(&str, &str)]) -> String {
    let (status, _, body) = call(app, "POST", START, auth, None).await;
    assert_eq!(status, StatusCode::OK);
    let path = body["registration_url"].as_str().unwrap();
    assert!(path.starts_with("/api/v1/auth/github/manifest/register?state="));
    let (status, headers, body) = call(app, "GET", path, auth, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    let policy = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(policy.contains("form-action https://github.com"));
    assert!(policy.contains("script-src 'sha256-"));
    let html = body.as_str().unwrap();
    let state = html
        .split_once("https://github.com/settings/apps/new?state=")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    assert_eq!(state.len(), 43);
    assert!(!path.contains(state));
    let hidden = html
        .split_once("name=\"manifest\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let manifest: Value = serde_json::from_str(&hidden.replace("&quot;", "\"")).unwrap();
    assert_eq!(manifest["default_permissions"], permissions());
    assert_eq!(manifest["public"], false);
    assert!(manifest.get("hook_attributes").is_none());
    assert_eq!(manifest["default_events"], json!([]));
    assert_eq!(manifest["redirect_url"], format!("{ORIGIN}{CALLBACK}"));
    assert_eq!(
        manifest["callback_urls"],
        json!([format!("{ORIGIN}/api/v1/auth/github/callback")])
    );
    assert_eq!(manifest["setup_url"], format!("{ORIGIN}/"));
    let (_, headers, _) = call(app, "GET", path, auth, None).await;
    assert_eq!(headers[header::LOCATION], "/?auth_error=manifest_expired");
    format!("{CALLBACK}?code=example123&state={state}")
}

async fn mount_conversion(server: &MockServer, grants: Value) {
    Mock::given(method("POST")).and(path("/app-manifests/example123/conversions"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "slug":"pr-horizon-example","client_id":"testManifestId","client_secret":"synthetic-oauth-value",
            "pem":"discarded-key-material","webhook_secret":"discarded-webhook-value","permissions":grants
        }))).expect(1).mount(server).await;
}

#[tokio::test]
async fn registration_requires_login_csrf_a_configured_origin_and_matching_session() {
    let fx = fixture().await;
    let server = MockServer::start().await;
    let mut config = services(&server);
    let app = router(&fx.pool, true, config.clone());
    let (_, _, public) = call(&app, "GET", AUTH, &[], None).await;
    assert_eq!(public["github_manifest_available"], false);
    assert!(public["github_app_install_url"].is_null());
    assert_eq!(
        call(&app, "POST", START, &[], None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (cookie, csrf) = login(&app).await;
    assert_eq!(
        call(&app, "POST", START, &[("cookie", &cookie)], None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let auth = [("cookie", cookie.as_str()), ("x-csrf-token", csrf.as_str())];
    let (_, headers, status) = call(&app, "GET", AUTH, &auth, None).await;
    assert_eq!(status["github_manifest_available"], true);
    assert!(
        !headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("form-action https://github.com")
    );
    let callback = register(&app, &auth).await;
    let (_, headers, _) = call(&app, "GET", &callback, &[], None).await;
    assert_eq!(headers[header::LOCATION], "/?auth_error=session_required");
    let (second, _) = login(&app).await;
    let (_, headers, _) = call(&app, "GET", &callback, &[("cookie", &second)], None).await;
    assert_eq!(headers[header::LOCATION], "/?auth_error=manifest_expired");
    assert!(server.received_requests().await.unwrap().is_empty());
    config.public_origin = None;
    let app = router(&fx.pool, true, config);
    assert_eq!(
        call(&app, "POST", START, &auth, None).await.0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn rejects_expanded_grants_and_consumes_the_callback() {
    let fx = fixture().await;
    let server = MockServer::start().await;
    let mut grants = permissions();
    grants["contents"] = json!("read");
    mount_conversion(&server, grants).await;
    let app = router(&fx.pool, true, services(&server));
    let (cookie, csrf) = login(&app).await;
    let auth = [("cookie", cookie.as_str()), ("x-csrf-token", csrf.as_str())];
    let callback = register(&app, &auth).await;
    for reason in ["manifest_failed", "manifest_expired"] {
        let (_, headers, _) = call(&app, "GET", &callback, &auth, None).await;
        assert_eq!(headers[header::LOCATION], format!("/?auth_error={reason}"));
    }
    assert_eq!(
        count(&fx.pool, "SELECT count(*) FROM github_app_registrations").await,
        0
    );
}

#[tokio::test]
async fn manifest_installs_once_and_supports_oauth_and_refresh_after_restart() {
    let fx = fixture().await;
    let server = MockServer::start().await;
    mount_conversion(&server, permissions()).await;
    let mut config = services(&server);
    let key = config.master_key.clone().unwrap();
    let app = router(&fx.pool, true, config.clone());
    let (cookie, csrf) = login(&app).await;
    let auth = [("cookie", cookie.as_str()), ("x-csrf-token", csrf.as_str())];
    let callback = register(&app, &auth).await;
    let (status, headers, _) = call(
        &app,
        "GET",
        &callback,
        &[("cookie", &cookie), ("sec-fetch-site", "cross-site")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(headers[header::LOCATION], INSTALL);
    assert_eq!(
        call(&app, "POST", START, &auth, None).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(&app, "GET", &callback, &auth, None).await.1[header::LOCATION],
        "/?auth_error=manifest_conflict"
    );
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert!(!requests[0].headers.contains_key("authorization"));
    server.verify().await;
    for name in ["p1.db", "p1.db-wal"] {
        let bytes = std::fs::read(fx.dir.path().join(name)).unwrap_or_default();
        for marker in [
            "synthetic-oauth-value",
            "discarded-key-material",
            "discarded-webhook-value",
        ] {
            assert!(!bytes.windows(marker.len()).any(|w| w == marker.as_bytes()));
        }
    }

    server.reset().await;
    FakeGitHub::mount(&server).await;
    let sync = coordinator(&fx.pool, &server, key.clone(), None);
    let restarted = router(
        &fx.pool,
        true,
        P1Services {
            master_key: Some(key.clone()),
            github_client: Some(client(&server)),
            public_origin: Some(ORIGIN.to_owned()),
            password_verifier: config.password_verifier.clone(),
            sync: Some(sync.clone()),
            ..P1Services::default()
        },
    );
    let (_, _, public) = call(&restarted, "GET", AUTH, &[], None).await;
    assert!(public["github_app_install_url"].is_null());
    let (_, _, status) = call(&restarted, "GET", AUTH, &auth, None).await;
    assert_eq!(status["github_app_install_url"], INSTALL);
    assert_eq!(status["github_manifest_available"], false);
    assert_eq!(status["github_app_configured"], true);
    assert!(!status.to_string().contains("synthetic-oauth-value"));
    let (_, _, body) = call(&restarted, "POST", "/api/v1/auth/github/start", &auth, None).await;
    let url = reqwest::Url::parse(body["authorize_url"].as_str().unwrap()).unwrap();
    assert!(
        url.query_pairs()
            .any(|(k, v)| k == "client_id" && v == "testManifestId")
    );
    let state = url.query_pairs().find(|(k, _)| k == "state").unwrap().1;
    let oauth = format!("/api/v1/auth/github/callback?state={state}&code=abc");
    assert_eq!(
        call(&restarted, "GET", &oauth, &auth, None).await.1[header::LOCATION],
        "/"
    );
    assert!(sync.is_sync_in_progress());
    sync.run_once().await.unwrap();
    let (_, _, pending) = call(&restarted, "GET", AUTH, &auth, None).await;
    assert_eq!(pending["repository_mode"], "pending");
    assert!(pending["last_sync_at"].is_null());
    assert_eq!(
        count(&fx.pool, "SELECT COUNT(*) FROM pull_requests").await,
        0
    );
    let path = "/api/v1/scopes/select";
    let select = json!({"mode":"selected","repo_ids":["R_app"],"generation":pending["selection_generation"]});
    assert_eq!(
        call(&restarted, "POST", path, &auth[..1], Some(select.clone()))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(&restarted, "POST", path, &auth, Some(select)).await.0,
        StatusCode::OK
    );
    assert!(sync.is_sync_in_progress());
    sync.run_once().await.unwrap();
    assert_eq!(
        count(&fx.pool, "SELECT COUNT(*) FROM pull_requests").await,
        2
    );
    assert_eq!(
        count(
            &fx.pool,
            "SELECT COUNT(*) FROM pull_requests WHERE base_repo_id != 'R_app'"
        )
        .await,
        0
    );
    assert_eq!(
        stored_credentials(&fx.pool, &key).await.access_token,
        "ghu_second"
    );

    assert_eq!(
        call(&restarted, "POST", FORGET, &auth, None).await.0,
        StatusCode::CONFLICT
    );
    config.github_app = Some(github_app());
    let manual = router(&fx.pool, true, config);
    let (_, _, body) = call(&manual, "POST", "/api/v1/auth/github/start", &auth, None).await;
    assert!(body["authorize_url"].as_str().unwrap().contains("Iv1.test"));
    assert_eq!(
        call(&manual, "POST", START, &auth, None).await.0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn stale_registration_can_be_forgotten_only_by_the_local_session() {
    let fx = fixture().await;
    let server = MockServer::start().await;
    mount_conversion(&server, permissions()).await;
    let config = services(&server);
    let app = router(&fx.pool, true, config.clone());
    let (cookie, csrf) = login(&app).await;
    let auth = [("cookie", cookie.as_str()), ("x-csrf-token", csrf.as_str())];
    let callback = register(&app, &auth).await;
    assert_eq!(
        call(&app, "GET", &callback, &auth, None).await.1[header::LOCATION],
        INSTALL
    );
    for kind in ["origin_mismatch", "invalid_key", "missing_key"] {
        let mut changed = config.clone();
        match kind {
            "origin_mismatch" => {
                changed.public_origin = Some("https://new.example.test".to_owned());
            }
            "invalid_key" => changed.master_key = Some(master_key()),
            _ => changed.master_key = None,
        }
        let stale = router(&fx.pool, true, changed);
        let (code, _, status) = call(&stale, "GET", AUTH, &auth, None).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(status["github_manifest_registered"], true);
        assert_eq!(status["github_manifest_problem"], kind);
        assert_eq!(status["github_manifest_available"], false);
        assert_eq!(status["github_app_configured"], false);
        assert!(status["github_app_install_url"].is_null());
        assert_eq!(
            call(&stale, "POST", START, &auth, None).await.0,
            StatusCode::CONFLICT
        );
    }
    assert_eq!(
        call(&app, "POST", FORGET, &[], None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, "POST", FORGET, &[("cookie", &cookie)], None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(&app, "POST", FORGET, &auth, None).await.0,
        StatusCode::NO_CONTENT
    );
    let (_, _, status) = call(&app, "GET", AUTH, &auth, None).await;
    assert_eq!(status["github_manifest_available"], true);
    assert_eq!(status["github_manifest_registered"], false);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}
