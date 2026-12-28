# PR Horizon

Personal, self-hosted GitHub pull request dashboard for maintainers and contributors.

Every pull request, in perspective.

It keeps two queues apart, pull requests in repositories you are responsible for and pull requests you sent yourself. GitHub stays the source of truth.

## Status

P0, P1, and P2 are complete (`v0.3.0`). The license is MIT.

## What works now

- A single Rust/Axum binary with an embedded Nuxt 4.7.1 PWA, built with Legato UI 1.7.0 and ECharts 6.1
- SQLite storage in WAL mode
- Synthetic data through `--demo` and `--demo-scale 5000`
- Benchmarks on 5000 PRs across 100 repositories, with a measured p95 of 49.3 ms from the `bench` subcommand and 56.7 ms inside the `perf_prs_5000` test
- A read-only `spike-github` contract probe, verified against live GitHub, where authored PR reconciliation matched 87 == 87
- Local session authentication with Argon2id password verification and CSRF checks
- Encrypted storage for GitHub credentials, keyed by `PR_HORIZON_MASTER_KEY`
- GitHub onboarding through App OAuth with PKCE or a fine-grained PAT
- Automatic first sync when you connect GitHub or sign in with a connected account that has never synced
- Live read-only sync for the `Maintainer` and `My PRs` queues, with `ETag` caching and a GraphQL budget reserve
- If a sync stops before it can read every page, the dashboard shows `Partial coverage` and keeps previously fetched checks for the same commit
- Expand `Partial coverage` after signing in to see which stage, repository, PR or field GitHub could not return. The server keeps up to 32 grouped entries in memory until the next sync, reconnection or restart. Repositories invisible to the connection can go undetected.
- Metadata-only PR Artifacts sync on API version `2026-03-10`, with `body` discarded during parsing and a `PR_HORIZON_ARTIFACTS_ENABLED` switch
- An extended pull request timeline with `head_ref_deleted` detection
- A dependency graph for stacked pull requests
- Merge-latency analytics with `30d/90d/365d` windows and a blocker chart that filters the active queue and excludes snoozed pull requests
- `hash-password` and `generate-master-key` subcommands
- A preferences API at `/api/v1/preferences`
- Fail-closed checks on non-loopback bind addresses and on `PR_HORIZON_PUBLIC_ORIGIN` for reverse-proxy deployments
- CI, SecOps, Docker, release and deploy scaffolding on Debian 13

## Limits

PR Horizon is read-only. It does not approve, comment, merge, close or rerun anything, and it is not a replacement for GitHub review.

It does not terminate TLS. For non-loopback deployments, run an external reverse proxy and set `PR_HORIZON_PUBLIC_ORIGIN` to the `https://` origin.

PR Artifacts support reads metadata only, including whether each version is current relative to HEAD. Artifact bodies are never rendered or stored. If the preview API is unavailable (`404` or `403`), the artifact state is reported as `unknown` and the main pull request sync does not fail.

## Build and run

Build the web app first, because the binary embeds it.

```sh
npm --prefix web ci
npm --prefix web run build
cargo build --release
```

Start the demo.

```sh
cargo run --release -- --demo
```

Start it with the larger dataset.

```sh
cargo run --release -- --demo-scale 5000
```

Start live mode. First create a master key and a password hash. Generate the key once and keep it outside the database and its backups.

```sh
cargo run --release -- generate-master-key
cargo run --release -- hash-password
```

Run the next commands one line at a time. Each `read` waits silently for you to paste a value, which keeps it out of shell history.

```sh
read -rs PR_HORIZON_MASTER_KEY
read -rs PR_HORIZON_LOCAL_PASSWORD_HASH
export PR_HORIZON_MASTER_KEY PR_HORIZON_LOCAL_PASSWORD_HASH
cargo run --release -- serve
```

Connect GitHub from the onboarding screen, or set `PR_HORIZON_GITHUB_TOKEN` before the first start.

Prepare and check the container setup.

```sh
make secrets
make compose-check
docker compose build
```

## Checks

```sh
npm --prefix web run typecheck
npm --prefix web test
npm --prefix web run build
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets --locked
make bench-5k
./target/release/pr-horizon bench --prs 5000 --repos 100 --iterations 100
```

## Documentation

- [Specification](docs/SPEC.md)
- [Research on alternatives, APIs and stack](docs/RESEARCH.md)
- [Brand and interface structure](docs/BRAND.md)
- [ADR-001 on authentication, roles and API contracts](docs/ADR-001-auth-roles-and-api-contracts.md)
- [Security policy](SECURITY.md)
- [Changelog](CHANGELOG.md)
