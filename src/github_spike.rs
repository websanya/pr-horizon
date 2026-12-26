//! Read-only contract probe for the GitHub REST, GraphQL and PR Artifacts APIs.
//!
//! The report holds counts and states only. Repository names live in memory for the
//! duration of the probe and are never logged or returned. Artifact bodies are skipped
//! by the deserializer and the raw response buffer is dropped right after parsing.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::{Client, RequestBuilder, StatusCode, Url, redirect};
use secrecy::{ExposeSecret, SecretString};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::domain::{ArtifactFreshness, RepoPermission};
use crate::telemetry::{AppMetrics, SpikeKind, SpikeOutcome};

pub const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const USER_AGENT: &str = "pr-horizon/0.1.0-spike";
const DEFAULT_API_VERSION: &str = "2022-11-28";
const ARTIFACT_API_VERSION: &str = "2026-03-10";
const MAX_REPO_PAGES: usize = 50;
const MAX_ARTIFACT_PAGES: usize = 10;
const MAX_PROBED_REPOS: usize = 3;

const VIEWER_QUERY: &str = "query { viewer { id login } }";
const REPO_PRS_QUERY: &str = "query($owner: String!, $name: String!) { \
    repository(owner: $owner, name: $name) { \
    pullRequests(first: 20, states: [OPEN], orderBy: {field: UPDATED_AT, direction: DESC}) { \
    pageInfo { hasNextPage } nodes { id } } } \
    rateLimit { cost remaining resetAt } }";
const AUTHORED_QUERY: &str = "query { viewer { \
    pullRequests(first: 50, states: [OPEN, CLOSED, MERGED]) { \
    totalCount nodes { author { ... on User { id } } } } } \
    rateLimit { cost remaining resetAt } }";

/// GitHub token. `Debug` never prints it.
pub struct AuthToken(SecretString);

impl AuthToken {
    #[must_use]
    pub fn new(token: String) -> Self {
        Self(SecretString::from(token))
    }
}

impl fmt::Debug for AuthToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

/// Pull request whose artifacts are probed. `Debug` hides the repository.
pub struct ArtifactTarget {
    owner: String,
    repo: String,
    number: u64,
}

impl fmt::Debug for ArtifactTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

impl ArtifactTarget {
    /// Parses `owner/repo#number`. The input is never echoed in errors.
    pub fn parse(input: &str) -> Result<Self> {
        let valid = |segment: &str| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        };
        let parsed = input.split_once('#').and_then(|(slug, number)| {
            let (owner, repo) = slug.split_once('/')?;
            let number = number.parse::<u64>().ok()?;
            (valid(owner) && valid(repo) && number > 0).then(|| Self {
                owner: owner.to_owned(),
                repo: repo.to_owned(),
                number,
            })
        });
        parsed.context("artifact target must have the form owner/repo#number")
    }
}

#[derive(Debug)]
pub struct SpikeConfig {
    pub base_api_url: String,
    pub token: AuthToken,
    pub max_repos: usize,
    pub probe_artifacts: Option<ArtifactTarget>,
    pub metrics: Option<Arc<AppMetrics>>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct PermissionDistribution {
    pub admin: usize,
    pub maintain: usize,
    pub write: usize,
    pub triage: usize,
    pub read: usize,
    pub unknown: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RepoDiscovery {
    pub pages: usize,
    pub repositories_seen: usize,
    pub truncated_by_max: bool,
    pub complete: bool,
    pub permissions: PermissionDistribution,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RepoPrProbe {
    pub repositories_probed: usize,
    pub pull_requests_returned: usize,
    pub repositories_with_more_pages: usize,
    pub partial_error_count: usize,
    pub failed_requests: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Reconciliation {
    pub viewer_total: Option<u64>,
    pub search_total: Option<u64>,
    pub incomplete_results: Option<bool>,
    pub difference: Option<u64>,
    pub search_cap_exceeded: bool,
    pub author_mismatches: usize,
    pub partial_error_count: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct ArtifactProbe {
    pub state: ArtifactFreshness,
    pub current: usize,
    pub stale: usize,
    pub unbound: usize,
    pub complete: bool,
    pub head_changed: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RateLimitInfo {
    pub rest_remaining: Option<u64>,
    pub graphql_remaining: Option<u64>,
    pub graphql_cost: u64,
    pub retry_after_secs: Option<u64>,
    pub halted: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct SpikeReport {
    pub viewer_confirmed: bool,
    pub discovery: RepoDiscovery,
    pub repository_pull_requests: RepoPrProbe,
    pub reconciliation: Reconciliation,
    pub artifacts: Option<ArtifactProbe>,
    pub rate_limit: RateLimitInfo,
    pub warnings: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
enum ProbeError {
    #[error("transport error: {0}")]
    Transport(String),
    #[error("authentication rejected (401)")]
    Unauthorized,
    #[error("access forbidden (403)")]
    Forbidden,
    #[error("not found or not accessible (404)")]
    NotFound,
    #[error("rate limited; no further requests were sent")]
    RateLimited,
    #[error("unexpected HTTP status {0}")]
    Status(u16),
    #[error("response exceeds the size limit")]
    Oversized,
    #[error("unexpected response schema")]
    Schema,
    #[error("pagination link points to another origin")]
    ForeignLink,
    #[error("invalid API URL")]
    BadUrl,
}

impl From<reqwest::Error> for ProbeError {
    fn from(error: reqwest::Error) -> Self {
        Self::Transport(error.without_url().to_string())
    }
}

#[derive(Deserialize)]
struct GqlResponse {
    data: Option<Value>,
    #[serde(default)]
    errors: Vec<GqlError>,
}

#[derive(Deserialize)]
struct GqlError {
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(Deserialize)]
struct RestRepo {
    name: String,
    owner: RestOwner,
    permissions: Option<RestPermissions>,
}

#[derive(Deserialize)]
struct RestOwner {
    login: String,
}

#[derive(Deserialize)]
struct RestPermissions {
    admin: Option<bool>,
    maintain: Option<bool>,
    push: Option<bool>,
    triage: Option<bool>,
    pull: Option<bool>,
}

#[derive(Deserialize)]
struct SearchSummary {
    total_count: u64,
    incomplete_results: bool,
}

#[derive(Deserialize)]
struct PullHead {
    head: HeadRef,
}

#[derive(Deserialize)]
struct HeadRef {
    sha: String,
}

/// Only these two fields are kept; `body` and everything else is skipped.
#[derive(Deserialize)]
struct ArtifactMeta {
    id: Value,
    // A missing key is a schema error; only an explicit null means unbound.
    #[serde(deserialize_with = "Option::deserialize")]
    commit_oid: Option<String>,
}

#[derive(Deserialize)]
struct ArtifactEnvelope {
    artifacts: Vec<ArtifactMeta>,
}

fn classify(permissions: Option<&RestPermissions>) -> RepoPermission {
    let Some(p) = permissions else {
        return RepoPermission::Unknown;
    };
    if p.admin == Some(true) {
        RepoPermission::Admin
    } else if p.maintain == Some(true) {
        RepoPermission::Maintain
    } else if p.push == Some(true) {
        RepoPermission::Write
    } else if p.triage == Some(true) {
        RepoPermission::Triage
    } else if p.pull == Some(true) {
        RepoPermission::Read
    } else {
        RepoPermission::Unknown
    }
}

fn header_u64(headers: &HeaderMap, name: &str) -> Option<u64> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}

enum NextPage {
    Terminal,
    Next(String),
    Malformed,
}

/// Parses one `name[=value]` link parameter and returns the unparsed remainder.
fn parse_link_param(input: &str) -> Option<(&str, &str, &str)> {
    let input = input.trim_start();
    let end = input.find(['=', ';', ',']).unwrap_or(input.len());
    let (name, rest) = input.split_at(end);
    let name = name.trim_end();
    if name.is_empty() {
        return None;
    }
    let Some(rest) = rest.strip_prefix('=') else {
        return Some((name, "", rest));
    };
    let rest = rest.trim_start();
    if let Some(quoted) = rest.strip_prefix('"') {
        let mut escaped = false;
        let (close, _) = quoted.char_indices().find(|&(_, c)| {
            if escaped {
                escaped = false;
                false
            } else if c == '\\' {
                escaped = true;
                false
            } else {
                c == '"'
            }
        })?;
        Some((name, &quoted[..close], &quoted[close + 1..]))
    } else {
        let end = rest.find([';', ',']).unwrap_or(rest.len());
        let (value, after) = rest.split_at(end);
        Some((name, value.trim_end(), after))
    }
}

/// Parses one `Link` field value. Returns `None` when it is malformed.
fn parse_link_value(value: &str, next: &mut Option<String>) -> Option<()> {
    let mut rest = value.trim();
    loop {
        let (target, mut tail) = rest.strip_prefix('<')?.split_once('>')?;
        let mut rel = None;
        loop {
            tail = tail.trim_start();
            let Some(param) = tail.strip_prefix(';') else {
                break;
            };
            let (name, param_value, after) = parse_link_param(param)?;
            if name.eq_ignore_ascii_case("rel") {
                rel = rel.or(Some(param_value));
            }
            tail = after;
        }
        let is_next = rel?
            .split_ascii_whitespace()
            .any(|r| r.eq_ignore_ascii_case("next"));
        if target.is_empty() {
            return None;
        }
        // Two different "next" targets are ambiguous.
        if is_next
            && next
                .replace(target.to_owned())
                .is_some_and(|old| old != target)
        {
            return None;
        }
        if tail.is_empty() {
            return Some(());
        }
        rest = tail.strip_prefix(',')?.trim_start();
    }
}

fn next_link(headers: &HeaderMap) -> NextPage {
    let mut next = None;
    for value in headers.get_all("link") {
        let parsed = value
            .to_str()
            .ok()
            .and_then(|text| parse_link_value(text, &mut next));
        if parsed.is_none() {
            return NextPage::Malformed;
        }
    }
    next.map_or(NextPage::Terminal, NextPage::Next)
}

fn build_client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .user_agent(USER_AGENT)
        .build()
}

async fn read_bounded(mut response: reqwest::Response) -> Result<Vec<u8>, ProbeError> {
    let limit = u64::try_from(MAX_RESPONSE_BYTES).unwrap_or(u64::MAX);
    if response.content_length().is_some_and(|len| len > limit) {
        return Err(ProbeError::Oversized);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err(ProbeError::Oversized);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ProbeError> {
    // serde error text may quote response values, so it is discarded.
    serde_json::from_slice(bytes).map_err(|_| ProbeError::Schema)
}

struct Probe {
    client: Client,
    base: Url,
    authorization: HeaderValue,
    metrics: Option<Arc<AppMetrics>>,
    rate: RateLimitInfo,
    rest_exhausted: bool,
    graphql_exhausted: bool,
    warnings: Vec<String>,
}

impl Probe {
    fn new(config: &SpikeConfig) -> Result<Self> {
        let base = Url::parse(&config.base_api_url)
            .ok()
            .context("invalid API URL")?;
        let loopback = matches!(base.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
        if !(base.scheme() == "https" || (base.scheme() == "http" && loopback)) {
            bail!("API URL must use https (http is allowed for loopback only)");
        }
        let bearer = Zeroizing::new(format!("Bearer {}", config.token.0.expose_secret()));
        let mut authorization = HeaderValue::from_str(&bearer)
            .ok()
            .context("token contains invalid characters")?;
        authorization.set_sensitive(true);
        Ok(Self {
            client: build_client().map_err(ProbeError::from)?,
            base,
            authorization,
            metrics: config.metrics.clone(),
            rate: RateLimitInfo::default(),
            rest_exhausted: false,
            graphql_exhausted: false,
            warnings: Vec::new(),
        })
    }

    fn endpoint(&self, segments: &[&str]) -> Result<Url, ProbeError> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|()| ProbeError::BadUrl)?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
    }

    fn same_origin(&self, link: &str) -> Result<Url, ProbeError> {
        let url = Url::parse(link).map_err(|_| ProbeError::BadUrl)?;
        if url.origin() == self.base.origin() {
            Ok(url)
        } else {
            Err(ProbeError::ForeignLink)
        }
    }

    fn get(&self, url: Url, version: &str) -> RequestBuilder {
        self.client
            .get(url)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", version)
    }

    fn record(&self, kind: SpikeKind, outcome: SpikeOutcome) {
        if let Some(metrics) = &self.metrics {
            metrics.record_spike(kind, outcome);
        }
    }

    fn is_exhausted(&self, kind: SpikeKind) -> bool {
        match kind {
            SpikeKind::Graphql => self.graphql_exhausted,
            SpikeKind::RestRepos | SpikeKind::RestArtifacts => self.rest_exhausted,
        }
    }

    /// Stops further requests against one resource and records a warning once.
    fn exhaust(&mut self, kind: SpikeKind) {
        let (flag, name) = match kind {
            SpikeKind::Graphql => (&mut self.graphql_exhausted, "GraphQL"),
            SpikeKind::RestRepos | SpikeKind::RestArtifacts => (&mut self.rest_exhausted, "REST"),
        };
        if !std::mem::replace(flag, true) {
            self.warnings.push(format!(
                "{name} rate limit exhausted: no further {name} requests are sent; \
                 coverage may be incomplete"
            ));
        }
        self.rate.halted = true;
    }

    /// An explicit rate-limit rejection stops every resource.
    fn halt_all(&mut self) {
        self.exhaust(SpikeKind::Graphql);
        self.exhaust(SpikeKind::RestRepos);
    }

    /// Sends one request. Rate limits halt the resource; nothing is retried.
    async fn send(
        &mut self,
        kind: SpikeKind,
        request: RequestBuilder,
    ) -> Result<(HeaderMap, Vec<u8>), ProbeError> {
        if self.is_exhausted(kind) {
            return Err(ProbeError::RateLimited);
        }
        let result = self.send_inner(kind, request).await;
        self.record(
            kind,
            match &result {
                Ok(_) => SpikeOutcome::Ok,
                Err(ProbeError::RateLimited) => SpikeOutcome::RateLimited,
                Err(_) => SpikeOutcome::Error,
            },
        );
        result
    }

    async fn send_inner(
        &mut self,
        kind: SpikeKind,
        request: RequestBuilder,
    ) -> Result<(HeaderMap, Vec<u8>), ProbeError> {
        let response = request
            .header(header::AUTHORIZATION, self.authorization.clone())
            .send()
            .await?;
        let status = response.status();
        let headers = response.headers().clone();
        let remaining = header_u64(&headers, "x-ratelimit-remaining");
        // Search has its own budget and must not stop the core REST requests.
        let search = headers
            .get("x-ratelimit-resource")
            .is_some_and(|v| v == "search");
        if !search {
            match kind {
                SpikeKind::Graphql => {
                    self.rate.graphql_remaining = remaining.or(self.rate.graphql_remaining);
                }
                SpikeKind::RestRepos | SpikeKind::RestArtifacts => {
                    self.rate.rest_remaining = remaining.or(self.rate.rest_remaining);
                }
            }
        }
        let retry_after = header_u64(&headers, "retry-after");
        let limited = status == StatusCode::TOO_MANY_REQUESTS
            || (status == StatusCode::FORBIDDEN
                && (remaining == Some(0) || headers.contains_key(header::RETRY_AFTER)));
        if limited {
            self.rate.retry_after_secs = retry_after;
            self.halt_all();
            return Err(ProbeError::RateLimited);
        }
        // This response is still consumed; only later requests are stopped.
        if remaining == Some(0) && !search {
            self.exhaust(kind);
        }
        match status {
            StatusCode::UNAUTHORIZED => Err(ProbeError::Unauthorized),
            StatusCode::FORBIDDEN => Err(ProbeError::Forbidden),
            StatusCode::NOT_FOUND => Err(ProbeError::NotFound),
            s if !s.is_success() => Err(ProbeError::Status(s.as_u16())),
            _ => Ok((headers, read_bounded(response).await?)),
        }
    }

    /// Returns data (possibly partial) together with the number of errors beside it.
    async fn graphql(
        &mut self,
        query: &str,
        variables: Value,
    ) -> Result<(Value, usize), ProbeError> {
        let url = self.endpoint(&["graphql"])?;
        let request = self
            .client
            .post(url)
            .json(&json!({ "query": query, "variables": variables }));
        let (_, bytes) = self.send(SpikeKind::Graphql, request).await?;
        let response: GqlResponse = parse(&bytes)?;
        if response
            .errors
            .iter()
            .any(|e| e.kind.as_deref() == Some("RATE_LIMITED"))
        {
            self.halt_all();
            return Err(ProbeError::RateLimited);
        }
        let data = response.data.ok_or(ProbeError::Schema)?;
        if let Some(cost) = data.pointer("/rateLimit/cost").and_then(Value::as_u64) {
            self.rate.graphql_cost = self.rate.graphql_cost.saturating_add(cost);
        }
        if let Some(remaining) = data.pointer("/rateLimit/remaining").and_then(Value::as_u64) {
            self.rate.graphql_remaining = Some(remaining);
            if remaining == 0 {
                self.exhaust(SpikeKind::Graphql);
            }
        }
        Ok((data, response.errors.len()))
    }

    async fn discover(
        &mut self,
        max_repos: usize,
        report: &mut SpikeReport,
    ) -> Result<Vec<(String, String)>, ProbeError> {
        let mut url = self.endpoint(&["user", "repos"])?;
        url.query_pairs_mut()
            .append_pair("affiliation", "owner,collaborator,organization_member")
            .append_pair("visibility", "all")
            .append_pair("per_page", "100");
        let mut candidates = Vec::new();
        let mut next = Some(url);
        let mut incomplete = false;
        let found = &mut report.discovery;

        while let Some(url) = next.take() {
            if found.pages >= MAX_REPO_PAGES || found.repositories_seen >= max_repos {
                found.truncated_by_max = true;
                break;
            }
            let request = self.get(url, DEFAULT_API_VERSION);
            let (headers, bytes) = self.send(SpikeKind::RestRepos, request).await?;
            let repos: Vec<RestRepo> = parse(&bytes)?;
            found.pages += 1;
            let room = max_repos - found.repositories_seen;
            found.truncated_by_max |= repos.len() > room;
            for repo in repos.into_iter().take(room) {
                found.repositories_seen += 1;
                let counts = &mut found.permissions;
                let permission = classify(repo.permissions.as_ref());
                let maintained = matches!(
                    permission,
                    RepoPermission::Admin | RepoPermission::Maintain | RepoPermission::Write
                );
                match permission {
                    RepoPermission::Admin => counts.admin += 1,
                    RepoPermission::Maintain => counts.maintain += 1,
                    RepoPermission::Write => counts.write += 1,
                    RepoPermission::Triage => counts.triage += 1,
                    RepoPermission::Read => counts.read += 1,
                    RepoPermission::Unknown => counts.unknown += 1,
                }
                if maintained && candidates.len() < MAX_PROBED_REPOS {
                    candidates.push((repo.owner.login, repo.name));
                }
            }
            match next_link(&headers) {
                NextPage::Terminal => {}
                NextPage::Next(link) => {
                    let url = self.same_origin(&link)?;
                    if self.rest_exhausted {
                        incomplete = true;
                    } else {
                        next = Some(url);
                    }
                }
                NextPage::Malformed => {
                    self.warnings.push(
                        "repository discovery: malformed Link header; coverage is incomplete"
                            .to_owned(),
                    );
                    incomplete = true;
                }
            }
        }
        found.complete = !found.truncated_by_max && !incomplete;
        Ok(candidates)
    }

    async fn repository_pulls(&mut self, repos: &[(String, String)], out: &mut RepoPrProbe) {
        for (index, (owner, name)) in repos.iter().enumerate() {
            if self.graphql_exhausted {
                self.warnings.push(format!(
                    "repository pull requests: {} probes skipped after rate limit",
                    repos.len() - index
                ));
                break;
            }
            let variables = json!({ "owner": owner, "name": name });
            let Ok((data, errors)) = self.graphql(REPO_PRS_QUERY, variables).await else {
                out.failed_requests += 1;
                continue;
            };
            out.repositories_probed += 1;
            out.partial_error_count += errors;
            if let Some(nodes) = data
                .pointer("/repository/pullRequests/nodes")
                .and_then(Value::as_array)
            {
                out.pull_requests_returned += nodes.iter().filter(|n| !n.is_null()).count();
            }
            if data.pointer("/repository/pullRequests/pageInfo/hasNextPage")
                == Some(&Value::Bool(true))
            {
                out.repositories_with_more_pages += 1;
            }
        }
    }

    async fn search_authored(&mut self) -> Result<SearchSummary, ProbeError> {
        let mut url = self.endpoint(&["search", "issues"])?;
        url.query_pairs_mut()
            .append_pair("q", "is:pr author:@me")
            .append_pair("per_page", "1");
        let request = self.get(url, DEFAULT_API_VERSION);
        // The metric enum is closed; search counts as REST repository traffic.
        let (_, bytes) = self.send(SpikeKind::RestRepos, request).await?;
        parse(&bytes)
    }

    async fn reconcile(&mut self, viewer_id: &str, report: &mut SpikeReport) {
        let out = &mut report.reconciliation;
        match self.graphql(AUTHORED_QUERY, json!({})).await {
            Ok((data, errors)) => {
                out.partial_error_count = errors;
                out.viewer_total = data
                    .pointer("/viewer/pullRequests/totalCount")
                    .and_then(Value::as_u64);
                if let Some(nodes) = data
                    .pointer("/viewer/pullRequests/nodes")
                    .and_then(Value::as_array)
                {
                    out.author_mismatches = nodes
                        .iter()
                        .filter_map(|n| n.pointer("/author/id").and_then(Value::as_str))
                        .filter(|id| *id != viewer_id)
                        .count();
                }
            }
            Err(error) => report.warnings.push(format!("authored query: {error}")),
        }
        match self.search_authored().await {
            Ok(search) => {
                out.search_total = Some(search.total_count);
                out.incomplete_results = Some(search.incomplete_results);
                out.search_cap_exceeded = search.total_count > 1000;
            }
            Err(error) => report.warnings.push(format!("authored search: {error}")),
        }
        out.difference = out
            .viewer_total
            .zip(out.search_total)
            .map(|(a, b)| a.abs_diff(b));
    }

    async fn head_sha(&mut self, target: &ArtifactTarget) -> Result<String, ProbeError> {
        let number = target.number.to_string();
        let url = self.endpoint(&["repos", &target.owner, &target.repo, "pulls", &number])?;
        let request = self.get(url, ARTIFACT_API_VERSION);
        let (_, bytes) = self.send(SpikeKind::RestArtifacts, request).await?;
        Ok(parse::<PullHead>(&bytes)?.head.sha)
    }

    /// Returns whether every page was read.
    async fn artifact_pages(
        &mut self,
        target: &ArtifactTarget,
        commit_oid: &str,
        seen: &mut BTreeSet<(String, Option<String>)>,
    ) -> Result<bool, ProbeError> {
        let number = target.number.to_string();
        let mut url = self.endpoint(&[
            "repos",
            &target.owner,
            &target.repo,
            "pulls",
            &number,
            "artifacts",
        ])?;
        url.query_pairs_mut()
            .append_pair("commit_oid", commit_oid)
            .append_pair("per_page", "100");
        let mut next = Some(url);
        let mut pages = 0;
        while let Some(url) = next.take() {
            if pages >= MAX_ARTIFACT_PAGES {
                return Ok(false);
            }
            let request = self.get(url, ARTIFACT_API_VERSION);
            let (headers, bytes) = self.send(SpikeKind::RestArtifacts, request).await?;
            let is_array = bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'[');
            let items = if is_array {
                parse::<Vec<ArtifactMeta>>(&bytes)?
            } else {
                parse::<ArtifactEnvelope>(&bytes)?.artifacts
            };
            drop(bytes);
            seen.extend(items.into_iter().map(|a| (a.id.to_string(), a.commit_oid)));
            pages += 1;
            match next_link(&headers) {
                NextPage::Terminal => {}
                NextPage::Next(link) => next = Some(self.same_origin(&link)?),
                NextPage::Malformed => {
                    self.warnings.push(
                        "artifacts: malformed Link header; coverage is incomplete".to_owned(),
                    );
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    async fn artifacts(&mut self, target: &ArtifactTarget) -> ArtifactProbe {
        let mut probe = ArtifactProbe {
            state: ArtifactFreshness::Unknown,
            current: 0,
            stale: 0,
            unbound: 0,
            complete: false,
            head_changed: false,
            error: None,
        };
        if let Err(error) = self.artifacts_inner(target, &mut probe).await {
            probe.complete = false;
            probe.state = ArtifactFreshness::Unknown;
            probe.error = Some(error.to_string());
        }
        probe
    }

    async fn artifacts_inner(
        &mut self,
        target: &ArtifactTarget,
        probe: &mut ArtifactProbe,
    ) -> Result<(), ProbeError> {
        let head = self.head_sha(target).await?;
        let mut seen = BTreeSet::new();
        let head_complete = self.artifact_pages(target, &head, &mut seen).await?;
        let all_complete = self.artifact_pages(target, "all", &mut seen).await?;
        if self.head_sha(target).await? != head {
            probe.head_changed = true;
            return Ok(());
        }
        probe.complete = head_complete && all_complete;
        for (_, commit_oid) in &seen {
            match commit_oid {
                Some(oid) if *oid == head => probe.current += 1,
                Some(_) => probe.stale += 1,
                None => probe.unbound += 1,
            }
        }
        probe.state = if probe.current > 0 {
            ArtifactFreshness::Current
        } else if !probe.complete {
            ArtifactFreshness::Unknown
        } else if probe.stale > 0 {
            ArtifactFreshness::Stale
        } else if probe.unbound > 0 {
            ArtifactFreshness::Unbound
        } else {
            ArtifactFreshness::Empty
        };
        Ok(())
    }
}

/// Runs the read-only probe. Fails only if authentication cannot be established.
pub async fn probe_github(config: &SpikeConfig) -> Result<SpikeReport> {
    let mut probe = Probe::new(config)?;
    let mut report = SpikeReport::default();

    let viewer_id = match probe.graphql(VIEWER_QUERY, json!({})).await {
        Ok((data, _)) => data
            .pointer("/viewer/id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .context("viewer identity is missing")?,
        Err(ProbeError::RateLimited) => {
            report.warnings.append(&mut probe.warnings);
            report.rate_limit = probe.rate;
            return Ok(report);
        }
        Err(error) => return Err(error).context("viewer query failed"),
    };
    report.viewer_confirmed = true;

    let repos = match probe.discover(config.max_repos, &mut report).await {
        Ok(repos) => repos,
        Err(error) => {
            report
                .warnings
                .push(format!("repository discovery: {error}"));
            Vec::new()
        }
    };
    probe
        .repository_pulls(&repos, &mut report.repository_pull_requests)
        .await;
    probe.reconcile(&viewer_id, &mut report).await;
    if let Some(target) = &config.probe_artifacts {
        report.artifacts = Some(probe.artifacts(target).await);
    }
    report.warnings.append(&mut probe.warnings);
    report.rate_limit = probe.rate;
    Ok(report)
}
