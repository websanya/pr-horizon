//! Contract probe tests against a local mock server.
//!
//! The probe searches through REST, so the search mock is shaped as REST and takes its
//! total from the `GraphQL`-shaped search fixture.

use std::time::Duration;

use pr_horizon::domain::ArtifactFreshness;
use pr_horizon::github_spike::{
    ArtifactTarget, AuthToken, MAX_RESPONSE_BYTES, SpikeConfig, SpikeReport, probe_github,
};
use serde_json::{Value, json};
use wiremock::matchers::{body_string_contains, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "ghp_fake_wiremock_token_0123456789";
const HEAD: &str = "3f9c2a7e1b4d8065c9a2f17e0d3b8a6c5e91d204";

const VIEWER: &str = include_str!("../testdata/github_fixtures/viewer.json");
const PAGE_1: &str = include_str!("../testdata/github_fixtures/user_repos_page1.json");
const PAGE_2: &str = include_str!("../testdata/github_fixtures/user_repos_page2.json");
const REPO_PRS: &str = include_str!("../testdata/github_fixtures/graphql_repo_prs.json");
const REPO_PRS_PARTIAL: &str =
    include_str!("../testdata/github_fixtures/graphql_repo_prs_partial.json");
const VIEWER_PRS: &str = include_str!("../testdata/github_fixtures/graphql_viewer_prs.json");
const SEARCH: &str = include_str!("../testdata/github_fixtures/graphql_search_author.json");
const ARTIFACTS_HEAD: &str = include_str!("../testdata/github_fixtures/artifacts_head.json");
const ARTIFACTS_ALL: &str = include_str!("../testdata/github_fixtures/artifacts_all.json");

fn ok(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_string(body)
}

fn config(server: &MockServer, target: Option<&str>) -> SpikeConfig {
    SpikeConfig {
        base_api_url: server.uri(),
        token: AuthToken::new(TOKEN.to_owned()),
        max_repos: 100,
        probe_artifacts: target.map(|t| ArtifactTarget::parse(t).expect("valid target")),
        metrics: None,
    }
}

async fn run(config: &SpikeConfig) -> anyhow::Result<SpikeReport> {
    tokio::time::timeout(Duration::from_secs(20), probe_github(config))
        .await
        .expect("probe must not hang")
}

async fn mount_viewer(server: &MockServer) {
    let bearer = format!("Bearer {TOKEN}");
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_string_contains("viewer { id login }"))
        .and(header("authorization", bearer.as_str()))
        .respond_with(ok(VIEWER))
        .expect(1)
        .mount(server)
        .await;
}

async fn mount_graphql(server: &MockServer, needle: &str, body: &str) {
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_string_contains(needle))
        .respond_with(ok(body))
        .mount(server)
        .await;
}

async fn mount_rest(server: &MockServer, repo_prs: &str) {
    let link = format!("<{}/user/repos?page=2>; rel=\"next\"", server.uri());
    Mock::given(method("GET"))
        .and(path("/user/repos"))
        .and(query_param("page", "2"))
        .respond_with(ok(PAGE_2))
        .with_priority(1)
        .expect(1)
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/user/repos"))
        .and(query_param("per_page", "100"))
        .respond_with(ok(PAGE_1).insert_header("link", link.as_str()))
        .expect(1)
        .mount(server)
        .await;

    mount_graphql(server, "repository(owner", repo_prs).await;
    mount_graphql(server, "totalCount nodes", VIEWER_PRS).await;

    let search: Value = serde_json::from_str(SEARCH).expect("search fixture");
    let total = search.pointer("/data/search/issueCount").cloned();
    Mock::given(method("GET"))
        .and(path("/search/issues"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "total_count": total.expect("issue count"),
            "incomplete_results": false,
            "items": []
        })))
        .mount(server)
        .await;
}

async fn mount_artifacts(server: &MockServer) {
    let pull = "/repos/vela-ui/orbit-core/pulls/42";
    Mock::given(method("GET"))
        .and(path(pull))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "head": { "sha": HEAD } })))
        .expect(2)
        .mount(server)
        .await;
    for (oid, body) in [(HEAD, ARTIFACTS_HEAD), ("all", ARTIFACTS_ALL)] {
        Mock::given(method("GET"))
            .and(path(format!("{pull}/artifacts")))
            .and(query_param("commit_oid", oid))
            .respond_with(ok(body))
            .expect(1)
            .mount(server)
            .await;
    }
}

#[tokio::test]
async fn happy_path_reads_every_contract() {
    let server = MockServer::start().await;
    mount_viewer(&server).await;
    mount_rest(&server, REPO_PRS).await;
    mount_artifacts(&server).await;

    let report = run(&config(&server, Some("vela-ui/orbit-core#42")))
        .await
        .expect("probe succeeds");

    assert!(report.viewer_confirmed);
    assert_eq!(report.discovery.pages, 2);
    assert_eq!(report.discovery.repositories_seen, 5);
    assert!(report.discovery.complete);
    let permissions = &report.discovery.permissions;
    assert_eq!(
        (
            permissions.admin,
            permissions.maintain,
            permissions.write,
            permissions.triage,
            permissions.read
        ),
        (1, 1, 1, 1, 1)
    );
    assert_eq!(report.repository_pull_requests.repositories_probed, 3);
    assert_eq!(report.repository_pull_requests.pull_requests_returned, 9);
    assert_eq!(report.reconciliation.viewer_total, Some(2));
    assert_eq!(report.reconciliation.search_total, Some(3));
    assert_eq!(report.reconciliation.difference, Some(1));
    assert_eq!(report.reconciliation.author_mismatches, 0);

    let artifacts = report.artifacts.as_ref().expect("artifact probe");
    assert_eq!(artifacts.state, ArtifactFreshness::Current);
    assert_eq!(
        (artifacts.current, artifacts.stale, artifacts.unbound),
        (1, 1, 1)
    );
    assert!(artifacts.complete);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);

    let serialized = serde_json::to_string(&report).expect("serialize report");
    for private in [
        "<script>alert(1)</script>",
        "alert(1)",
        "\"body\"",
        "orbit-core",
        TOKEN,
    ] {
        assert!(!serialized.contains(private), "report leaked {private}");
    }
}

#[tokio::test]
async fn partial_graphql_data_is_kept_and_errors_counted() {
    let server = MockServer::start().await;
    mount_viewer(&server).await;
    mount_rest(&server, REPO_PRS_PARTIAL).await;

    let report = run(&config(&server, None)).await.expect("probe succeeds");

    let pulls = &report.repository_pull_requests;
    assert_eq!(pulls.repositories_probed, 3);
    assert_eq!(pulls.pull_requests_returned, 6);
    assert_eq!(pulls.partial_error_count, 3);
    assert_eq!(pulls.failed_requests, 0);
}

#[tokio::test]
async fn too_many_requests_halts_at_once() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "60"))
        .expect(1)
        .mount(&server)
        .await;

    let report = run(&config(&server, None)).await.expect("handled");

    assert!(!report.viewer_confirmed);
    assert!(report.rate_limit.halted);
    assert_eq!(report.rate_limit.retry_after_secs, Some(60));
}

#[tokio::test]
async fn forbidden_with_retry_after_stops_further_requests() {
    let server = MockServer::start().await;
    mount_viewer(&server).await;
    Mock::given(method("GET"))
        .and(path("/user/repos"))
        .respond_with(ResponseTemplate::new(403).insert_header("retry-after", "30"))
        .expect(1)
        .mount(&server)
        .await;

    let report = run(&config(&server, None)).await.expect("handled");

    assert!(report.rate_limit.halted);
    assert_eq!(report.rate_limit.retry_after_secs, Some(30));
    assert_ne!(report.warnings.len(), 0);
    let requests = server.received_requests().await.expect("recording enabled");
    assert_eq!(requests.len(), 2);
}

#[tokio::test]
async fn oversized_response_is_rejected() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b' '; MAX_RESPONSE_BYTES + 1]))
        .expect(1)
        .mount(&server)
        .await;

    let error = run(&config(&server, None))
        .await
        .expect_err("oversized viewer response");

    let message = format!("{error:#}");
    assert!(message.contains("size limit"), "{message}");
    assert!(!message.contains(TOKEN));
}

#[test]
fn token_and_target_debug_are_redacted() {
    let token = AuthToken::new(TOKEN.to_owned());
    assert_eq!(format!("{token:?}"), "[REDACTED]");

    let target = ArtifactTarget::parse("vela-ui/orbit-core#42").expect("valid target");
    assert_eq!(format!("{target:?}"), "[REDACTED]");

    let config = SpikeConfig {
        base_api_url: "https://api.github.com".to_owned(),
        token,
        max_repos: 1,
        probe_artifacts: Some(target),
        metrics: None,
    };
    let debug = format!("{config:?}");
    assert!(debug.contains("[REDACTED]"));
    assert!(!debug.contains(TOKEN));
    assert!(!debug.contains("orbit-core"));
}
