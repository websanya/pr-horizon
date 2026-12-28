//! PR Horizon: a read-only dashboard for GitHub pull requests.

#![forbid(unsafe_code)]

pub mod assets;
pub mod auth;
pub mod demo;
pub mod domain;
pub mod github;
pub mod github_spike;
pub mod http_api;
mod manifest;
pub mod storage;
pub mod sync;
pub mod telemetry;
pub mod triage;
