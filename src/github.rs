//! Hardened, read-only GitHub REST, GraphQL and OAuth client.
//!
//! Tokens, OAuth codes and client secrets are never logged or echoed. Errors carry no URLs
//! and no response bodies.
#![forbid(unsafe_code)]
#![allow(clippy::missing_errors_doc)]

use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::{Client, RequestBuilder, Response, StatusCode, Url, redirect};
use secrecy::{ExposeSecret, SecretString};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::domain::{
    DependencyKind, IssueLinkKind, Mergeability, PrState, RateBudgetView, RepoPermission,
};
use crate::storage::{
    DiscoveredRepoInput, SyncedCheckInput, SyncedCommentInput, SyncedDepEdgeInput,
    SyncedEventInput, SyncedIssueRefInput, SyncedPrInput, SyncedReviewInput, SyncedThreadInput,
};

const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOKEN_RESPONSE_BYTES: usize = 64 * 1024;
const USER_AGENT: &str = "pr-horizon/0.1.0";
const API_VERSION: &str = "2022-11-28";
const REPOS_PER_PAGE: usize = 100;
const MAX_REPO_PAGES: usize = 50;
const MAX_OPEN_PAGES: usize = 20;
const MAX_AUTHORED_OPEN_PAGES: usize = 40;
const MAX_CLOSED_PAGES: usize = 5;
const NODE_CHUNK: usize = 25;
const EXCERPT_CHARS: usize = 280;
/// Pull request page sizes, tried in order while GitHub cannot serve a page.
const PAGE_SIZES: [usize; 4] = [25, 10, 5, 1];

macro_rules! pr_fragment {
    () => {
        "fragment PrFields on PullRequest { \
         id number title url state isDraft baseRefName baseRefOid headRefName headRefOid \
         headRepository { nameWithOwner } additions deletions changedFiles mergeable \
         reviewDecision createdAt updatedAt closedAt mergedAt mergeQueueEntry { id } \
         repository { id name nameWithOwner visibility isArchived isFork \
           owner { __typename login } } \
         author { __typename ... on User { id login } ... on Bot { login } } \
         labels(first: 10) { pageInfo { hasNextPage } nodes { name } } \
         commits(last: 1) { totalCount nodes { commit { oid statusCheckRollup { \
           contexts(first: 30) { pageInfo { hasNextPage endCursor } nodes { __typename \
             ... on CheckRun { name status conclusion detailsUrl startedAt completedAt \
               databaseId checkSuite { app { slug } } } \
             ... on StatusContext { context state targetUrl createdAt id } } } } } } } \
         latestReviews(first: 15) { pageInfo { hasNextPage } \
           nodes { id author { __typename ... on User { login } \
           ... on Bot { login } } state bodyText submittedAt commit { oid } } } \
         reviewThreads(first: 20) { pageInfo { hasNextPage } \
           nodes { id path line isResolved isOutdated \
           comments(first: 3) { pageInfo { hasNextPage } \
             nodes { id author { __typename ... on User { login } \
             ... on Bot { login } } bodyText createdAt } } } } \
         closingIssuesReferences(first: 10) { pageInfo { hasNextPage } \
           nodes { id number title state url repository { nameWithOwner } } } }"
    };
}

const VIEWER_QUERY: &str = "query { viewer { id login name avatarUrl } \
    rateLimit { cost remaining limit resetAt } }";

const REPO_PRS_QUERY: &str = concat!(
    "query($owner: String!, $name: String!, $states: [PullRequestState!], $cursor: String, \
       $first: Int!) { \
     repository(owner: $owner, name: $name) { id defaultBranchRef { name } \
     pullRequests(first: $first, states: $states, \
       orderBy: {field: UPDATED_AT, direction: DESC}, after: $cursor) { \
     pageInfo { hasNextPage endCursor } nodes { ...PrFields } } } \
     rateLimit { cost remaining limit resetAt } } ",
    pr_fragment!()
);

const AUTHORED_QUERY: &str = concat!(
    "query($states: [PullRequestState!], $cursor: String, $first: Int!) { viewer { \
     pullRequests(first: $first, states: $states, \
       orderBy: {field: UPDATED_AT, direction: DESC}, after: $cursor) { \
     totalCount pageInfo { hasNextPage endCursor } nodes { ...PrFields } } } \
     rateLimit { cost remaining limit resetAt } } ",
    pr_fragment!()
);

const NODES_QUERY: &str = concat!(
    "query($ids: [ID!]!) { nodes(ids: $ids) { ... on PullRequest { ...PrFields } } \
     rateLimit { cost remaining limit resetAt } } ",
    pr_fragment!()
);

#[derive(Clone, Debug)]
pub struct GitHubConfig {
    pub api_base_url: String,
    pub oauth_base_url: String,
}

#[derive(Clone)]
pub struct GitHubAppConfig {
    pub client_id: String,
    pub client_secret: SecretString,
    pub redirect_url: String,
}

impl fmt::Debug for GitHubAppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubAppConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &"[REDACTED]")
            .field("redirect_url", &self.redirect_url)
            .finish()
    }
}

#[derive(Clone)]
pub struct ViewerProfile {
    pub id: String,
    pub login: String,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Clone)]
pub struct OAuthTokenSet {
    pub access_token: Zeroizing<String>,
    pub refresh_token: Option<Zeroizing<String>>,
    pub access_expires_at: Option<DateTime<Utc>>,
    pub refresh_expires_at: Option<DateTime<Utc>>,
}

impl fmt::Debug for OAuthTokenSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthTokenSet")
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("access_expires_at", &self.access_expires_at)
            .field("refresh_expires_at", &self.refresh_expires_at)
            .finish()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum GitHubError {
    #[error("authentication rejected (401)")]
    Unauthorized,
    #[error("access forbidden (403)")]
    Forbidden,
    #[error("access forbidden in GraphQL")]
    GraphqlForbidden,
    #[error("not found (404)")]
    NotFound,
    #[error("rate limited until {retry_after_secs:?}s")]
    RateLimited { retry_after_secs: Option<u64> },
    #[error("refresh token revoked or invalid")]
    RefreshRevoked,
    #[error("GitHub App client credentials rejected")]
    InvalidAppCredentials,
    #[error("response exceeds size limit")]
    Oversized,
    #[error("unexpected HTTP status {0}")]
    Status(u16),
    #[error("unexpected response schema")]
    Schema,
    #[error("pagination link points to another origin")]
    ForeignLink,
    #[error("invalid URL")]
    BadUrl,
    #[error("transport error: {0}")]
    Transport(String),
}

impl From<reqwest::Error> for GitHubError {
    fn from(error: reqwest::Error) -> Self {
        Self::Transport(error.without_url().to_string())
    }
}

#[derive(Debug)]
pub enum RepoDiscoveryResult {
    NotModified {
        rate_budget: RateBudgetView,
    },
    Loaded {
        repos: Vec<DiscoveredRepoInput>,
        etag: Option<String>,
        complete: bool,
        rate_budget: RateBudgetView,
    },
}

#[derive(Debug)]
pub struct PrSyncResult {
    pub prs: Vec<SyncedPrInput>,
    pub complete: bool,
    pub rate_budget: RateBudgetView,
}

/// A pull request together with the base repository it belongs to.
#[derive(Debug)]
pub struct ExternalPr {
    pub repo: DiscoveredRepoInput,
    pub pr: SyncedPrInput,
}

#[derive(Debug)]
pub struct AuthoredSyncResult {
    pub items: Vec<ExternalPr>,
    pub complete: bool,
    pub rate_budget: RateBudgetView,
}

#[derive(Debug)]
pub struct ReconcileResult {
    pub items: Vec<ExternalPr>,
    pub revoked_or_missing_ids: Vec<String>,
    pub complete: bool,
    pub rate_budget: RateBudgetView,
}

/// Accepts only absolute HTTPS URLs with a host and without embedded credentials.
#[must_use]
pub fn sanitize_external_url(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    if raw
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    // The URL parser is lenient about slashes, so the authority is checked on the raw text.
    let prefix = raw.get(..8)?;
    if !prefix.eq_ignore_ascii_case("https://") {
        return None;
    }
    let authority = raw.get(8..)?.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    let safe = url.scheme() == "https"
        && url.host_str().is_some_and(|host| !host.is_empty())
        && url.username().is_empty()
        && url.password().is_none();
    safe.then(|| url.into())
}

#[must_use]
pub fn empty_budget() -> RateBudgetView {
    RateBudgetView {
        rest_remaining: None,
        rest_limit: None,
        rest_reset_at: None,
        graphql_remaining: None,
        graphql_limit: None,
        graphql_cost_last: None,
        graphql_reset_at: None,
        backoff_until: None,
        updated_at: Utc::now(),
    }
}

/// Overlays the known values of `newer` onto `into`.
pub fn merge_budget(into: &mut RateBudgetView, newer: &RateBudgetView) {
    into.rest_remaining = newer.rest_remaining.or(into.rest_remaining);
    into.rest_limit = newer.rest_limit.or(into.rest_limit);
    into.rest_reset_at = newer.rest_reset_at.or(into.rest_reset_at);
    into.graphql_remaining = newer.graphql_remaining.or(into.graphql_remaining);
    into.graphql_limit = newer.graphql_limit.or(into.graphql_limit);
    into.graphql_cost_last = newer.graphql_cost_last.or(into.graphql_cost_last);
    into.graphql_reset_at = newer.graphql_reset_at.or(into.graphql_reset_at);
    into.updated_at = newer.updated_at;
}

fn header_i64(headers: &HeaderMap, name: &str) -> Option<i64> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}

fn rest_budget(headers: &HeaderMap) -> RateBudgetView {
    let mut budget = empty_budget();
    budget.rest_remaining = header_i64(headers, "x-ratelimit-remaining");
    budget.rest_limit = header_i64(headers, "x-ratelimit-limit");
    budget.rest_reset_at = header_i64(headers, "x-ratelimit-reset")
        .and_then(|secs| DateTime::<Utc>::from_timestamp(secs, 0));
    budget
}

fn graphql_budget(data: &Value) -> RateBudgetView {
    let mut budget = empty_budget();
    let number = |key: &str| data.pointer(key).and_then(Value::as_i64);
    budget.graphql_remaining = number("/rateLimit/remaining");
    budget.graphql_limit = number("/rateLimit/limit");
    budget.graphql_cost_last = number("/rateLimit/cost");
    budget.graphql_reset_at = data
        .pointer("/rateLimit/resetAt")
        .and_then(Value::as_str)
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|time| time.with_timezone(&Utc));
    budget
}

fn retry_after(headers: &HeaderMap) -> Option<u64> {
    if let Some(secs) = header_i64(headers, "retry-after") {
        return u64::try_from(secs).ok();
    }
    if header_i64(headers, "x-ratelimit-remaining") != Some(0) {
        return None;
    }
    let reset = header_i64(headers, "x-ratelimit-reset")?;
    u64::try_from(reset.saturating_sub(Utc::now().timestamp()).max(1)).ok()
}

/// SAML SSO enforcement silently omits organization data from a successful reply.
fn sso_partial(headers: &HeaderMap) -> bool {
    headers.get_all("x-github-sso").iter().any(|value| {
        value.to_str().is_ok_and(|text| {
            text.trim()
                .to_ascii_lowercase()
                .starts_with("partial-results")
        })
    })
}

fn check_status(status: StatusCode, headers: &HeaderMap) -> Result<(), GitHubError> {
    let limited = status == StatusCode::TOO_MANY_REQUESTS
        || (status == StatusCode::FORBIDDEN
            && (headers.contains_key(header::RETRY_AFTER)
                || header_i64(headers, "x-ratelimit-remaining") == Some(0)));
    if limited {
        return Err(GitHubError::RateLimited {
            retry_after_secs: retry_after(headers),
        });
    }
    match status {
        StatusCode::UNAUTHORIZED => Err(GitHubError::Unauthorized),
        StatusCode::FORBIDDEN => Err(GitHubError::Forbidden),
        StatusCode::NOT_FOUND => Err(GitHubError::NotFound),
        s if !s.is_success() => Err(GitHubError::Status(s.as_u16())),
        _ => Ok(()),
    }
}

async fn read_bounded(mut response: Response) -> Result<Zeroizing<Vec<u8>>, GitHubError> {
    let limit = u64::try_from(MAX_RESPONSE_BYTES).unwrap_or(u64::MAX);
    if response.content_length().is_some_and(|len| len > limit) {
        return Err(GitHubError::Oversized);
    }
    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await? {
        if body.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err(GitHubError::Oversized);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Reads a token response into a buffer that never reallocates, so no copies are left behind.
async fn read_token_body(mut response: Response) -> Result<Zeroizing<Vec<u8>>, GitHubError> {
    let mut body = Zeroizing::new(Vec::with_capacity(MAX_TOKEN_RESPONSE_BYTES));
    while let Some(chunk) = response.chunk().await? {
        if body.len().saturating_add(chunk.len()) > MAX_TOKEN_RESPONSE_BYTES {
            return Err(GitHubError::Oversized);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, GitHubError> {
    // The serde error is dropped on purpose: it may quote response values.
    serde_json::from_slice(bytes).map_err(|_| GitHubError::Schema)
}

/// Parses one `;name=value` list and reports whether its `rel` contains `next`.
fn link_is_next(params: &str) -> Result<bool, ()> {
    let list = params.strip_prefix(';').ok_or(())?;
    let mut is_next = None;
    for param in list.split(';') {
        let (name, value) = param.trim().split_once('=').ok_or(())?;
        let (name, value) = (name.trim(), value.trim());
        if name.is_empty() || value.contains(',') {
            return Err(());
        }
        if !name.eq_ignore_ascii_case("rel") {
            continue;
        }
        let value = match value.strip_prefix('"') {
            Some(quoted) => quoted.strip_suffix('"').ok_or(())?,
            None => value,
        };
        if value.trim().is_empty() || value.contains('"') || is_next.is_some() {
            return Err(());
        }
        is_next = Some(
            value
                .split_ascii_whitespace()
                .any(|r| r.eq_ignore_ascii_case("next")),
        );
    }
    is_next.ok_or(())
}

/// Returns the `rel="next"` target. `Err(())` means the header is malformed or ambiguous.
fn next_link(headers: &HeaderMap) -> Result<Option<String>, ()> {
    let mut next: Option<String> = None;
    for value in headers.get_all(header::LINK) {
        let mut rest = value.to_str().map_err(|_| ())?.trim();
        if rest.is_empty() {
            return Err(());
        }
        while !rest.is_empty() {
            let (target, tail) = rest
                .strip_prefix('<')
                .and_then(|r| r.split_once('>'))
                .ok_or(())?;
            let end = tail.find('<').unwrap_or(tail.len());
            let (params, remainder) = tail.split_at(end);
            let params = params.trim();
            // A comma separates link values: required before another one, forbidden at the end.
            let params = if remainder.is_empty() {
                params
            } else {
                params.strip_suffix(',').ok_or(())?.trim_end()
            };
            if link_is_next(params)?
                && next
                    .replace(target.to_owned())
                    .is_some_and(|old| old != target)
            {
                return Err(());
            }
            rest = remainder.trim();
        }
    }
    Ok(next)
}

#[derive(Serialize)]
struct CodeExchange<'a> {
    client_id: &'a str,
    client_secret: &'a str,
    code: &'a str,
    redirect_uri: &'a str,
    code_verifier: &'a str,
}

#[derive(Serialize)]
struct TokenRefresh<'a> {
    client_id: &'a str,
    client_secret: &'a str,
    grant_type: &'a str,
    refresh_token: &'a str,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
    refresh_token_expires_in: Option<i64>,
    error: Option<String>,
}

impl Drop for TokenResponse {
    fn drop(&mut self) {
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

impl ZeroizeOnDrop for TokenResponse {}

#[derive(Deserialize)]
struct GqlBody {
    data: Option<Value>,
    #[serde(default)]
    errors: Vec<GqlError>,
}

#[derive(Deserialize)]
struct GqlError {
    #[serde(rename = "type")]
    kind: Option<String>,
    path: Option<Vec<Value>>,
}

struct GqlReply {
    data: Value,
    errors: Vec<GqlError>,
    budget: RateBudgetView,
}

fn gql_failure(errors: &[GqlError]) -> GitHubError {
    let has = |wanted: &str| errors.iter().any(|e| e.kind.as_deref() == Some(wanted));
    if has("NOT_FOUND") {
        GitHubError::NotFound
    } else if has("FORBIDDEN") {
        GitHubError::GraphqlForbidden
    } else {
        GitHubError::Schema
    }
}

/// Index of the `nodes` entry an error refers to, when its path is exactly `["nodes", i]`.
fn error_node_index(error: &GqlError) -> Option<usize> {
    match error.path.as_deref() {
        Some([root, index]) if root.as_str() == Some("nodes") => {
            index.as_u64().and_then(|i| usize::try_from(i).ok())
        }
        _ => None,
    }
}

#[derive(Deserialize)]
struct RestRepo {
    node_id: String,
    name: String,
    full_name: String,
    owner: RestOwner,
    private: bool,
    visibility: Option<String>,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    fork: bool,
    permissions: Option<RestPermissions>,
}

#[derive(Deserialize)]
struct RestOwner {
    login: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct RestPermissions {
    admin: Option<bool>,
    maintain: Option<bool>,
    push: Option<bool>,
    triage: Option<bool>,
    pull: Option<bool>,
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

impl From<RestRepo> for DiscoveredRepoInput {
    fn from(repo: RestRepo) -> Self {
        let permission = classify(repo.permissions.as_ref());
        let visibility = repo.visibility.map_or_else(
            || if repo.private { "private" } else { "public" }.to_owned(),
            |v| v.to_ascii_lowercase(),
        );
        Self {
            id: repo.node_id,
            owner: repo.owner.login,
            name: repo.name,
            full_name: repo.full_name,
            owner_type: repo.owner.kind.to_ascii_lowercase(),
            visibility,
            is_archived: repo.archived,
            is_fork: repo.fork,
            permission,
            permission_evidence: format!("REST /user/repos permissions: {}", permission.as_str()),
        }
    }
}

#[derive(Deserialize)]
struct SearchSummary {
    total_count: u64,
    incomplete_results: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Conn<T> {
    nodes: Option<Vec<Option<T>>>,
    page_info: Option<PageInfo>,
    total_count: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrNode {
    id: String,
    number: i64,
    title: String,
    url: String,
    state: String,
    #[serde(default)]
    is_draft: bool,
    base_ref_name: String,
    base_ref_oid: Option<String>,
    head_ref_name: String,
    head_ref_oid: Option<String>,
    head_repository: Option<NameWithOwner>,
    additions: Option<i64>,
    deletions: Option<i64>,
    changed_files: Option<i64>,
    mergeable: Option<String>,
    review_decision: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    closed_at: Option<DateTime<Utc>>,
    merged_at: Option<DateTime<Utc>>,
    merge_queue_entry: Option<IdNode>,
    repository: Option<RepoNode>,
    author: Option<Actor>,
    labels: Option<Conn<LabelNode>>,
    commits: Option<Conn<CommitNode>>,
    latest_reviews: Option<Conn<ReviewNode>>,
    review_threads: Option<Conn<ThreadNode>>,
    closing_issues_references: Option<Conn<IssueNode>>,
}

#[derive(Deserialize)]
struct IdNode {
    #[serde(rename = "id")]
    _id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NameWithOwner {
    name_with_owner: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepoNode {
    id: String,
    name: String,
    name_with_owner: String,
    visibility: String,
    is_archived: bool,
    is_fork: bool,
    owner: OwnerNode,
}

#[derive(Deserialize)]
struct OwnerNode {
    #[serde(rename = "__typename")]
    kind: String,
    login: String,
}

#[derive(Deserialize)]
struct Actor {
    #[serde(rename = "__typename")]
    kind: String,
    id: Option<String>,
    login: Option<String>,
}

#[derive(Deserialize)]
struct LabelNode {
    name: String,
}

#[derive(Deserialize)]
struct CommitNode {
    commit: Commit,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commit {
    oid: String,
    status_check_rollup: Option<Rollup>,
}

#[derive(Deserialize)]
struct Rollup {
    contexts: Option<Conn<ContextNode>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ContextNode {
    #[serde(rename = "__typename")]
    kind: String,
    name: Option<String>,
    status: Option<String>,
    conclusion: Option<String>,
    details_url: Option<String>,
    started_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
    database_id: Option<i64>,
    check_suite: Option<CheckSuite>,
    context: Option<String>,
    state: Option<String>,
    target_url: Option<String>,
    created_at: Option<DateTime<Utc>>,
    id: Option<String>,
}

#[derive(Deserialize)]
struct CheckSuite {
    app: Option<App>,
}

#[derive(Deserialize)]
struct App {
    slug: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewNode {
    id: String,
    author: Option<Actor>,
    state: String,
    body_text: Option<String>,
    submitted_at: Option<DateTime<Utc>>,
    commit: Option<OidNode>,
}

#[derive(Deserialize)]
struct OidNode {
    oid: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadNode {
    id: String,
    path: Option<String>,
    line: Option<i64>,
    is_resolved: bool,
    is_outdated: bool,
    comments: Option<Conn<CommentNode>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommentNode {
    id: String,
    author: Option<Actor>,
    body_text: Option<String>,
    created_at: DateTime<Utc>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IssueNode {
    id: String,
    number: i64,
    title: Option<String>,
    state: Option<String>,
    url: String,
    repository: NameWithOwner,
}

/// Unwraps connection nodes; `complete` is cleared when it or one of its nodes is unreadable.
/// Further pages are ignored, so this also reads deliberately bounded preview windows.
fn readable_nodes<T>(conn: Option<Conn<T>>, complete: &mut bool) -> Vec<T> {
    let Some(nodes) = conn.and_then(|c| c.nodes) else {
        *complete = false;
        return Vec::new();
    };
    let total = nodes.len();
    let items: Vec<T> = nodes.into_iter().flatten().collect();
    if items.len() != total {
        *complete = false;
    }
    items
}

/// Like [`readable_nodes`], but also requires proof that there is no further page.
fn children<T>(conn: Option<Conn<T>>, complete: &mut bool) -> Vec<T> {
    if conn
        .as_ref()
        .and_then(|c| c.page_info.as_ref())
        .is_none_or(|p| p.has_next_page)
    {
        *complete = false;
    }
    readable_nodes(conn, complete)
}

fn actor_parts(actor: Option<&Actor>) -> (String, bool) {
    let login = actor
        .and_then(|a| a.login.clone())
        .unwrap_or_else(|| "ghost".to_owned());
    (login, actor.is_some_and(|a| a.kind == "Bot"))
}

fn excerpt(body: Option<String>) -> Option<String> {
    body.filter(|text| !text.is_empty())
        .map(|text| text.chars().take(EXCERPT_CHARS).collect())
}

fn repo_input(repo: &RepoNode) -> DiscoveredRepoInput {
    DiscoveredRepoInput {
        id: repo.id.clone(),
        owner: repo.owner.login.clone(),
        name: repo.name.clone(),
        full_name: repo.name_with_owner.clone(),
        owner_type: repo.owner.kind.to_ascii_lowercase(),
        visibility: repo.visibility.to_ascii_lowercase(),
        is_archived: repo.is_archived,
        is_fork: repo.is_fork,
        permission: RepoPermission::Unknown,
        permission_evidence: "GraphQL: authored pull request".to_owned(),
    }
}

fn map_check(pr_id: &str, head_sha: &str, node: ContextNode) -> Option<SyncedCheckInput> {
    if node.kind == "CheckRun" {
        let name = node.name?;
        let key = node.database_id.map_or_else(
            || format!("{name}:{:?}", node.started_at),
            |id| id.to_string(),
        );
        return Some(SyncedCheckInput {
            id: format!("{pr_id}:check:{key}"),
            head_sha: head_sha.to_owned(),
            name,
            provider: node
                .check_suite
                .and_then(|s| s.app)
                .map_or_else(|| "github".to_owned(), |a| a.slug),
            status: node.status?.to_ascii_lowercase(),
            conclusion: node.conclusion.map(|c| c.to_ascii_lowercase()),
            is_required: None,
            attempt: 1,
            details_url: sanitize_external_url(node.details_url.as_deref()),
            started_at: node.started_at,
            completed_at: node.completed_at,
        });
    }
    if node.kind != "StatusContext" {
        return None;
    }
    let name = node.context?;
    let (status, conclusion) = match node.state?.as_str() {
        "SUCCESS" => ("completed", Some("success")),
        "FAILURE" | "ERROR" => ("completed", Some("failure")),
        "PENDING" | "EXPECTED" => ("in_progress", None),
        _ => return None,
    };
    Some(SyncedCheckInput {
        id: format!(
            "{pr_id}:status:{}",
            node.id.as_deref().unwrap_or(name.as_str())
        ),
        head_sha: head_sha.to_owned(),
        name,
        provider: "status".to_owned(),
        status: status.to_owned(),
        conclusion: conclusion.map(str::to_owned),
        is_required: None,
        attempt: 1,
        details_url: sanitize_external_url(node.target_url.as_deref()),
        started_at: node.created_at,
        completed_at: conclusion.and(node.created_at),
    })
}

/// Returns the checks of the head commit, whether they are fully observable, and whether an
/// existing rollup could only be read partially.
fn map_checks(
    pr_id: &str,
    head_oid: Option<&str>,
    commit: Option<Commit>,
) -> (Vec<SyncedCheckInput>, bool, bool) {
    let Some(commit) = commit else {
        return (Vec::new(), false, false);
    };
    // Checks of any other commit say nothing about the current head.
    if head_oid != Some(commit.oid.as_str()) {
        return (Vec::new(), false, false);
    }
    // A null rollup may be unreadable, so it is never reported as "no checks".
    // It is also how GitHub reports a commit without CI, so it is not counted as partial.
    let Some(rollup) = commit.status_check_rollup else {
        return (Vec::new(), false, false);
    };
    let mut observable = true;
    let nodes = children(rollup.contexts, &mut observable);
    let total = nodes.len();
    let checks: Vec<_> = nodes
        .into_iter()
        .filter_map(|n| map_check(pr_id, &commit.oid, n))
        .collect();
    observable &= checks.len() == total;
    (checks, observable, !observable)
}

fn event(
    id: String,
    event_type: &str,
    actor: Option<(String, bool)>,
    summary: String,
    url: &str,
    source_at: DateTime<Utc>,
) -> SyncedEventInput {
    let (actor_login, actor_is_bot) = actor.map_or((None, false), |(l, b)| (Some(l), b));
    SyncedEventInput {
        id,
        event_type: event_type.to_owned(),
        actor_login,
        actor_is_bot,
        summary,
        url: sanitize_external_url(Some(url)),
        source_at,
        observed_at: Utc::now(),
    }
}

/// Maps a node and reports whether all of its children and checks were read completely.
#[allow(clippy::too_many_lines)]
fn map_pr(node: PrNode, repo_id: &str, viewer_id: &str, maintainer: bool) -> (SyncedPrInput, bool) {
    let (author_login, author_is_bot) = actor_parts(node.author.as_ref());
    let author_id = node
        .author
        .and_then(|a| a.id)
        .unwrap_or_else(|| author_login.clone());
    let state = match node.state.as_str() {
        "MERGED" => PrState::Merged,
        "CLOSED" => PrState::Closed,
        _ => PrState::Open,
    };
    let pr_id = node.id;
    let url = node.url;
    let mut labels_complete = true;
    let mut reviews_complete = true;
    let mut threads_complete = true;
    let mut issues_complete = true;

    let commit_count = node.commits.as_ref().and_then(|c| c.total_count);
    let mut commits_complete = true;
    // `commits(last: 1)` is a deliberate window, so further pages are irrelevant here.
    let head_commit = readable_nodes(node.commits, &mut commits_complete)
        .into_iter()
        .next()
        .map(|c| c.commit);
    let (checks, observable, checks_partial) =
        map_checks(&pr_id, node.head_ref_oid.as_deref(), head_commit);
    let checks_observable = observable && commits_complete;

    let labels = children(node.labels, &mut labels_complete)
        .into_iter()
        .map(|l| l.name)
        .collect();

    let mut human_at = (!author_is_bot).then_some(node.created_at);
    let mut events = vec![event(
        format!("{pr_id}:opened"),
        "opened",
        Some((author_login.clone(), author_is_bot)),
        "Pull request opened".to_owned(),
        &url,
        node.created_at,
    )];

    let mut reviews = Vec::new();
    for review in children(node.latest_reviews, &mut reviews_complete) {
        let Some(submitted_at) = review.submitted_at else {
            continue;
        };
        let (login, bot) = actor_parts(review.author.as_ref());
        let review_state = review.state.to_ascii_uppercase();
        if !bot {
            human_at = human_at.max(Some(submitted_at));
        }
        events.push(event(
            format!("{}:review", review.id),
            "review",
            Some((login.clone(), bot)),
            format!("Review submitted: {review_state}"),
            &url,
            submitted_at,
        ));
        reviews.push(SyncedReviewInput {
            id: review.id,
            reviewer_login: login,
            reviewer_is_bot: bot,
            state: review_state,
            commit_sha: review.commit.map(|c| c.oid),
            body_excerpt: excerpt(review.body_text),
            submitted_at,
        });
    }

    let mut threads = Vec::new();
    let mut comments = Vec::new();
    for thread in children(node.review_threads, &mut threads_complete) {
        let mut thread_at = None;
        // `comments(first: 3)` is a deliberate preview window, so further pages are ignored.
        for comment in readable_nodes(thread.comments, &mut threads_complete) {
            let (login, bot) = actor_parts(comment.author.as_ref());
            if !bot {
                human_at = human_at.max(Some(comment.created_at));
            }
            thread_at = thread_at.max(Some(comment.created_at));
            comments.push(SyncedCommentInput {
                id: comment.id,
                thread_id: Some(thread.id.clone()),
                kind: "review_comment".to_owned(),
                author_login: login,
                author_is_bot: bot,
                body_excerpt: excerpt(comment.body_text),
                created_at: comment.created_at,
            });
        }
        threads.push(SyncedThreadInput {
            id: thread.id,
            path: thread.path,
            line: thread.line,
            is_resolved: thread.is_resolved,
            is_outdated: thread.is_outdated,
            updated_at: thread_at.unwrap_or(node.updated_at),
        });
    }

    let mut issues = Vec::new();
    for issue in children(node.closing_issues_references, &mut issues_complete) {
        let Some(issue_url) = sanitize_external_url(Some(&issue.url)) else {
            issues_complete = false;
            continue;
        };
        issues.push(SyncedIssueRefInput {
            id: format!("{pr_id}:issue:{}", issue.id),
            issue_repo: issue.repository.name_with_owner,
            issue_number: issue.number,
            title: issue.title,
            state: issue.state.map(|s| s.to_ascii_lowercase()),
            link_kind: IssueLinkKind::Closing,
            url: issue_url,
            visible: true,
        });
    }

    if let Some(at) = node.merged_at {
        events.push(event(
            format!("{pr_id}:merged"),
            "merged",
            None,
            "Pull request merged".to_owned(),
            &url,
            at,
        ));
    } else if state == PrState::Closed
        && let Some(at) = node.closed_at
    {
        events.push(event(
            format!("{pr_id}:closed:{}", at.timestamp()),
            "closed",
            None,
            "Pull request closed".to_owned(),
            &url,
            at,
        ));
    }

    let role_authored = author_id == viewer_id;
    let fully_read = labels_complete
        && reviews_complete
        && threads_complete
        && issues_complete
        && commits_complete
        && !checks_partial;
    let pr = SyncedPrInput {
        id: pr_id,
        base_repo_id: repo_id.to_owned(),
        number: node.number,
        author_id,
        author_login,
        author_is_bot,
        title: node.title,
        state,
        is_draft: node.is_draft,
        // A missing head repository does not prove that the branch was deleted.
        head_ref_deleted: false,
        head_repo_full_name: node.head_repository.map(|r| r.name_with_owner),
        head_ref: node.head_ref_name,
        head_sha: node.head_ref_oid,
        base_ref: node.base_ref_name,
        base_sha: node.base_ref_oid,
        mergeable: match node.mergeable.as_deref() {
            Some("MERGEABLE") => Mergeability::Mergeable,
            Some("CONFLICTING") => Mergeability::Conflicting,
            _ => Mergeability::Unknown,
        },
        in_merge_queue: node.merge_queue_entry.is_some(),
        review_decision: node.review_decision.map(|d| d.to_ascii_uppercase()),
        checks_observable,
        additions: node.additions.unwrap_or(0),
        deletions: node.deletions.unwrap_or(0),
        changed_files: node.changed_files.unwrap_or(0),
        commits: commit_count.unwrap_or(0),
        labels,
        created_at: node.created_at,
        updated_at: node.updated_at,
        ready_at: None,
        closed_at: node.closed_at,
        merged_at: node.merged_at,
        last_human_activity_at: human_at,
        last_activity_at: Some(node.updated_at),
        role_maintainer: maintainer,
        role_authored,
        reviews,
        threads,
        comments,
        checks,
        issues,
        dependencies: Vec::new(),
        events,
        // Unreadable children must not erase what was stored earlier.
        replace_reviews: reviews_complete,
        replace_threads: threads_complete,
        replace_issues: issues_complete,
        // Checks are replaced independently of the discussion windows.
        replace_checks: checks_observable,
        // Only a complete repository scan may replace dependency edges.
        replace_dependencies: false,
    };
    (pr, fully_read)
}

fn add_branch_dependencies(prs: &mut [SyncedPrInput], full_name: &str, default_branch: &str) {
    let mut heads: HashMap<String, Vec<(String, i64)>> = HashMap::new();
    for pr in prs.iter().filter(|pr| {
        pr.state == PrState::Open
            && pr
                .head_repo_full_name
                .as_deref()
                .is_some_and(|r| r.eq_ignore_ascii_case(full_name))
    }) {
        heads
            .entry(pr.head_ref.clone())
            .or_default()
            .push((pr.id.clone(), pr.number));
    }
    for pr in prs
        .iter_mut()
        .filter(|pr| pr.state == PrState::Open && pr.base_ref != default_branch)
    {
        for (parent_id, number) in heads.get(&pr.base_ref).into_iter().flatten() {
            if *parent_id == pr.id {
                continue;
            }
            pr.dependencies.push(SyncedDepEdgeInput {
                id: format!("{}:dep:{parent_id}", pr.id),
                parent_pr_id: Some(parent_id.clone()),
                parent_label: format!("#{number}"),
                kind: DependencyKind::BranchHeuristic,
                evidence: "base ref matches open PR head ref in same repository".to_owned(),
            });
        }
    }
}

struct Scan {
    nodes: Vec<PrNode>,
    complete: bool,
    budget: RateBudgetView,
    total: Option<i64>,
    default_branch: Option<String>,
}

struct ScanRequest<'a> {
    query: &'a str,
    variables: Value,
    root: &'a str,
    expected_repo_id: Option<&'a str>,
    states: &'a [&'a str],
    max_pages: usize,
    since: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug)]
pub struct GitHubClient {
    http: Client,
    config: GitHubConfig,
}

fn checked_base(raw: &str) -> Result<Url, GitHubError> {
    let url = Url::parse(raw).map_err(|_| GitHubError::BadUrl)?;
    let loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if url.scheme() == "https" || (url.scheme() == "http" && loopback) {
        Ok(url)
    } else {
        Err(GitHubError::BadUrl)
    }
}

fn endpoint(base: &str, segments: &[&str]) -> Result<Url, GitHubError> {
    let mut url = checked_base(base)?;
    url.path_segments_mut()
        .map_err(|()| GitHubError::BadUrl)?
        .pop_if_empty()
        .extend(segments);
    Ok(url)
}

impl GitHubClient {
    pub fn new(config: GitHubConfig) -> anyhow::Result<Self> {
        checked_base(&config.api_base_url)?;
        checked_base(&config.oauth_base_url)?;
        let http = Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .user_agent(USER_AGENT)
            .build()
            .map_err(GitHubError::from)?;
        Ok(Self { http, config })
    }

    pub fn build_authorize_url(
        &self,
        app: &GitHubAppConfig,
        state: &str,
        code_challenge: &str,
    ) -> Result<String, GitHubError> {
        let mut url = endpoint(
            &self.config.oauth_base_url,
            &["login", "oauth", "authorize"],
        )?;
        url.query_pairs_mut()
            .append_pair("client_id", &app.client_id)
            .append_pair("redirect_uri", &app.redirect_url)
            .append_pair("state", state)
            .append_pair("code_challenge", code_challenge)
            .append_pair("code_challenge_method", "S256");
        Ok(url.into())
    }

    async fn request_token<T: Serialize + Sync>(
        &self,
        body: &T,
        refreshing: bool,
    ) -> Result<OAuthTokenSet, GitHubError> {
        let url = endpoint(
            &self.config.oauth_base_url,
            &["login", "oauth", "access_token"],
        )?;
        let response = self
            .http
            .post(url)
            .header(header::ACCEPT, "application/json")
            .json(body)
            .send()
            .await?;
        let status = response.status();
        // OAuth errors may arrive with a 400 or 401 status and a JSON `error` field.
        if !matches!(
            status,
            StatusCode::OK | StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED
        ) {
            check_status(status, response.headers())?;
            return Err(GitHubError::Status(status.as_u16()));
        }
        let bytes = read_token_body(response).await?;
        let mut token: TokenResponse = match parse_json(&bytes) {
            Ok(token) => token,
            Err(_) if status == StatusCode::UNAUTHORIZED => return Err(GitHubError::Unauthorized),
            Err(error) => return Err(error),
        };
        if let Some(error) = token.error.take() {
            return Err(match error.as_str() {
                "bad_refresh_token" | "invalid_grant" if refreshing => GitHubError::RefreshRevoked,
                "incorrect_client_credentials" | "invalid_client" => {
                    GitHubError::InvalidAppCredentials
                }
                _ => GitHubError::Unauthorized,
            });
        }
        if status == StatusCode::UNAUTHORIZED {
            return Err(GitHubError::Unauthorized);
        }
        if status != StatusCode::OK {
            return Err(GitHubError::Status(status.as_u16()));
        }
        let now = Utc::now();
        let expiry = |secs: Option<i64>| {
            secs.and_then(TimeDelta::try_seconds)
                .and_then(|delta| now.checked_add_signed(delta))
        };
        Ok(OAuthTokenSet {
            access_token: token
                .access_token
                .take()
                .map(Zeroizing::new)
                .ok_or(GitHubError::Schema)?,
            refresh_token: token.refresh_token.take().map(Zeroizing::new),
            access_expires_at: expiry(token.expires_in),
            refresh_expires_at: expiry(token.refresh_token_expires_in),
        })
    }

    pub async fn exchange_oauth_code(
        &self,
        app: &GitHubAppConfig,
        code: &str,
        code_verifier: &str,
    ) -> Result<OAuthTokenSet, GitHubError> {
        let body = CodeExchange {
            client_id: &app.client_id,
            client_secret: app.client_secret.expose_secret(),
            code,
            redirect_uri: &app.redirect_url,
            code_verifier,
        };
        self.request_token(&body, false).await
    }

    pub async fn refresh_user_token(
        &self,
        app: &GitHubAppConfig,
        refresh_token: &str,
    ) -> Result<OAuthTokenSet, GitHubError> {
        let body = TokenRefresh {
            client_id: &app.client_id,
            client_secret: app.client_secret.expose_secret(),
            grant_type: "refresh_token",
            refresh_token,
        };
        self.request_token(&body, true).await
    }

    #[allow(clippy::unused_self)]
    fn authorized(
        &self,
        request: RequestBuilder,
        token: &str,
    ) -> Result<RequestBuilder, GitHubError> {
        let bearer = Zeroizing::new(format!("Bearer {token}"));
        let mut value = HeaderValue::from_str(&bearer).map_err(|_| GitHubError::Unauthorized)?;
        value.set_sensitive(true);
        Ok(request
            .header(header::AUTHORIZATION, value)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", API_VERSION))
    }

    async fn graphql(
        &self,
        token: &str,
        query: &str,
        variables: &Value,
    ) -> Result<GqlReply, GitHubError> {
        let url = endpoint(&self.config.api_base_url, &["graphql"])?;
        let request = self
            .http
            .post(url)
            .json(&json!({ "query": query, "variables": variables }));
        let response = self.authorized(request, token)?.send().await?;
        check_status(response.status(), response.headers())?;
        let headers = response.headers().clone();
        let bytes = read_bounded(response).await?;
        let body: GqlBody = parse_json(&bytes)?;
        if body
            .errors
            .iter()
            .any(|e| e.kind.as_deref() == Some("RATE_LIMITED"))
        {
            return Err(GitHubError::RateLimited {
                retry_after_secs: retry_after(&headers),
            });
        }
        let Some(data) = body.data.filter(|d| !d.is_null()) else {
            let limited = headers.contains_key(header::RETRY_AFTER)
                || header_i64(&headers, "x-ratelimit-remaining") == Some(0)
                || body
                    .errors
                    .iter()
                    .any(|e| matches!(e.kind.as_deref(), Some("RATE_LIMITED" | "RATE_LIMIT")));
            return Err(if limited {
                GitHubError::RateLimited {
                    retry_after_secs: retry_after(&headers),
                }
            } else {
                gql_failure(&body.errors)
            });
        };
        let budget = graphql_budget(&data);
        Ok(GqlReply {
            data,
            errors: body.errors,
            budget,
        })
    }

    /// Fetches one page, stepping down the page size while GitHub cannot serve it.
    /// The size that worked stays in `size` for the following pages.
    async fn graphql_page(
        &self,
        token: &str,
        query: &str,
        variables: &mut Value,
        size: &mut usize,
    ) -> Result<GqlReply, GitHubError> {
        loop {
            variables["first"] = json!(PAGE_SIZES[*size]);
            match self.graphql(token, query, variables).await {
                Err(GitHubError::Oversized | GitHubError::Status(502 | 504))
                    if *size + 1 < PAGE_SIZES.len() =>
                {
                    *size += 1;
                }
                reply => return reply,
            }
        }
    }

    pub async fn fetch_viewer(
        &self,
        token: &str,
    ) -> Result<(ViewerProfile, RateBudgetView), GitHubError> {
        let reply = self.graphql(token, VIEWER_QUERY, &json!({})).await?;
        let text = |key: &str| {
            reply
                .data
                .pointer(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let profile = ViewerProfile {
            id: text("/viewer/id").ok_or(GitHubError::Schema)?,
            login: text("/viewer/login").ok_or(GitHubError::Schema)?,
            name: text("/viewer/name"),
            avatar_url: text("/viewer/avatarUrl"),
        };
        Ok((profile, reply.budget))
    }

    pub async fn discover_repos(
        &self,
        token: &str,
        etag: Option<&str>,
    ) -> Result<RepoDiscoveryResult, GitHubError> {
        let mut url = endpoint(&self.config.api_base_url, &["user", "repos"])?;
        url.query_pairs_mut()
            .append_pair("affiliation", "owner,collaborator,organization_member")
            .append_pair("visibility", "all")
            .append_pair("per_page", &REPOS_PER_PAGE.to_string());
        let origin = url.origin();
        let mut next = Some(url);
        let mut repos = Vec::new();
        let mut new_etag = None;
        let mut budget = empty_budget();
        let mut complete = true;
        let mut pages = 0;

        while let Some(url) = next.take() {
            if pages >= MAX_REPO_PAGES {
                complete = false;
                break;
            }
            let mut request = self.authorized(self.http.get(url), token)?;
            if pages == 0
                && let Some(tag) = etag
            {
                request = request.header(header::IF_NONE_MATCH, tag);
            }
            let response = request.send().await?;
            let status = response.status();
            let headers = response.headers().clone();
            merge_budget(&mut budget, &rest_budget(&headers));
            if pages == 0 && etag.is_some() && status == StatusCode::NOT_MODIFIED {
                return Ok(RepoDiscoveryResult::NotModified {
                    rate_budget: budget,
                });
            }
            check_status(status, &headers)?;
            // A partial or otherwise unusual success must not pass for a full page.
            if status != StatusCode::OK {
                return Err(GitHubError::Status(status.as_u16()));
            }
            complete &= !sso_partial(&headers);
            let bytes = read_bounded(response).await?;
            let page: Vec<RestRepo> = parse_json(&bytes)?;
            repos.extend(page.into_iter().map(DiscoveredRepoInput::from));
            if pages == 0 {
                new_etag = headers
                    .get(header::ETAG)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
            }
            pages += 1;
            match next_link(&headers) {
                Ok(Some(link)) => {
                    let link = Url::parse(&link).map_err(|_| GitHubError::BadUrl)?;
                    if link.origin() != origin {
                        return Err(GitHubError::ForeignLink);
                    }
                    next = Some(link);
                }
                Ok(None) => {}
                Err(()) => complete = false,
            }
        }
        // A first-page ETag says nothing about later pages. A full page is not cached either,
        // because a second page could appear without changing the first one.
        let cacheable = pages == 1 && complete && repos.len() < REPOS_PER_PAGE;
        Ok(RepoDiscoveryResult::Loaded {
            repos,
            etag: new_etag.filter(|_| cacheable),
            complete,
            rate_budget: budget,
        })
    }

    async fn scan(&self, token: &str, request: ScanRequest<'_>) -> Result<Scan, GitHubError> {
        let mut scan = Scan {
            nodes: Vec::new(),
            complete: true,
            budget: empty_budget(),
            total: None,
            default_branch: None,
        };
        let mut cursor: Option<String> = None;
        let mut size = 0;
        for page in 0..request.max_pages {
            let mut variables = request.variables.clone();
            variables["states"] = json!(request.states);
            variables["cursor"] = json!(cursor);
            let mut reply = self
                .graphql_page(token, request.query, &mut variables, &mut size)
                .await?;
            merge_budget(&mut scan.budget, &reply.budget);
            scan.complete &= reply.errors.is_empty();

            let Some(root) = reply
                .data
                .pointer_mut(request.root)
                .filter(|r| !r.is_null())
            else {
                return Err(gql_failure(&reply.errors));
            };
            if let Some(expected) = request.expected_repo_id {
                // The name may now belong to a different repository.
                if root.get("id").and_then(Value::as_str) != Some(expected) {
                    return Err(GitHubError::NotFound);
                }
                scan.default_branch = root
                    .pointer("/defaultBranchRef/name")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            let connection = root
                .get_mut("pullRequests")
                .map(Value::take)
                .filter(|c| !c.is_null());
            let Some(connection) = connection else {
                return Err(gql_failure(&reply.errors));
            };
            let connection: Conn<Value> =
                serde_json::from_value(connection).map_err(|_| GitHubError::Schema)?;
            scan.total = connection.total_count.or(scan.total);

            let mut reached_old = false;
            let Some(nodes) = connection.nodes else {
                scan.complete = false;
                break;
            };
            for node in nodes {
                let parsed = node.and_then(|n| serde_json::from_value::<PrNode>(n).ok());
                let Some(node) = parsed else {
                    scan.complete = false;
                    continue;
                };
                if request.since.is_some_and(|since| node.updated_at < since) {
                    reached_old = true;
                } else {
                    scan.nodes.push(node);
                }
            }
            let Some(info) = connection.page_info else {
                scan.complete = false;
                break;
            };
            if reached_old || !info.has_next_page {
                break;
            }
            if info.end_cursor.is_none() || page + 1 == request.max_pages {
                scan.complete = false;
                break;
            }
            cursor = info.end_cursor;
        }
        Ok(scan)
    }

    pub async fn fetch_repo_prs(
        &self,
        token: &str,
        owner: &str,
        name: &str,
        repo_id: &str,
        viewer_id: &str,
        closed_since: DateTime<Utc>,
    ) -> Result<PrSyncResult, GitHubError> {
        let request = |states, max_pages, since| ScanRequest {
            query: REPO_PRS_QUERY,
            variables: json!({ "owner": owner, "name": name }),
            root: "/repository",
            expected_repo_id: Some(repo_id),
            states,
            max_pages,
            since,
        };
        let open = self
            .scan(token, request(&["OPEN"], MAX_OPEN_PAGES, None))
            .await?;
        let closed = self
            .scan(
                token,
                request(&["CLOSED", "MERGED"], MAX_CLOSED_PAGES, Some(closed_since)),
            )
            .await?;
        let mut budget = open.budget;
        merge_budget(&mut budget, &closed.budget);
        let mut all_children_complete = true;
        let mut prs: Vec<SyncedPrInput> = open
            .nodes
            .into_iter()
            .chain(closed.nodes)
            .map(|node| {
                let (pr, fully_read) = map_pr(node, repo_id, viewer_id, true);
                all_children_complete &= fully_read;
                pr
            })
            .collect();
        if let Some(branch) = open.default_branch.as_deref() {
            add_branch_dependencies(&mut prs, &format!("{owner}/{name}"), branch);
            if open.complete {
                for pr in &mut prs {
                    pr.replace_dependencies = true;
                }
            }
        }
        Ok(PrSyncResult {
            prs,
            complete: open.complete && closed.complete && all_children_complete,
            rate_budget: budget,
        })
    }

    async fn search_open_authored(&self, token: &str) -> Result<SearchSummary, GitHubError> {
        let mut url = endpoint(&self.config.api_base_url, &["search", "issues"])?;
        url.query_pairs_mut()
            .append_pair("q", "is:pr author:@me is:open")
            .append_pair("per_page", "1");
        let response = self.authorized(self.http.get(url), token)?.send().await?;
        check_status(response.status(), response.headers())?;
        let bytes = read_bounded(response).await?;
        parse_json(&bytes)
    }

    pub async fn fetch_authored_prs(
        &self,
        token: &str,
        viewer_id: &str,
        closed_since: DateTime<Utc>,
    ) -> Result<AuthoredSyncResult, GitHubError> {
        let request = |states, max_pages, since| ScanRequest {
            query: AUTHORED_QUERY,
            variables: json!({}),
            root: "/viewer",
            expected_repo_id: None,
            states,
            max_pages,
            since,
        };
        let open = self
            .scan(token, request(&["OPEN"], MAX_AUTHORED_OPEN_PAGES, None))
            .await?;
        let closed = self
            .scan(
                token,
                request(&["CLOSED", "MERGED"], MAX_CLOSED_PAGES, Some(closed_since)),
            )
            .await?;
        let mut complete = open.complete && closed.complete;
        let mut budget = open.budget;
        merge_budget(&mut budget, &closed.budget);

        let fetched = i64::try_from(open.nodes.len()).ok();
        complete &= open.total.is_none_or(|total| Some(total) == fetched);
        match self.search_open_authored(token).await {
            Ok(search) => {
                complete &=
                    !search.incomplete_results && i64::try_from(search.total_count).ok() == fetched;
            }
            Err(
                error @ (GitHubError::Unauthorized
                | GitHubError::RateLimited { .. }
                | GitHubError::InvalidAppCredentials),
            ) => return Err(error),
            Err(_) => complete = false,
        }

        let mut items = Vec::new();
        for node in open.nodes.into_iter().chain(closed.nodes) {
            if node.author.as_ref().and_then(|a| a.id.as_deref()) != Some(viewer_id) {
                continue;
            }
            let Some(repo) = node.repository.as_ref().map(repo_input) else {
                complete = false;
                continue;
            };
            let (pr, fully_read) = map_pr(node, &repo.id, viewer_id, false);
            complete &= fully_read;
            items.push(ExternalPr { repo, pr });
        }
        Ok(AuthoredSyncResult {
            items,
            complete,
            rate_budget: budget,
        })
    }

    pub async fn reconcile_open_nodes(
        &self,
        token: &str,
        viewer_id: &str,
        node_ids: &[String],
    ) -> Result<ReconcileResult, GitHubError> {
        let mut result = ReconcileResult {
            items: Vec::new(),
            revoked_or_missing_ids: Vec::new(),
            complete: true,
            rate_budget: empty_budget(),
        };
        for chunk in node_ids.chunks(NODE_CHUNK) {
            let mut reply = self
                .graphql(token, NODES_QUERY, &json!({ "ids": chunk }))
                .await?;
            merge_budget(&mut result.rate_budget, &reply.budget);
            result.complete &= reply.errors.is_empty();
            let nodes = reply.data.get_mut("nodes").map(Value::take);
            let Some(Value::Array(nodes)) = nodes else {
                result.complete = false;
                continue;
            };
            if nodes.len() != chunk.len() {
                result.complete = false;
                continue;
            }
            // Deletion is allowed only if every error is tied to one specific null node.
            let unambiguous = reply.errors.iter().all(|e| {
                matches!(e.kind.as_deref(), Some("NOT_FOUND" | "FORBIDDEN"))
                    && error_node_index(e).is_some_and(|i| nodes.get(i).is_some_and(Value::is_null))
            });
            for (index, (id, node)) in chunk.iter().zip(nodes).enumerate() {
                if node.is_null() {
                    let has = |kind: &str| {
                        reply.errors.iter().any(|e| {
                            e.kind.as_deref() == Some(kind) && error_node_index(e) == Some(index)
                        })
                    };
                    if unambiguous && has("NOT_FOUND") && !has("FORBIDDEN") {
                        result.revoked_or_missing_ids.push(id.clone());
                    } else {
                        result.complete = false;
                    }
                    continue;
                }
                let Ok(node) = serde_json::from_value::<PrNode>(node) else {
                    result.complete = false;
                    continue;
                };
                if node.id != *id {
                    result.complete = false;
                    continue;
                }
                let Some(repo) = node.repository.as_ref().map(repo_input) else {
                    result.complete = false;
                    continue;
                };
                let (pr, fully_read) = map_pr(node, &repo.id, viewer_id, false);
                result.complete &= fully_read;
                result.items.push(ExternalPr { repo, pr });
            }
        }
        Ok(result)
    }
}
