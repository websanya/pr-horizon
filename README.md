# PR Horizon

Personal, self-hosted GitHub pull request dashboard for maintainers and contributors.

Every pull request, in perspective.

It keeps two queues apart, pull requests in repositories you are responsible for and pull requests you sent yourself. GitHub stays the source of truth.

## Status

P0 is complete. The repository stays private for now. The license is MIT.

P0 is a demo and contract stage. It does not sync your live queues into the dashboard yet.

## What works now

- A single Rust/Axum binary with an embedded Nuxt 4.7.1 PWA, built with Legato UI 1.7.0 and ECharts 6.1
- SQLite storage in WAL mode
- Synthetic data through `--demo` and `--demo-scale 5000`
- Benchmarks on 5000 PRs across 100 repositories, with a measured p95 of 49.3 ms from the `bench` subcommand and 56.7 ms inside the `perf_prs_5000` test
- A read-only `spike-github` contract probe, verified against live GitHub, where authored PR reconciliation matched 87 == 87
- A fail-closed check on non-loopback bind addresses
- CI, SecOps, Docker, release and deploy scaffolding on Debian 13

## Limits

PR Horizon is read-only. It does not approve, comment, merge, close or rerun anything, and it is not a replacement for GitHub review.

Live sync and local session authentication ship in P1. PR Artifacts support arrives in P2 and covers metadata only. Artifact bodies are never rendered or stored.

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
