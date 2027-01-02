# PR Horizon

[![CI](https://github.com/websanya/pr-horizon/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/websanya/pr-horizon/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/websanya/pr-horizon)](https://github.com/websanya/pr-horizon/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-green)](LICENSE)

PR Horizon is a self-hosted dashboard for GitHub pull requests and issues. Use Maintainer to follow work in repositories you manage. My PRs and My Issues show the work you opened. Pins, read status and snoozes stay local.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/horizon-inbox-dark.webp">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/horizon-inbox-light.webp">
  <img alt="Horizon Inbox view in synthetic demo mode" src="docs/assets/horizon-inbox-light.webp" width="1024" height="576">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/horizon-pulls-dark.webp">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/horizon-pulls-light.webp">
  <img alt="Horizon Pull requests queue in synthetic demo mode" src="docs/assets/horizon-pulls-light.webp" width="1024" height="576">
</picture>

## Status

Version `v0.8.4` adds a read-only `pr-horizon query` subcommand for inspecting local SQLite data, hardens CI refresh, triage and `Inbox` state handling, and expands the structured Markdown renderer to cover formatted link labels, optional link titles, nested asterisk emphasis and indented sublists. It keeps the contrast themes, vector brand icons, unified `Inbox` and `Horizon` display name from `v0.8.3`. The `pr-horizon` package name, the binary name and the `PR_HORIZON_*` identifiers stay unchanged. The license is MIT.

## What works now

- A unified `Inbox` landing view merges unread and recent pull requests and issues with repository filtering, text search, mark-read actions and local initials badges. A bottom navigation bar covers phones. The `horizon-cloud` and `horizon-night` themes provide `Light`, `Dark` and `System` appearance modes
- Issue descriptions, issue comments and pull request review and discussion excerpts render as structured Markdown through Vue virtual nodes, with no raw HTML sinks or automatic remote image loads
- A single Rust/Axum binary with an embedded Nuxt 4.7.1 PWA, built with Legato UI 1.7.0 and ECharts 6.1
- SQLite storage in WAL mode
- Synthetic data through `--demo` and `--demo-scale 5000`
- Benchmarks on 5000 PRs across 100 repositories, with a measured p95 of 49.3 ms from the `bench` subcommand and 56.7 ms inside the `perf_prs_5000` test
- A read-only `spike-github` contract probe, verified against live GitHub, where authored PR reconciliation matched 87 == 87
- Local session authentication with Argon2id password verification and CSRF checks
- Encrypted storage for GitHub credentials, keyed by `PR_HORIZON_MASTER_KEY`
- Private GitHub App registration from the dashboard, OAuth with PKCE and optional fine-grained PAT login
- Repository selection before the first sync and mode switching in Scopes
- Live read-only sync for the `Maintainer`, `My PRs`, and `My Issues` queues, with `ETag` caching on supported REST requests and a GraphQL budget reserve
- If a sync stops before it can read every page, the dashboard shows `Partial coverage` and keeps previously fetched checks for the same commit
- Expand `Partial coverage` after signing in to see which stage, repository, PR or field GitHub could not return. The server keeps up to 32 grouped entries in memory until the next sync, reconnection or restart. Repositories invisible to the connection can go undetected.
- GitHub Actions queue wait, execution time and step timings in the Checks tab
- Metadata-only PR Artifacts sync on API version `2026-03-10`, with `body` discarded during parsing and a `PR_HORIZON_ARTIFACTS_ENABLED` switch
- An extended pull request timeline with `head_ref_deleted` detection
- A dependency graph for stacked pull requests
- Merge-latency analytics with `30d/90d/365d` windows and a blocker chart that filters the active queue and excludes snoozed pull requests
- `hash-password` and `generate-master-key` subcommands
- A read-only `query` subcommand for local data, with `status`, `prs`, `pr`, `issues`, `issue`, `scopes` and `analytics`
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

Query local data from the terminal.

```sh
cargo run --release -- query --demo --pretty status
```

The `query` subcommand accepts `--demo`, `--demo-scale`, `--database-url`, `--account-id` (placed before the subcommand) and `--pretty` (accepted anywhere). It opens a file database read-only with `query_only=ON`, runs no migrations, makes no network requests and reads no secrets or sessions. In WAL mode SQLite still needs existing `-wal`/`-shm` files or permission to create them.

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

## Connect a private GitHub App

Set `PR_HORIZON_PUBLIC_ORIGIN` to the origin you use to open the dashboard. Use HTTPS behind a reverse proxy. Keep the master key and local password hash configured. For a new installation, leave the three `PR_HORIZON_GITHUB_APP_*` settings and the bootstrap token empty.

1. Sign in locally and choose **Set up GitHub App**.
2. Choose **Verify access on GitHub**. Complete any sign-in challenge in the new tab. Leave the manual registration form blank and return to PR Horizon.
3. Choose **Continue with manifest**. Review the [app registration](https://docs.github.com/en/apps/sharing-github-apps/registering-a-github-app-from-a-manifest) on GitHub and create the private app. It requests read access to metadata, pull requests, issues, checks, commit statuses and Actions.
4. Install the app on GitHub. Return to the dashboard and choose **Connect GitHub App** to authorize your account.
5. Choose the repositories to monitor in PR Horizon and save the selection. The first sync starts automatically.

PR Horizon uses polling and omits the webhook configuration. If GitHub asks you to sign in again and shows an empty form, return to **Set up GitHub App** and repeat the verification step before continuing.

The server encrypts the OAuth client configuration in SQLite. Keep the original master key when restoring a backup. Disconnecting GitHub removes the user connection and keeps the app registration for reuse. To use an existing app, set all three OAuth settings together. They take precedence over a saved registration. Disconnect and reconnect when switching app identities so the refresh token belongs to the new client.

If the origin changes or the master key is unavailable, restore the original settings first. To replace a deleted app, disconnect GitHub and forget the saved registration on the connection screen. This removes only the local configuration. Manage the app itself on GitHub.

The dashboard reads the default branch from the REST repository list. If the branch is unknown, the dependency graph keeps the last known links and the coverage report identifies the affected repository.

## Choose repositories

New connections discover repository names, permissions and default branches before importing any pull requests or issues. The list can include public repositories outside your GitHub App installation. The same selection step applies to a personal access token.

- With **Select repositories**, all queues show only the repositories you choose. New repositories stay out until you add them.
- With **Use automatic coverage**, Maintainer follows your ownership and permission rules. My PRs and My Issues can include contributions to other repositories.

To switch from automatic coverage, open **Scopes**, click **Choose repositories**, then save the list. To return, open **Scopes** and choose **Use automatic coverage**. PR Horizon remembers the last list and your automatic overrides. Changing modes hides out-of-scope work and keeps its history, pins and snoozes. You stay connected to GitHub.

If a repository disappears from a complete discovery, its data becomes unavailable. Two consecutive complete misses remove its local data. In automatic mode, PR Horizon keeps entries for external public and internal repositories where you opened a pull request or issue, even if they only appear in the author search. Disconnecting GitHub clears local GitHub data and keeps the app registration.

## Navigate the queues

Use **Views** to save filters for pull requests or issues. Press `j` or `k` to move between rows, `Enter` to open the focused row and `Escape` to close the details.

If your open tab runs a version older than `v0.7.2`, refresh it once to enable automatic updates. The dashboard checks for a new build when it reconnects, when you return to the tab and once a minute while the tab is visible. After a deployment, it waits for a pause in activity with no open dialogs or pending edits, then reloads the page automatically.

The URL keeps your filters. PR Horizon fetches the previously loaded pages again, up to 5,000 rows, and returns to the same pull request or issue. If that row has left the queue, the dashboard uses the previous scroll position. Keyboard navigation resumes from the focused row.

## Read CI timings

Open a pull request and choose **Checks**. Actions details are requested only when this tab is open, and **Refresh timings** asks for them again.

Each job shows queue wait separately from execution time, with a note on how the wait was measured. Approximate values are labelled, and a missing timestamp appears as unavailable. Workflow execution time counts overlapping parallel jobs once. Total wall-clock time is shown next to it.

A job is compared with the median of comparable successful runs from the last 30 days once at least three exist. Failed, cancelled and skipped runs are counted separately. Earlier attempts, merge queue runs and older commits are kept apart from the current HEAD.

PR Horizon drops `runner_name` and `runner_group_name` before storage. If GitHub denies access, rate limits the request or returns part of the data, the tab says so and keeps the check runs visible.

The timings need `Actions: Read`. An app registered before this permission was added must be updated in its GitHub settings, and the installation owner has to approve the change. A fine-grained token needs the same permission.

This feature adds SQLite migration `0009`. Back up the database before upgrading.

## Track issues

Choose **Issues** and switch between **Maintainer** and **My Issues**. Search by title, repository, number, author, label or assignee. **Analytics** shows counts for the active queue.

Open an issue to read its description and recent comments, see the milestone and assignees, or follow the GitHub link. A new update marks the issue unread and wakes it from snooze. An open issue becomes stale after 14 days without an update.

The sync reads up to 20 pages per state and queue and stores up to 30 recent comments per issue. A truncated queue or missing data triggers **Partial coverage**. The GitHub App manifest already requests read access to Issues. If you use a fine-grained token, include that permission.

## Schedule syncs

Open **Account** to change the schedule. On a phone, choose **More** first. Automatic mode uses your interval as a minimum. It waits longer if the measured cost and remaining GitHub GraphQL budget call for it. Fixed mode uses the interval you choose. Both modes respect pauses requested by GitHub.

Set an interval between one minute and one day. The initial value comes from `PR_HORIZON_SYNC_INTERVAL_SECS` and defaults to five minutes. Saving in the dashboard overrides that value for the local account. The same settings are available through `GET` and `PATCH` at `/api/v1/sync/settings`.

Each pass refreshes open pull requests and issues and checks entries that disappear from the open lists. The first scheduled pass after an hour also reads closed history. Startup, manual syncs and changes to the repository selection include history. If a full pass fails or returns partial data, the next pass retries history.

The dashboard shows the next sync, the GraphQL cost of the last pass and how much of that cost went to history. Pull requests, issues and history each have their own last successful update time. These diagnostics reset on restart. The schedule stays in SQLite.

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

---

[Support PR Horizon on Boosty](https://boosty.to/websanya)

## Documentation

- [Specification](docs/SPEC.md)
- [Research on alternatives, APIs and stack](docs/RESEARCH.md)
- [Brand and interface structure](docs/BRAND.md)
- [ADR-001 on authentication, roles and API contracts](docs/ADR-001-auth-roles-and-api-contracts.md)
- [Security policy](SECURITY.md)
- [Changelog](CHANGELOG.md)
