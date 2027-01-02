//! Hardened, read-only GitHub REST, GraphQL and OAuth client.
//!
//! Tokens, OAuth codes and client secrets are never logged or echoed. Errors carry no URLs
//! and no response bodies.
#![forbid(unsafe_code)]
#![allow(clippy::missing_errors_doc)]

mod actions;
mod issues;
mod manifest_exchange;
mod stacks;

pub use actions::*;
pub use stacks::*;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::{Client, RequestBuilder, Response, StatusCode, Url, redirect};
use secrecy::{ExposeSecret, SecretString};
use serde::de::{self, DeserializeOwned, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::domain::{
    CoverageReport, DependencyKind, IssueLinkKind, Mergeability, PrState, RateBudgetView,
    RepoPermission,
};
use crate::storage::{
    DiscoveredRepoInput, SyncedArtifactVersionInput, SyncedCheckInput, SyncedCommentInput,
    SyncedDepEdgeInput, SyncedEventInput, SyncedIssueRefInput, SyncedPrInput, SyncedReviewInput,
    SyncedThreadInput,
};

const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOKEN_RESPONSE_BYTES: usize = 64 * 1024;
const USER_AGENT: &str = concat!("pr-horizon/", env!("CARGO_PKG_VERSION"));
const API_VERSION: &str = "2022-11-28";
const ARTIFACT_API_VERSION: &str = "2026-03-10";
const MAX_ARTIFACT_PAGES: usize = 10;
/// Artifact page sizes, tried in order while a page is oversized.
const ARTIFACT_PAGE_SIZES: [usize; 4] = [100, 25, 5, 1];
/// Longest accepted artifact identifier (bytes) and stored label (characters).
const ARTIFACT_TEXT_LIMIT: usize = 256;
const REPOS_PER_PAGE: usize = 100;
const MAX_REPO_PAGES: usize = 50;
const MAX_OPEN_PAGES: usize = 20;
const MAX_AUTHORED_OPEN_PAGES: usize = 40;
const MAX_CLOSED_PAGES: usize = 20;
const MAX_EXTRA_CONTEXT_PAGES: usize = 10;
/// Bound the extra requests spent on history so other repositories can still sync.
const MAX_CLOSED_CONTEXT_REQUESTS: usize = 50;
pub(crate) const GRAPHQL_BUDGET_RESERVE: i64 = 200;
pub(crate) const NODE_CHUNK: usize = 25;
const EXCERPT_CHARS: usize = 280;
/// Optional artifact pagination stops below this many remaining REST requests.
const REST_BUDGET_RESERVE: i64 = 200;
/// Pull request page sizes, tried in order while GitHub cannot serve a page.
const PAGE_SIZES: [usize; 4] = [25, 10, 5, 1];

macro_rules! check_contexts {
    ($args:literal) => {
        concat!(
            "statusCheckRollup { contexts(",
            $args,
            ") { totalCount \
             pageInfo { hasNextPage endCursor } nodes { __typename \
               ... on CheckRun { name status conclusion detailsUrl startedAt completedAt \
                 databaseId checkSuite { app { slug } } } \
               ... on StatusContext { context state targetUrl createdAt id } } } } "
        )
    };
}

const CHECK_CONTEXTS_QUERY: &str = concat!(
    "query($id: ID!, $cursor: String!) { node(id: $id) { ... on Commit { oid ",
    check_contexts!("first: 100, after: $cursor"),
    "} } rateLimit { cost remaining limit resetAt } }"
);

macro_rules! pr_fragment {
    () => {
        concat!(
            "fragment PrFields on PullRequest { \
         id number title url state isDraft baseRefName baseRefOid headRefName headRefOid \
         headRepository { nameWithOwner } additions deletions changedFiles mergeable \
         reviewDecision createdAt updatedAt closedAt mergedAt mergeQueueEntry { id } \
         repository { id name nameWithOwner visibility isArchived isFork \
           owner { __typename login } } \
         author { __typename ... on User { id login } ... on Bot { login } } \
         labels(first: 10) { pageInfo { hasNextPage } nodes { name } } \
         commits(last: 1) { totalCount nodes { commit { id oid ",
            check_contexts!("first: 30"),
            "} } } \
         latestReviews(first: 15) { pageInfo { hasNextPage } \
           nodes { id author { __typename ... on User { login } \
           ... on Bot { login } } state bodyText submittedAt commit { oid } } } \
         reviewThreads(first: 20) { pageInfo { hasNextPage } \
           nodes { id path line isResolved isOutdated \
           comments(first: 3) { pageInfo { hasNextPage } \
             nodes { id author { __typename ... on User { login } \
             ... on Bot { login } } bodyText createdAt } } } } \
         closingIssuesReferences(first: 10) { pageInfo { hasNextPage } \
           nodes { id number title state url repository { nameWithOwner } } } \
         headRef { name } \
         readyTimeline: timelineItems(last: 1, itemTypes: [READY_FOR_REVIEW_EVENT]) { \
           nodes { __typename ... on ReadyForReviewEvent { id createdAt actor { __typename \
             ... on User { login } ... on Bot { login } } } } } \
         xrefTimeline: timelineItems(last: 20, itemTypes: [CROSS_REFERENCED_EVENT]) { \
           nodes { __typename ... on CrossReferencedEvent { id createdAt actor { __typename \
             ... on User { login } ... on Bot { login } } \
             source { __typename ... on PullRequest { id number } \
             ... on Issue { id number title state url repository { nameWithOwner } } } } } } \
         timelineItems(last: 20, itemTypes: [CONVERT_TO_DRAFT_EVENT, REOPENED_EVENT, \
           HEAD_REF_FORCE_PUSHED_EVENT, REVIEW_REQUESTED_EVENT, \
           REVIEW_DISMISSED_EVENT]) { nodes { __typename \
           ... on ConvertToDraftEvent { id createdAt actor { __typename \
             ... on User { login } ... on Bot { login } } } \
           ... on ReopenedEvent { id createdAt actor { __typename \
             ... on User { login } ... on Bot { login } } } \
           ... on HeadRefForcePushedEvent { id createdAt actor { __typename \
             ... on User { login } ... on Bot { login } } } \
           ... on ReviewRequestedEvent { id createdAt actor { __typename \
             ... on User { login } ... on Bot { login } } } \
           ... on ReviewDismissedEvent { id createdAt actor { __typename \
             ... on User { login } ... on Bot { login } } } } } }"
        )
    };
}

const VIEWER_QUERY: &str = "query { viewer { id login name avatarUrl } \
    rateLimit { cost remaining limit resetAt } }";

const REPO_PRS_QUERY: &str = concat!(
    "query($owner: String!, $name: String!, $states: [PullRequestState!], $cursor: String, \
       $first: Int!) { \
     repository(owner: $owner, name: $name) { id \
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

impl GitHubError {
    pub(crate) fn coverage_reason(&self) -> String {
        match self {
            Self::Transport(_) => "GitHub request failed in transit.".to_owned(),
            Self::GraphqlForbidden | Self::Forbidden => {
                "GitHub denied access. Check the app permissions or token scope.".to_owned()
            }
            Self::NotFound => {
                "GitHub could not find this resource or it is not visible to the connection."
                    .to_owned()
            }
            Self::Unauthorized
            | Self::RateLimited { .. }
            | Self::RefreshRevoked
            | Self::InvalidAppCredentials
            | Self::Oversized
            | Self::Status(_)
            | Self::Schema
            | Self::ForeignLink
            | Self::BadUrl => self.to_string(),
        }
    }
}

/// Errors that make every further request pointless.
pub(crate) fn is_fatal(error: &GitHubError) -> bool {
    matches!(
        error,
        GitHubError::RateLimited { .. }
            | GitHubError::Unauthorized
            | GitHubError::RefreshRevoked
            | GitHubError::InvalidAppCredentials
    )
}

pub(crate) fn graphql_budget_low(budget: &RateBudgetView) -> bool {
    budget
        .graphql_remaining
        .is_some_and(|remaining| remaining < GRAPHQL_BUDGET_RESERVE)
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
        report: CoverageReport,
        complete: bool,
        rate_budget: RateBudgetView,
    },
}

#[derive(Debug)]
pub struct PrSyncResult {
    pub prs: Vec<SyncedPrInput>,
    pub complete: bool,
    pub report: CoverageReport,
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
    pub report: CoverageReport,
    pub rate_budget: RateBudgetView,
}

#[derive(Debug)]
pub struct ReconcileResult {
    pub items: Vec<ExternalPr>,
    pub revoked_or_missing_ids: Vec<String>,
    pub complete: bool,
    pub report: CoverageReport,
    pub rate_budget: RateBudgetView,
}

impl ReconcileResult {
    fn issue(&mut self, reason: &'static str) {
        self.report.add("Reconciliation", None, None, None, reason);
    }
}

/// Outcome of reading the artifact metadata of one pull request head.
#[derive(Debug, Clone)]
pub enum PrArtifactsFetch {
    Loaded {
        versions: Vec<SyncedArtifactVersionInput>,
        complete: bool,
        rate_budget: RateBudgetView,
    },
    HeadChanged {
        rate_budget: RateBudgetView,
    },
    Unavailable {
        rate_budget: RateBudgetView,
    },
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
    let declared = response.content_length();
    if declared.is_some_and(|len| len > limit) {
        return Err(GitHubError::Oversized);
    }
    // A declared length is preallocated, so no reallocation leaves copies of the body behind.
    let capacity = declared.and_then(|len| usize::try_from(len).ok());
    let mut body = Zeroizing::new(Vec::with_capacity(capacity.unwrap_or(0)));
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

// Never copy an error message or an arbitrary path into the report.
const REPORT_FIELDS: &[&str] = &[
    "pullRequests",
    "repository",
    "headRef",
    "headRepository",
    "author",
    "mergeQueueEntry",
    "labels",
    "latestReviews",
    "reviewThreads",
    "comments",
    "closingIssuesReferences",
    "commits",
    "statusCheckRollup",
    "contexts",
    "checkSuite",
    "reviewDecision",
    "mergeable",
    "changedFiles",
    "additions",
    "deletions",
    "headRefOid",
    "baseRefOid",
];

impl GqlReply {
    fn record_errors(
        &self,
        report: &mut CoverageReport,
        stage: &'static str,
        repository: Option<&str>,
    ) {
        for error in self.errors.iter().filter(|e| !is_timeline_preview_error(e)) {
            let path = error.path.as_deref().unwrap_or_default();
            let (nodes, index) = match path {
                [root, prs, nodes, index, ..] if prs == "pullRequests" && nodes == "nodes" => (
                    root.as_str()
                        .and_then(|key| self.data.get(key))
                        .and_then(|v| v.pointer("/pullRequests/nodes")),
                    index.as_u64(),
                ),
                [nodes, index, ..] if nodes == "nodes" => (self.data.get("nodes"), index.as_u64()),
                _ => (None, None),
            };
            let pr = index
                .and_then(|i| usize::try_from(i).ok())
                .and_then(|i| nodes?.get(i));
            let repo = repository.or_else(|| pr?.pointer("/repository/nameWithOwner")?.as_str());
            let number = pr.and_then(|p| p.get("number")).and_then(Value::as_i64);
            let field = path
                .iter()
                .rev()
                .filter_map(Value::as_str)
                .find_map(|s| REPORT_FIELDS.iter().copied().find(|f| *f == s));
            let reason = match error.kind.as_deref() {
                Some("FORBIDDEN") => {
                    "GitHub denied access (FORBIDDEN). Check the app permissions or token scope."
                }
                Some("NOT_FOUND") => {
                    "GitHub could not find this resource or it is hidden (NOT_FOUND)."
                }
                Some("SERVICE_UNAVAILABLE" | "INTERNAL") => {
                    "GitHub could not serve the query. Retry the sync later."
                }
                _ => "GitHub returned a GraphQL error for this query.",
            };
            report.add(stage, repo, number, field, reason);
        }
    }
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

/// Timeline items are a preview, so their errors do not reduce coverage.
fn is_timeline_preview_error(error: &GqlError) -> bool {
    error.path.as_deref().is_some_and(|path| {
        path.iter().any(|segment| {
            matches!(
                segment.as_str(),
                Some("timelineItems" | "readyTimeline" | "xrefTimeline")
            )
        })
    })
}

/// Whether an error hit the `headRef` of the pull request at `index` of a node list, so that a
/// null `headRef` proves nothing.
fn head_ref_has_error(errors: &[GqlError], index: usize) -> bool {
    let index = u64::try_from(index).ok();
    // An error without a path may concern any field.
    errors.iter().any(|error| match error.path.as_deref() {
        None | Some([]) => true,
        Some(path) => path.windows(3).any(|w| {
            w[0].as_str() == Some("nodes")
                && w[1].as_u64() == index
                && w[2].as_str() == Some("headRef")
        }),
    })
}

/// Whether an error hit a cross-reference timeline, so that missing items prove nothing.
fn xref_timeline_has_error(errors: &[GqlError]) -> bool {
    errors.iter().any(|error| {
        error.path.as_deref().is_some_and(|path| {
            path.iter()
                .any(|segment| segment.as_str() == Some("xrefTimeline"))
        })
    })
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
    default_branch: Option<String>,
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
            default_branch: repo
                .default_branch
                .filter(|branch| !branch.trim().is_empty()),
        }
    }
}

#[derive(Deserialize)]
struct SearchSummary {
    total_count: u64,
    incomplete_results: bool,
}

#[derive(Deserialize)]
struct ArtifactEnvelope {
    artifacts: Vec<ArtifactMeta>,
}

/// An identifier reported as a string or an integer; every other JSON type is rejected.
#[derive(Clone)]
struct ScalarId(String);

struct ScalarIdVisitor;

impl Visitor<'_> for ScalarIdVisitor {
    type Value = ScalarId;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a string or integer identifier")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        Ok(ScalarId(value.to_owned()))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
        Ok(ScalarId(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
        Ok(ScalarId(value.to_string()))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
        Ok(ScalarId(value.to_string()))
    }
}

impl<'de> Deserialize<'de> for ScalarId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ScalarIdVisitor)
    }
}

/// Metadata only. There is deliberately no `body` field and no flattened catch-all, so serde
/// discards artifact contents while parsing.
#[derive(Deserialize)]
struct ArtifactMeta {
    id: ScalarId,
    number: Option<i64>,
    version_id: Option<ScalarId>,
    version: Option<ScalarId>,
    name: Option<String>,
    artifact_type: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    #[allow(clippy::option_option)]
    #[serde(default, deserialize_with = "some_option")]
    commit_oid: Option<Option<String>>,
    actor: Option<ArtifactActor>,
    author: Option<ArtifactActor>,
    created_at: Option<DateTime<Utc>>,
    updated_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct ArtifactActor {
    login: Option<String>,
}

enum ArtifactPageOutcome {
    Loaded {
        artifacts: Vec<ArtifactMeta>,
        complete: bool,
    },
    Unavailable,
}

#[derive(Deserialize)]
struct RestPull {
    node_id: Option<String>,
    head: RestHead,
}

#[derive(Deserialize)]
struct RestHead {
    sha: String,
}

/// Accepts a bare array as well as an `artifacts` envelope without building a `Value` tree.
fn parse_artifacts(bytes: &[u8]) -> Result<Vec<ArtifactMeta>, GitHubError> {
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'[') {
        parse_json(bytes)
    } else {
        parse_json::<ArtifactEnvelope>(bytes).map(|envelope| envelope.artifacts)
    }
}

fn capped_label(text: &str) -> String {
    text.chars().take(ARTIFACT_TEXT_LIMIT).collect()
}

/// Returns the version and whether GitHub reported all of its metadata. `None` means the version
/// cannot be told apart from others or GitHub omitted a field that must not be invented.
fn artifact_input(meta: ArtifactMeta) -> Option<(SyncedArtifactVersionInput, bool)> {
    let ScalarId(artifact_id) = meta.id;
    if artifact_id.is_empty() || artifact_id.len() > ARTIFACT_TEXT_LIMIT {
        return None;
    }
    let number = meta.number?;
    let artifact_type = meta.artifact_type.or(meta.kind)?;
    let created_at = meta.created_at.or(meta.updated_at)?;
    let updated_at = meta.updated_at.unwrap_or(created_at);
    // An omitted field is schema drift, unlike an explicit `null` for an unbound version.
    let commit_oid_present = meta.commit_oid.is_some();
    let raw_oid = meta.commit_oid.flatten();
    let had_oid = raw_oid.is_some();
    let commit_oid = raw_oid
        .filter(|oid| (7..=64).contains(&oid.len()) && oid.bytes().all(|b| b.is_ascii_hexdigit()));
    let invalid_oid = had_oid && commit_oid.is_none();
    let explicit_id = meta.version_id.or(meta.version);
    let used_fallback_id = explicit_id.is_none();
    let version_id = match (explicit_id, &commit_oid) {
        (Some(ScalarId(id)), _) => id,
        (None, Some(oid)) => format!("{number}:{oid}"),
        (None, None) => format!("num:{number}"),
    };
    if version_id.is_empty() || version_id.len() > ARTIFACT_TEXT_LIMIT {
        return None;
    }
    let metadata_complete = !used_fallback_id
        && !invalid_oid
        && commit_oid_present
        && meta.created_at.is_some()
        && meta.updated_at.is_some();
    let actor = meta.actor.or(meta.author);
    let version = SyncedArtifactVersionInput {
        name: capped_label(
            &meta
                .name
                .unwrap_or_else(|| format!("artifact-{artifact_id}")),
        ),
        artifact_id,
        version_id,
        number,
        artifact_type: capped_label(&artifact_type),
        commit_oid,
        actor_login: actor
            .and_then(|a| a.login)
            .map(|login| capped_label(&login)),
        created_at,
        updated_at,
    };
    Some((version, metadata_complete))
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
    /// Outer `None`: not queried. `Some(None)`: GitHub reported the head ref as null.
    #[allow(clippy::option_option)]
    #[serde(default, deserialize_with = "some_option")]
    head_ref: Option<Option<HeadRefNode>>,
    #[serde(default, deserialize_with = "lenient_timeline")]
    timeline_items: Option<Conn<TimelineNode>>,
    #[serde(default, deserialize_with = "lenient_timeline")]
    ready_timeline: Option<Conn<TimelineNode>>,
    #[serde(default, deserialize_with = "lenient_timeline")]
    xref_timeline: Option<Conn<TimelineNode>>,
}

/// Timeline items are a preview, so an unreadable one never discards the pull request.
fn lenient_timeline<'de, D>(deserializer: D) -> Result<Option<Conn<TimelineNode>>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

#[derive(Deserialize)]
struct HeadRefNode {
    #[serde(rename = "name")]
    _name: String,
}

#[allow(clippy::option_option)]
fn some_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimelineNode {
    #[serde(rename = "__typename")]
    kind: String,
    id: Option<String>,
    created_at: Option<DateTime<Utc>>,
    actor: Option<Actor>,
    source: Option<SourceNode>,
}

#[derive(Deserialize)]
struct SourceNode {
    #[serde(rename = "__typename")]
    kind: Option<String>,
    id: Option<String>,
    number: Option<i64>,
    title: Option<String>,
    state: Option<String>,
    url: Option<String>,
    repository: Option<NameWithOwner>,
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
    id: Option<String>,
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
        default_branch: None,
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
    let expected = rollup.contexts.as_ref().and_then(|c| c.total_count);
    let mut observable = true;
    let nodes = children(rollup.contexts, &mut observable);
    let total = nodes.len();
    let mut seen = HashSet::new();
    let checks: Vec<_> = nodes
        .into_iter()
        .filter_map(|n| map_check(pr_id, &commit.oid, n))
        .filter(|check| seen.insert(check.id.clone()))
        .collect();
    observable &= checks.len() == total && expected.is_none_or(|n| usize::try_from(n) == Ok(total));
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

struct MappedPr {
    pr: SyncedPrInput,
    incomplete_fields: Vec<(&'static str, String)>,
    cross_ref_pr_ids: HashSet<String>,
    has_invisible_cross_ref: bool,
}

impl MappedPr {
    fn record_incomplete(&self, report: &mut CoverageReport, stage: &'static str, repo: &str) {
        for (field, reason) in &self.incomplete_fields {
            report.add(
                stage,
                Some(repo),
                Some(self.pr.number),
                Some(field),
                reason.as_str(),
            );
        }
    }
}

#[derive(Default)]
struct Timeline {
    events: Vec<SyncedEventInput>,
    issues: Vec<SyncedIssueRefInput>,
    ready_at: Option<DateTime<Utc>>,
    cross_ref_pr_ids: HashSet<String>,
    has_invisible_cross_ref: bool,
}

fn map_cross_ref(pr_id: &str, source: Option<SourceNode>, timeline: &mut Timeline) {
    // Only positive evidence of an unreadable pull request counts as an invisible reference.
    let Some(source) = source else {
        return;
    };
    match (source.kind.as_deref(), source.id) {
        (Some("PullRequest"), Some(id)) => {
            timeline.cross_ref_pr_ids.insert(id);
        }
        (Some("PullRequest"), None) => timeline.has_invisible_cross_ref = true,
        (Some("Issue"), Some(id)) => {
            let Some(url) = sanitize_external_url(source.url.as_deref()) else {
                return;
            };
            let (Some(issue_number), Some(repository)) = (source.number, source.repository) else {
                return;
            };
            timeline.issues.push(SyncedIssueRefInput {
                id: format!("{pr_id}:issue:{id}"),
                issue_repo: repository.name_with_owner,
                issue_number,
                title: source.title,
                state: source.state.map(|s| s.to_ascii_lowercase()),
                link_kind: IssueLinkKind::CrossReference,
                url,
                visible: true,
            });
        }
        _ => {}
    }
}

fn map_timeline(pr_id: &str, url: &str, conns: [Option<Conn<TimelineNode>>; 3]) -> Timeline {
    let mut timeline = Timeline::default();
    let nodes = conns
        .into_iter()
        .filter_map(|conn| conn.and_then(|c| c.nodes))
        .flatten()
        .flatten();
    for item in nodes {
        let (event_type, summary) = match item.kind.as_str() {
            "ReadyForReviewEvent" => ("ready_for_review", "Marked ready for review"),
            "ConvertToDraftEvent" => ("convert_to_draft", "Converted to draft"),
            "ReopenedEvent" => ("reopened", "Pull request reopened"),
            "HeadRefForcePushedEvent" => ("force_pushed", "Head branch force-pushed"),
            "ReviewRequestedEvent" => ("review_requested", "Review requested"),
            "ReviewDismissedEvent" => ("review_dismissed", "Review dismissed"),
            "CrossReferencedEvent" => ("cross_referenced", "Cross-referenced"),
            _ => continue,
        };
        if item.kind == "CrossReferencedEvent" {
            map_cross_ref(pr_id, item.source, &mut timeline);
        }
        let (Some(id), Some(at)) = (item.id, item.created_at) else {
            continue;
        };
        if event_type == "ready_for_review" {
            timeline.ready_at = timeline.ready_at.max(Some(at));
        }
        let actor = item.actor.as_ref().map(|a| actor_parts(Some(a)));
        timeline.events.push(event(
            format!("{pr_id}:{event_type}:{id}"),
            event_type,
            actor,
            summary.to_owned(),
            url,
            at,
        ));
    }
    timeline
}

/// Maps a node and reports whether all of its children and checks were read completely.
#[allow(clippy::too_many_lines)]
fn map_pr(
    node: PrNode,
    repo_id: &str,
    viewer_id: &str,
    maintainer: bool,
    head_ref_errored: bool,
    xref_has_error: bool,
) -> MappedPr {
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
    let expected_checks = head_commit
        .as_ref()
        .and_then(|c| c.status_check_rollup.as_ref())
        .and_then(|r| r.contexts.as_ref())
        .and_then(|c| c.total_count);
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

    // Only a readable, error-free window may replace the stored cross-references.
    let replace_cross_refs = !xref_has_error
        && node
            .xref_timeline
            .as_ref()
            .is_some_and(|c| c.nodes.is_some());
    let timeline = map_timeline(
        &pr_id,
        &url,
        [node.ready_timeline, node.xref_timeline, node.timeline_items],
    );
    events.extend(timeline.events);
    // A closing reference wins over a cross-reference to the same issue.
    for issue in timeline.issues {
        if issues.iter().all(|known| known.id != issue.id) {
            issues.push(issue);
        }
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
    let mut incomplete_fields = Vec::new();
    for (field, complete) in [
        ("labels", labels_complete),
        ("latestReviews", reviews_complete),
        ("reviewThreads", threads_complete),
        ("closingIssuesReferences", issues_complete),
        ("commits", commits_complete),
    ] {
        if !complete {
            incomplete_fields.push((
                field,
                "Some entries were missing, unreadable or on another page.".to_owned(),
            ));
        }
    }
    if checks_partial {
        let read = checks.len();
        let reason = expected_checks.map_or_else(
            || format!("Incomplete check results. Read {read} checks."),
            |total| {
                format!("Incomplete check results. Read {read} checks, GitHub reported {total}.")
            },
        );
        incomplete_fields.push(("statusCheckRollup.contexts", reason));
    }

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
        // Only an explicit, error-free `"headRef": null` counts; an absent field proves nothing.
        head_ref_deleted: !head_ref_errored
            && matches!(node.head_ref, Some(None))
            && node.head_repository.is_some(),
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
        ready_at: timeline.ready_at,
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
        replace_cross_refs,
        // Checks are replaced independently of the discussion windows.
        replace_checks: checks_observable,
        // Only a complete repository scan may replace dependency edges.
        replace_dependencies: false,
    };
    MappedPr {
        pr,
        incomplete_fields,
        cross_ref_pr_ids: timeline.cross_ref_pr_ids,
        has_invisible_cross_ref: timeline.has_invisible_cross_ref,
    }
}

fn references(cross_refs: &HashMap<String, HashSet<String>>, from: &str, to: &str) -> bool {
    cross_refs.get(from).is_some_and(|ids| ids.contains(to))
}

/// Whether following parent edges from `from` leads to `target`.
fn reaches(parents: &HashMap<String, Vec<String>>, from: &str, target: &str) -> bool {
    let mut stack = vec![from];
    let mut seen = HashSet::new();
    while let Some(id) = stack.pop() {
        if id == target {
            return true;
        }
        if seen.insert(id) {
            stack.extend(parents.get(id).into_iter().flatten().map(String::as_str));
        }
    }
    false
}

/// Relabels every edge that lies on a directed cycle.
fn mark_cycles(prs: &mut [SyncedPrInput]) {
    let parents: HashMap<String, Vec<String>> = prs
        .iter()
        .map(|pr| {
            let ids = pr
                .dependencies
                .iter()
                .filter_map(|e| e.parent_pr_id.clone());
            (pr.id.clone(), ids.collect())
        })
        .collect();
    for pr in prs {
        for edge in &mut pr.dependencies {
            if edge
                .parent_pr_id
                .as_deref()
                .is_some_and(|parent| reaches(&parents, parent, &pr.id))
            {
                edge.kind = DependencyKind::Cycle;
                "cycle detected in stacked pull request graph".clone_into(&mut edge.evidence);
            }
        }
    }
}

fn add_branch_dependencies(
    prs: &mut [SyncedPrInput],
    full_name: &str,
    default_branch: &str,
    cross_refs: &HashMap<String, HashSet<String>>,
    invisible: &HashSet<String>,
    open_complete: bool,
) {
    let mut heads: HashMap<String, Vec<(String, i64)>> = HashMap::new();
    let mut retired: HashMap<String, (String, i64)> = HashMap::new();
    for pr in prs.iter().filter(|pr| {
        pr.head_repo_full_name
            .as_deref()
            .is_some_and(|r| r.eq_ignore_ascii_case(full_name))
    }) {
        // Closing a pull request does not delete its branch; only a deleted head ref does.
        if pr.head_ref_deleted {
            retired
                .entry(pr.head_ref.clone())
                .or_insert_with(|| (pr.id.clone(), pr.number));
        } else if pr.state == PrState::Open {
            heads
                .entry(pr.head_ref.clone())
                .or_default()
                .push((pr.id.clone(), pr.number));
        }
    }
    for pr in &mut *prs {
        if pr.state != PrState::Open || pr.base_ref == default_branch {
            continue;
        }
        let mut has_open_parent = false;
        for (parent_id, number) in heads.get(&pr.base_ref).into_iter().flatten() {
            if *parent_id == pr.id {
                continue;
            }
            has_open_parent = true;
            let verified = references(cross_refs, &pr.id, parent_id)
                || references(cross_refs, parent_id, &pr.id);
            let (kind, evidence) = if verified {
                (
                    DependencyKind::Verified,
                    "base ref matches open PR head ref and cross-referenced",
                )
            } else {
                (
                    DependencyKind::BranchHeuristic,
                    "base ref matches open PR head ref in same repository",
                )
            };
            pr.dependencies.push(SyncedDepEdgeInput {
                id: format!("{}:dep:{parent_id}", pr.id),
                parent_pr_id: Some(parent_id.clone()),
                parent_label: format!("#{number}"),
                kind,
                evidence: evidence.to_owned(),
            });
        }
        // An incomplete open scan may have missed the real parent.
        if !has_open_parent && open_complete {
            if let Some((parent_id, number)) = retired.get(&pr.base_ref) {
                pr.dependencies.push(SyncedDepEdgeInput {
                    id: format!("{}:dep:{parent_id}", pr.id),
                    parent_pr_id: Some(parent_id.clone()),
                    parent_label: format!("#{number}"),
                    kind: DependencyKind::DeletedBranch,
                    evidence: "target base branch belongs to a deleted head ref".to_owned(),
                });
            } else if invisible.contains(&pr.id) {
                pr.dependencies.push(SyncedDepEdgeInput {
                    id: format!("{}:dep:invisible", pr.id),
                    parent_pr_id: None,
                    parent_label: "inaccessible PR".to_owned(),
                    kind: DependencyKind::InvisibleParent,
                    evidence: "cross-referenced pull request could not be read".to_owned(),
                });
            }
        }
    }
    mark_cycles(prs);
}

struct Scan {
    /// Each node with whether GitHub failed to read its `headRef` and its cross-references.
    nodes: Vec<(PrNode, bool, bool)>,
    report: CoverageReport,
    total: Option<i64>,
}

impl Scan {
    fn connection(
        &mut self,
        reply: &mut GqlReply,
        request: &ScanRequest<'_>,
    ) -> Result<Conn<Value>, GitHubError> {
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
        self.total = connection.total_count.or(self.total);

        Ok(connection)
    }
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

/// Lowers `per_page` to `size`, keeping the offset of a numbered `page`; each artifact page size
/// divides the previous one. A URL that already asks for no more than `size` is unchanged.
fn with_page_size(url: &Url, size: usize) -> Url {
    let number = |key: &str| {
        url.query_pairs()
            .find(|(name, _)| name == key)
            .and_then(|(_, value)| value.parse::<usize>().ok())
    };
    let old = number("per_page");
    if old.is_some_and(|old| old <= size) {
        return url.clone();
    }
    let page = old
        .zip(number("page"))
        .map(|(old, page)| page.saturating_sub(1).saturating_mul(old) / size + 1);
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .into_owned()
        .filter(|(key, _)| key != "per_page" && (page.is_none() || key != "page"))
        .collect();
    let mut resized = url.clone();
    {
        let mut query = resized.query_pairs_mut();
        query.clear().extend_pairs(kept);
        query.append_pair("per_page", &size.to_string());
        if let Some(page) = page {
            query.append_pair("page", &page.to_string());
        }
    }
    resized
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
        crate::sync::schedule::begin_request();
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
        crate::sync::schedule::record(&budget);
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
        let mut report = CoverageReport::default();
        let mut pages = 0;

        while let Some(url) = next.take() {
            if pages >= MAX_REPO_PAGES {
                report.add(
                    "Repositories",
                    None,
                    None,
                    None,
                    "Reached the repository page limit.",
                );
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
            if sso_partial(&headers) {
                report.add("Repositories",None,None,None,"GitHub reported partial SSO results. Authorize access for the affected organizations.");
            }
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
                Err(()) => report.add(
                    "Repositories",
                    None,
                    None,
                    None,
                    "Invalid pagination link in the repository list.",
                ),
            }
        }
        // A first-page ETag says nothing about later pages. A full page is not cached either,
        // because a second page could appear without changing the first one.
        let complete = report.is_empty();
        let cacheable = pages == 1
            && complete
            && repos.len() < REPOS_PER_PAGE
            && repos.iter().all(|repo| repo.default_branch.is_some());
        Ok(RepoDiscoveryResult::Loaded {
            repos,
            etag: new_etag.filter(|_| cacheable),
            report,
            complete,
            rate_budget: budget,
        })
    }

    /// Keep the last accepted pageInfo on any interruption. Its hasNextPage
    /// keeps the checks partial until a matching final page has been read.
    async fn expand_contexts(
        &self,
        token: &str,
        node: &mut PrNode,
        budget: &mut RateBudgetView,
        requests_left: &mut usize,
    ) -> Result<(), GitHubError> {
        let Some(commit) = node
            .commits
            .as_mut()
            .and_then(|c| c.nodes.as_mut())
            .and_then(|nodes| nodes.first_mut())
            .and_then(Option::as_mut)
            .map(|c| &mut c.commit)
        else {
            return Ok(());
        };
        if node.head_ref_oid.as_deref() != Some(commit.oid.as_str()) {
            return Ok(());
        }
        let (Some(id), Some(contexts)) = (
            commit.id.as_deref().filter(|id| !id.is_empty()),
            commit
                .status_check_rollup
                .as_mut()
                .and_then(|r| r.contexts.as_mut()),
        ) else {
            return Ok(());
        };
        let (Some(nodes), Some(total)) = (contexts.nodes.as_mut(), contexts.total_count) else {
            return Ok(());
        };
        let mut cursors = HashSet::new();
        for _ in 0..MAX_EXTRA_CONTEXT_PAGES {
            let Some(cursor) = contexts
                .page_info
                .as_ref()
                .filter(|info| info.has_next_page)
                .and_then(|info| info.end_cursor.as_deref())
            else {
                break;
            };
            if *requests_left == 0
                || graphql_budget_low(budget)
                || cursor.is_empty()
                || !cursors.insert(cursor.to_owned())
            {
                break;
            }
            *requests_left -= 1;
            let mut reply = match self
                .graphql(
                    token,
                    CHECK_CONTEXTS_QUERY,
                    &json!({ "id": id, "cursor": cursor }),
                )
                .await
            {
                Ok(reply) => reply,
                Err(error) if is_fatal(&error) => return Err(error),
                Err(GitHubError::Forbidden | GitHubError::Transport(_)) => {
                    *requests_left = 0;
                    break;
                }
                Err(_) => break,
            };
            merge_budget(budget, &reply.budget);
            if !reply.errors.is_empty() {
                break;
            }
            let Some(head) = reply
                .data
                .get_mut("node")
                .and_then(|n| serde_json::from_value::<Commit>(n.take()).ok())
            else {
                break;
            };
            if head.oid != commit.oid {
                break;
            }
            let Some(page) = head.status_check_rollup.and_then(|r| r.contexts) else {
                break;
            };
            let (Some(extra), Some(info)) = (page.nodes, page.page_info) else {
                break;
            };
            if page.total_count != Some(total) || extra.is_empty() {
                break;
            }
            nodes.extend(extra);
            contexts.page_info = Some(info);
        }
        Ok(())
    }

    async fn scan(
        &self,
        token: &str,
        request: ScanRequest<'_>,
        budget: &mut RateBudgetView,
    ) -> Result<Scan, GitHubError> {
        let stage = match (request.expected_repo_id.is_some(), request.since.is_some()) {
            (true, false) => "Maintainer · open",
            (true, true) => "Maintainer · history",
            (false, false) => "My PRs · open",
            (false, true) => "My PRs · history",
        };
        let full_name = request.expected_repo_id.map(|_| {
            format!(
                "{}/{}",
                request.variables["owner"].as_str().unwrap_or_default(),
                request.variables["name"].as_str().unwrap_or_default()
            )
        });
        let repo = full_name.as_deref();
        let issue = |report: &mut CoverageReport, reason: &str| {
            report.add(stage, repo, None, Some("pullRequests"), reason);
        };
        let mut scan = Scan {
            nodes: Vec::new(),
            report: CoverageReport::default(),
            total: None,
        };
        let mut cursor: Option<String> = None;
        let mut size = 0;
        let mut requests_left = if request.since.is_some() {
            MAX_CLOSED_CONTEXT_REQUESTS
        } else {
            usize::MAX
        };
        for page in 0..request.max_pages {
            if graphql_budget_low(budget) {
                issue(&mut scan.report, "GraphQL budget reserve reached.");
                break;
            }
            let mut variables = request.variables.clone();
            variables["states"] = json!(request.states);
            variables["cursor"] = json!(cursor);
            let mut reply = self
                .graphql_page(token, request.query, &mut variables, &mut size)
                .await?;
            merge_budget(budget, &reply.budget);
            reply.record_errors(&mut scan.report, stage, repo);

            let connection = scan.connection(&mut reply, &request)?;
            let mut reached_old = false;
            let Some(nodes) = connection.nodes else {
                issue(&mut scan.report, "Missing pull request list.");
                break;
            };
            for (index, node) in nodes.into_iter().enumerate() {
                let parsed = node.and_then(|n| serde_json::from_value::<PrNode>(n).ok());
                let Some(mut node) = parsed else {
                    issue(&mut scan.report, "Missing or unreadable pull request.");
                    continue;
                };
                if request.since.is_some_and(|since| node.updated_at < since) {
                    reached_old = true;
                } else {
                    self.expand_contexts(token, &mut node, budget, &mut requests_left)
                        .await?;
                    let errored = head_ref_has_error(&reply.errors, index);
                    let xref_errored = xref_timeline_has_error(&reply.errors);
                    scan.nodes.push((node, errored, xref_errored));
                }
            }
            let Some(info) = connection.page_info else {
                issue(&mut scan.report, "GitHub did not return page information.");
                break;
            };
            if reached_old || !info.has_next_page {
                break;
            }
            if info.end_cursor.is_none() || page + 1 == request.max_pages {
                issue(
                    &mut scan.report,
                    if info.end_cursor.is_none() {
                        "GitHub did not return the next page cursor."
                    } else {
                        "Reached the pull request page limit."
                    },
                );
                break;
            }
            cursor = info.end_cursor;
        }
        Ok(scan)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn fetch_repo_prs(
        &self,
        token: &str,
        owner: &str,
        name: &str,
        repo_id: &str,
        viewer_id: &str,
        closed_since: impl Into<Option<DateTime<Utc>>>,
        default_branch: Option<&str>,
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
        let mut budget = empty_budget();
        let open = self
            .scan(token, request(&["OPEN"], MAX_OPEN_PAGES, None), &mut budget)
            .await?;
        let closed = if let Some(since) = closed_since.into() {
            crate::sync::schedule::history(self.scan(
                token,
                request(&["CLOSED", "MERGED"], MAX_CLOSED_PAGES, Some(since)),
                &mut budget,
            ))
            .await?
        } else {
            Scan {
                nodes: Vec::new(),
                report: CoverageReport::default(),
                total: None,
            }
        };
        let open_complete = open.report.is_empty();
        let mut report = open.report;
        report.extend(closed.report);
        let full_name = format!("{owner}/{name}");
        let mut cross_refs = HashMap::new();
        let mut invisible = HashSet::new();
        let mut prs: Vec<SyncedPrInput> = open
            .nodes
            .into_iter()
            .chain(closed.nodes)
            .map(|(node, head_ref_errored, xref_errored)| {
                let mapped = map_pr(
                    node,
                    repo_id,
                    viewer_id,
                    true,
                    head_ref_errored,
                    xref_errored,
                );
                let stage = if mapped.pr.state == PrState::Open {
                    "Maintainer · open"
                } else {
                    "Maintainer · history"
                };
                mapped.record_incomplete(&mut report, stage, &full_name);
                if mapped.has_invisible_cross_ref {
                    invisible.insert(mapped.pr.id.clone());
                }
                cross_refs.insert(mapped.pr.id.clone(), mapped.cross_ref_pr_ids);
                mapped.pr
            })
            .collect();
        if let Some(branch) = default_branch {
            add_branch_dependencies(
                &mut prs,
                &full_name,
                branch,
                &cross_refs,
                &invisible,
                open_complete,
            );
            // Closed history may exceed its bound; only the open scan decides parent edges.
            if open_complete {
                for pr in &mut prs {
                    pr.replace_dependencies = true;
                }
            }
        } else {
            report.add(
                "Maintainer",
                Some(&full_name),
                None,
                Some("default_branch"),
                "Default branch is unavailable from repository discovery.",
            );
        }
        Ok(PrSyncResult {
            prs,
            complete: report.is_empty(),
            report,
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

    async fn compare_authored_counts(
        &self,
        token: &str,
        fetched: usize,
        expected: Option<i64>,
        report: &mut CoverageReport,
    ) -> Result<(), GitHubError> {
        if let Some(total) = expected
            && usize::try_from(total) != Ok(fetched)
        {
            report.add(
                "My PRs · open",
                None,
                None,
                Some("totalCount"),
                format!("GraphQL reported {total} open pull requests, but returned {fetched}."),
            );
        }
        match self.search_open_authored(token).await {
            Ok(search) => {
                if search.incomplete_results {
                    report.add(
                        "My PRs · open",
                        None,
                        None,
                        Some("search"),
                        "GitHub Search marked the results as incomplete.",
                    );
                }
                if usize::try_from(search.total_count) != Ok(fetched) {
                    report.add("My PRs · open",None,None,Some("search"),
                        format!("GitHub Search reported {} open pull requests, GraphQL returned {fetched}.",search.total_count));
                }
            }
            Err(error) if is_fatal(&error) => return Err(error),
            Err(error) => report.add(
                "My PRs · open",
                None,
                None,
                Some("search"),
                error.coverage_reason(),
            ),
        }

        Ok(())
    }

    pub async fn fetch_authored_prs(
        &self,
        token: &str,
        viewer_id: &str,
        closed_since: impl Into<Option<DateTime<Utc>>>,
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
        let mut budget = empty_budget();
        let open = self
            .scan(
                token,
                request(&["OPEN"], MAX_AUTHORED_OPEN_PAGES, None),
                &mut budget,
            )
            .await?;
        let closed = if let Some(since) = closed_since.into() {
            crate::sync::schedule::history(self.scan(
                token,
                request(&["CLOSED", "MERGED"], MAX_CLOSED_PAGES, Some(since)),
                &mut budget,
            ))
            .await?
        } else {
            Scan {
                nodes: Vec::new(),
                report: CoverageReport::default(),
                total: None,
            }
        };
        let mut report = open.report;
        report.extend(closed.report);
        self.compare_authored_counts(token, open.nodes.len(), open.total, &mut report)
            .await?;

        let mut items = Vec::new();
        for (node, head_ref_errored, xref_errored) in open.nodes.into_iter().chain(closed.nodes) {
            if node.author.as_ref().and_then(|a| a.id.as_deref()) != Some(viewer_id) {
                continue;
            }
            let Some(repo) = node.repository.as_ref().map(repo_input) else {
                report.add(
                    "My PRs",
                    None,
                    Some(node.number),
                    Some("repository"),
                    "Missing base repository.",
                );
                continue;
            };
            let mapped = map_pr(
                node,
                &repo.id,
                viewer_id,
                false,
                head_ref_errored,
                xref_errored,
            );
            let stage = if mapped.pr.state == PrState::Open {
                "My PRs · open"
            } else {
                "My PRs · history"
            };
            mapped.record_incomplete(&mut report, stage, &repo.full_name);
            items.push(ExternalPr {
                repo,
                pr: mapped.pr,
            });
        }
        Ok(AuthoredSyncResult {
            items,
            complete: report.is_empty(),
            report,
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
            report: CoverageReport::default(),
            complete: true,
            rate_budget: empty_budget(),
        };
        let mut requests_left = usize::MAX;
        for chunk in node_ids.chunks(NODE_CHUNK) {
            if graphql_budget_low(&result.rate_budget) {
                result.issue("GraphQL budget reserve reached.");
                break;
            }
            let mut reply = self
                .graphql(token, NODES_QUERY, &json!({ "ids": chunk }))
                .await?;
            merge_budget(&mut result.rate_budget, &reply.budget);
            reply.record_errors(&mut result.report, "Reconciliation", None);
            let xref_errored = xref_timeline_has_error(&reply.errors);
            let nodes = reply.data.get_mut("nodes").map(Value::take);
            let Some(Value::Array(nodes)) = nodes else {
                result.issue("GitHub did not return the requested nodes.");
                continue;
            };
            if nodes.len() != chunk.len() {
                result.issue("GitHub returned an unexpected number of nodes.");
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
                        result.issue("GitHub returned a null node without confirming removal.");
                    }
                    continue;
                }
                let Ok(mut node) = serde_json::from_value::<PrNode>(node) else {
                    result.issue("Unreadable pull request.");
                    continue;
                };
                if node.id != *id {
                    result.issue("GitHub returned a different node.");
                    continue;
                }
                let Some(repo) = node.repository.as_ref().map(repo_input) else {
                    result.issue("Missing base repository.");
                    continue;
                };
                self.expand_contexts(
                    token,
                    &mut node,
                    &mut result.rate_budget,
                    &mut requests_left,
                )
                .await?;
                let errored = head_ref_has_error(&reply.errors, index);
                let mapped = map_pr(node, &repo.id, viewer_id, false, errored, xref_errored);
                mapped.record_incomplete(&mut result.report, "Reconciliation", &repo.full_name);
                result.items.push(ExternalPr {
                    repo,
                    pr: mapped.pr,
                });
            }
        }
        result.complete = result.report.is_empty();
        Ok(result)
    }

    /// Sends one metadata request; `None` means the resource is not visible to this token.
    async fn artifact_get(
        &self,
        token: &str,
        url: Url,
        budget: &mut RateBudgetView,
    ) -> Result<Option<Response>, GitHubError> {
        let mut version = HeaderMap::new();
        version.insert(
            "x-github-api-version",
            HeaderValue::from_static(ARTIFACT_API_VERSION),
        );
        // `headers` replaces the version set by `authorized`; `header` would append to it.
        let response = self
            .authorized(self.http.get(url), token)?
            .headers(version)
            .send()
            .await?;
        let status = response.status();
        merge_budget(budget, &rest_budget(response.headers()));
        match check_status(status, response.headers()) {
            Err(GitHubError::Forbidden | GitHubError::NotFound) => return Ok(None),
            checked => checked?,
        }
        if status != StatusCode::OK {
            return Err(GitHubError::Status(status.as_u16()));
        }
        Ok(Some(response))
    }

    async fn read_artifact_pages(
        &self,
        token: &str,
        owner: &str,
        name: &str,
        number: i64,
        commit_oid: &str,
        budget: &mut RateBudgetView,
    ) -> Result<ArtifactPageOutcome, GitHubError> {
        let number = number.to_string();
        let mut url = endpoint(
            &self.config.api_base_url,
            &["repos", owner, name, "pulls", &number, "artifacts"],
        )?;
        url.query_pairs_mut().append_pair("commit_oid", commit_oid);
        let origin = url.origin();
        let mut next = Some(url);
        let mut artifacts = Vec::new();
        let mut complete = true;
        let mut pages = 0;
        let mut size = 0;
        while let Some(url) = next.take() {
            if pages >= MAX_ARTIFACT_PAGES {
                complete = false;
                break;
            }
            if budget
                .rest_remaining
                .is_some_and(|remaining| remaining < REST_BUDGET_RESERVE)
            {
                complete = false;
                break;
            }
            let request = with_page_size(&url, ARTIFACT_PAGE_SIZES[size]);
            let Some(response) = self.artifact_get(token, request, budget).await? else {
                return Ok(ArtifactPageOutcome::Unavailable);
            };
            let headers = response.headers().clone();
            let bytes = match read_bounded(response).await {
                Err(GitHubError::Oversized) if size + 1 < ARTIFACT_PAGE_SIZES.len() => {
                    size += 1;
                    next = Some(url);
                    continue;
                }
                body => body?,
            };
            pages += 1;
            complete &= !sso_partial(&headers);
            let page = parse_artifacts(&bytes);
            drop(bytes);
            artifacts.extend(page?);
            match next_link(&headers) {
                Ok(Some(link)) => match Url::parse(&link) {
                    Ok(link) if link.origin() == origin => next = Some(link),
                    Ok(_) => return Err(GitHubError::ForeignLink),
                    Err(_) => complete = false,
                },
                Ok(None) => {}
                Err(()) => complete = false,
            }
        }
        Ok(ArtifactPageOutcome::Loaded {
            artifacts,
            complete,
        })
    }

    /// `None` means the pull request is not visible to this token.
    async fn fetch_pr_head(
        &self,
        token: &str,
        owner: &str,
        name: &str,
        number: i64,
        budget: &mut RateBudgetView,
    ) -> Result<Option<RestPull>, GitHubError> {
        let number = number.to_string();
        let url = endpoint(
            &self.config.api_base_url,
            &["repos", owner, name, "pulls", &number],
        )?;
        let Some(response) = self.artifact_get(token, url, budget).await? else {
            return Ok(None);
        };
        let bytes = read_bounded(response).await?;
        let pull = parse_json::<RestPull>(&bytes);
        drop(bytes);
        Ok(Some(pull?))
    }

    /// Reads artifact metadata (never bodies) for the head and for all commits.
    ///
    /// `budget` keeps the latest observed REST limits even when an error is returned.
    #[allow(clippy::too_many_arguments)]
    pub async fn fetch_pr_artifacts(
        &self,
        token: &str,
        owner: &str,
        name: &str,
        number: i64,
        expected_head_sha: &str,
        expected_pr_id: &str,
        budget: &mut RateBudgetView,
    ) -> Result<PrArtifactsFetch, GitHubError> {
        let mut merged: BTreeMap<(String, String), SyncedArtifactVersionInput> = BTreeMap::new();
        let mut complete = true;
        // The head query runs first, so its copy of a version wins.
        for commit_oid in [expected_head_sha, "all"] {
            let outcome = self
                .read_artifact_pages(token, owner, name, number, commit_oid, budget)
                .await?;
            let ArtifactPageOutcome::Loaded {
                artifacts,
                complete: query_complete,
            } = outcome
            else {
                return Ok(PrArtifactsFetch::Unavailable {
                    rate_budget: budget.clone(),
                });
            };
            complete &= query_complete;
            for meta in artifacts {
                let Some((mut version, metadata_complete)) = artifact_input(meta) else {
                    complete = false;
                    continue;
                };
                complete &= metadata_complete;
                let mut key = (version.artifact_id.clone(), version.version_id.clone());
                // One identity on two commits means that distinct versions collided. Both are
                // kept: the later one gets a commit-qualified version id, also its storage key.
                if merged
                    .get(&key)
                    .is_some_and(|known| known.commit_oid != version.commit_oid)
                {
                    complete = false;
                    let oid = version.commit_oid.as_deref().unwrap_or("none");
                    version.version_id = format!("{}@{oid}", version.version_id);
                    key.1.clone_from(&version.version_id);
                }
                merged.entry(key).or_insert(version);
            }
        }
        let pull = self
            .fetch_pr_head(token, owner, name, number, budget)
            .await?;
        let rate_budget = budget.clone();
        Ok(match pull {
            None => PrArtifactsFetch::Unavailable { rate_budget },
            // The repository name and number may now belong to a different pull request.
            Some(pull) if pull.node_id.as_deref() != Some(expected_pr_id) => {
                PrArtifactsFetch::Unavailable { rate_budget }
            }
            Some(pull) if pull.head.sha != expected_head_sha => {
                PrArtifactsFetch::HeadChanged { rate_budget }
            }
            Some(_) => PrArtifactsFetch::Loaded {
                versions: merged.into_values().collect(),
                complete,
                rate_budget,
            },
        })
    }
}
