//! PR Horizon: a read-only dashboard for GitHub pull requests and issues.

#![forbid(unsafe_code)]

pub mod assets;
pub mod auth;
pub mod ci_timings;
pub mod demo;
pub mod domain;
pub mod github;
pub mod github_spike;
pub mod http_api;
pub mod issues;
mod manifest;
pub mod query;
pub mod storage;
pub mod sync;
pub mod telemetry;
pub mod triage;
