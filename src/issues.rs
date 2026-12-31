//! Issue domain types shared by the API handlers and the storage layer.

use anyhow::{Result, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::storage::DiscoveredRepoInput;

pub const STATE_OPEN: &str = "open";
pub const STATE_CLOSED: &str = "closed";
pub const STATE_ALL: &str = "all";

pub const QUERY_VIEWS: [&str; 2] = ["maintainer", "mine"];
pub const QUERY_STATES: [&str; 3] = [STATE_OPEN, STATE_CLOSED, STATE_ALL];
pub const QUERY_BUCKETS: [&str; 7] = [
    "attention",
    "unread",
    "assigned",
    "unassigned",
    "stale",
    "pinned",
    "snoozed",
];
pub const ISSUE_ACTIONS: [&str; 6] = ["seen", "pin", "unpin", "day", "week", "unsnooze"];

pub const MAX_ISSUE_PAGE_LIMIT: usize = 200;
pub const STALE_AFTER_DAYS: i64 = 14;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct IssueComment {
    pub id: String,
    pub author: Option<String>,
    pub text: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct IssueRecord {
    pub id: String,
    pub number: i64,
    pub title: String,
    pub state: String,
    pub reason: Option<String>,
    pub author: Option<String>,
    pub authored: bool,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
    pub milestone: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub closed_at: Option<DateTime<Utc>>,
    pub comments_count: i64,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub comments: Vec<IssueComment>,
    pub locked: bool,
}

impl IssueRecord {
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.state == STATE_OPEN
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(!self.id.is_empty(), "issue id must not be empty");
        ensure!(self.number >= 1, "issue number must be positive");
        ensure!(
            self.state == STATE_OPEN || self.state == STATE_CLOSED,
            "issue state must be 'open' or 'closed'"
        );
        ensure!(
            self.created_at <= self.updated_at,
            "issue created_at must not be after updated_at"
        );
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct IssueInput {
    pub repo: DiscoveredRepoInput,
    pub issue: IssueRecord,
}

impl IssueInput {
    pub fn validate(&self) -> Result<()> {
        ensure!(!self.repo.id.is_empty(), "repo id must not be empty");
        ensure!(
            !self.repo.full_name.is_empty(),
            "repo full_name must not be empty"
        );
        self.issue.validate()
    }
}

#[derive(Serialize, Clone, Debug, sqlx::FromRow)]
pub struct IssuePull {
    pub id: String,
    pub repo: String,
    pub number: i64,
    pub title: String,
    pub state: String,
    pub view: String,
}

/// Flattened [`IssueRecord`] plus per-account projection state.
#[derive(Serialize, Clone, Debug)]
#[allow(clippy::struct_excessive_bools)] // Independent flags in the API response.
pub struct IssueItem {
    #[serde(flatten)]
    pub issue: IssueRecord,
    pub repo_id: String,
    pub repo_full_name: String,
    pub maintainer: bool,
    pub version: i64,
    pub unread: bool,
    pub pinned: bool,
    pub snoozed_until: Option<DateTime<Utc>>,
    pub stale: bool,
    pub assigned: bool,
    pub needs_attention: bool,
    pub linked_prs: Vec<IssuePull>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct IssueCounts {
    pub open: usize,
    pub closed: usize,
    pub attention: usize,
    pub assigned: usize,
    pub unassigned: usize,
    pub stale: usize,
    pub unread: usize,
    pub pinned: usize,
    pub snoozed: usize,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueQuery {
    pub view: Option<String>,
    pub state: Option<String>,
    pub q: Option<String>,
    pub repo: Option<String>,
    pub bucket: Option<String>,
    pub label: Option<String>,
    pub limit: Option<usize>,
    pub cursor: Option<usize>,
}

impl IssueQuery {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.q.as_deref().is_none_or(|s| s.len() <= 512),
            "query is too long"
        );
        if let Some(view) = self.view.as_deref() {
            ensure!(QUERY_VIEWS.contains(&view), "unknown view '{view}'");
        }
        if let Some(state) = self.state.as_deref() {
            ensure!(QUERY_STATES.contains(&state), "unknown state '{state}'");
        }
        if let Some(bucket) = self.bucket.as_deref() {
            ensure!(QUERY_BUCKETS.contains(&bucket), "unknown bucket '{bucket}'");
        }
        if let Some(limit) = self.limit {
            ensure!(
                (1..=MAX_ISSUE_PAGE_LIMIT).contains(&limit),
                "limit must be between 1 and {MAX_ISSUE_PAGE_LIMIT}"
            );
        }
        Ok(())
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct IssuePage {
    pub complete: bool,
    pub items: Vec<IssueItem>,
    pub next_cursor: Option<usize>,
    pub total: usize,
    pub repos: Vec<String>,
    pub labels: Vec<String>,
    pub counts: IssueCounts,
    pub maintainer_open: usize,
    pub mine_open: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct IssueAction {
    pub version: i64,
    pub action: String,
}

impl IssueAction {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.version > 0, "version must be positive");
        ensure!(
            ISSUE_ACTIONS.contains(&self.action.as_str()),
            "unknown action '{}'",
            self.action
        );
        Ok(())
    }
}
