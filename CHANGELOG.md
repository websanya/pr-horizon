# Changelog

All notable changes to this project are documented in this file. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project intends to follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

There is no public release yet. The entries below describe the P0 and P1 stages.

### Added

- Synthetic `--demo` mode backed by SQLite in WAL mode (#1)
- Single page application and installable PWA built with Nuxt 4.7.1 and Legato UI 1.7.0 (#1)
- HTTP API written in Rust with Axum (#1)
- `spike-github`, a read-only probe of the GitHub API contracts (#1)
- Benchmark with a dataset of 5,000 pull requests (#1)
- Pipeline for CI, security checks, Docker images, releases, and deployment (#1)
- Local session authentication with Argon2id password verification, `__Host-` cookie enforcement on exposed addresses, and constant-time `X-CSRF-Token` checks (#5)
- `ChaCha20Poly1305` encrypted credential storage keyed by `PR_HORIZON_MASTER_KEY`, plus `hash-password` and `generate-master-key` CLI subcommands (#5)
- GitHub App OAuth (PKCE) and fine-grained PAT onboarding UI, `PR_HORIZON_GITHUB_TOKEN` bootstrap, and account status dialog with two-step disconnect and data purge (#5)
- Read-only live sync for `Maintainer` and `My PRs` with `ETag` caching, GraphQL budget reserve, node reconciliation, `X-GitHub-SSO` partial-result handling, per-collection discussion updates, and two-pass removal of revoked private repositories (#5)
- `GET/PATCH /api/v1/preferences`, live `POST /api/v1/sync`, and fail-closed `PR_HORIZON_PUBLIC_ORIGIN` validation for reverse-proxy deployments (#5)
