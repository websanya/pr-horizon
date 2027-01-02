# Changelog

All notable changes to this project are documented in this file. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project intends to follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Read-only support for native GitHub pull request stacks via `GET /repos/{owner}/{name}/stacks` (API version `2026-03-10`, migration `0010_native_stacks.sql`), including `ETag`/`304` caching, REST budget reserve reporting, terminal `merged` handling when live PR state lags, first-stack-wins ordering, hidden layer masking for `pr_id` and `head_ref`, non-blocking closed stacks, preserved external blockers on `trunk_ref`, synthetic `--demo` stack data and layer display in `DependencyGraph.vue` (#38, closes #37, @websanya).

### Fixed

- `SafeMarkdown` now expands leading tabs to 4-column tab stops for nested lists, ignores unbalanced parentheses inside verified quoted link titles without swallowing valid links inside or after malformed `](...)` sequences, and opens outer `<em>` first for triple-star runs like `***bold** tail*` while keeping `***both***` as `<strong><em>both</em></strong>` and preserving linear-time bounds (#39, @websanya).

## [0.8.4] - 2027-01-02

### Added

- Read-only `pr-horizon query` subcommand with `status`, `prs`, `pr`, `issues`, `issue`, `scopes` and `analytics`, plus the `--demo`, `--demo-scale`, `--database-url`, `--account-id` and `--pretty` flags. A file database is opened read-only with `query_only=ON`, with no migrations, network requests or access to secrets and sessions (#34, @websanya).
- Structured Markdown rendering now supports inline formatting inside link labels (without nested anchors), optional quoted link titles, nested `*em **bold***` and `**bold *em***` closing runs, and indented sublists inside active lists while keeping linear-time bounds (#36, @websanya).

### Changed

- Pull request and issue list endpoints (`PrQueryParams`, `IssueQuery`) now reject unknown query parameters (#34, @websanya).
- Addressed CodeQL findings in `src/auth.rs` and `tests/api_and_triage.rs` (#34, #35, @websanya).
- Overrode transitive `glob` to `^15.0.20` in `web/package.json` (`GHSA-ph72-6qx5-m2gq`, `GHSA-w4g8-mp59-hhc3`) (#34, @websanya).

### Fixed

- Triage scopes check run attempts to each GitHub Actions workflow run, and the compact check loader includes `details_url` (#34, @websanya).
- `ci_authorize` checks `connection_generation` for cancellation. In-flight requests are keyed by generation, pull request ID and HEAD SHA while preserving `force_refresh`, and the maximum backoff is scoped to the generation (#34, @websanya).
- The merge `ETag` key includes `base_ref`, and the validator is skipped for truncated or partial results (#34, @websanya).
- Uncached and unfinished HEAD runs are processed before cached terminal runs (#34, @websanya).
- A changed check set fingerprint invalidates the 300 second `Fresh` TTL, and a `304` for jobs updates metadata (#34, @websanya).
- Added a completion check for baselines and an in-flight reservation with cooldown after each attempt (30 seconds on timeout, cleared on cancellation) (#34, @websanya).
- Errors other than `403` reset `consecutive_forbidden`, and `RunningGuard` wakes pending work (#34, @websanya).
- Markdown truncation keeps UTF-16 surrogate pairs intact, and later blocks still render after the 200 list item limit (#34, @websanya).
- Inbox shows its empty state only when `loadedKey` matches `currentKey`, clears action errors on tab switch and fetch, and lets the active Filter collapse (#34, @websanya).
- The Checks tab keeps a pending forced refresh and, on dirty data with an error, places current Check runs above stale Actions workflows (#34, @websanya).

## [0.8.3] - 2026-12-30

### Added

- Issue descriptions, issue comments, pull request review summaries, review thread comments and loose pull request comments now render Markdown headings, fenced code blocks, lists, task items, blockquotes, inline formatting and validated external links without `v-html` or raw HTML sinks. Remote Markdown images render as explicit links or plain text instead of loading external images automatically (#33, @websanya).
- Synthetic `--demo` screenshots in `docs/assets/` with light and dark `<picture>` previews in `README.md` (#33, @websanya).

### Fixed

- Defined `--prh-border-control` on the legacy `legato` and `legato-dark` themes so fallback controls keep high-clarity borders before theme migration runs (#33, @websanya).

### Changed

- Updated `web/nuxt.config.ts` from `pwa.workbox` to `pwa.generateSW` while keeping the existing service worker navigation denylist (#33, @websanya).

## [0.8.2] - 2026-12-30

### Fixed

- The mobile More menu closes without pulling focus back when Refresh, Scopes, Commands or Account is chosen, and it closes on Escape and when the kind or view changes (#32, @websanya).
- Pull request rows and the detail drawer say `1 file`, `1 commit` and `1 open thread` in singular and keep plural forms for larger counts (#32, @websanya).
- Filter bars fit at 744px and 320px viewports, and the Issues and Pull requests search placeholders are shorter (#32, @websanya).

## [0.8.1] - 2026-12-30

This release adds no migration. Upgrading from 0.7.x still runs migration 9, so back up SQLite first.

### Changed

- Raised contrast in both Horizon themes. `horizon-cloud` uses a `#F7F8F7` canvas, a `#FFFFFF` surface and a `#0A5D63` active fill, while `horizon-night` uses a `#0A171E` canvas, a `#162C37` surface and a `#82D4D7` accent. Borders now have two tiers. Table rows and dialogs use the lighter tier, while interactive controls, dependency graph nodes and scrollbars use the stronger `--prh-border-control` (#31, @websanya).
- Restored role hue and icon separation between `Maintainer` (`--prh-incoming`) and `My PRs` / `My Issues` (`--prh-outgoing`), elevated the card containers in `Inbox` and `Issues`, and compacted the mobile `Inbox` header so it stays above the fold (#31, @websanya).
- Removed opacity that dimmed text across the dashboard, corrected text color in drawers and dialogs, and replaced undefined font and border tokens. Added `prefers-contrast: more` and `forced-colors: active` media rules for users who request stronger contrast (#31, @websanya).
- Redrew the brand assets as vector files (`HorizonMark`, standalone app and maskable icons, and daylight and night hero and clear-state illustrations, `horizon-cloud.svg`, `horizon-night.svg`, `horizon-cloud-clear.svg`, `horizon-night-clear.svg`). The PNG icons for the PWA are generated from them (#31, @websanya).

## [0.8.0] - 2026-12-30

Back up SQLite before upgrading. Migration 9 adds CI workflow, job and fetch-state tables for GitHub Actions timings. Restore the matching backup before running an older binary.

Existing GitHub App installations need the `Actions: Read` permission approved on GitHub to populate workflow queue wait and step timings.

### Added

- Unified Inbox landing view merging unread or recent pull requests and issues with repository filtering, text search, inline mark-read actions, keyboard navigation (`j`, `k`, `m`), and deterministic local initials badges instead of remote avatar images (#30, @websanya).
- Legato UI `horizon-cloud` and `horizon-night` themes inspired by warm off-white and aqua tones, with a three-state Appearance selector (`Light`, `Dark`, `System`) in Account settings and an instant theme toggle in the header (#30, @websanya).
- Responsive mobile bottom navigation (`Inbox`, `Pull requests`, `Issues`) with safe-area inset padding (#30, @websanya).
- GitHub Actions queue wait, execution wall time (interval union across parallel jobs), step timings, 30-day median baselines, and separate sections for prior attempts, merge queue runs and older commits in the lazy `Checks` tab (#29, closes #17, @websanya).

### Changed

- Updated UI display branding, PWA manifest title and icons to `Horizon`. Existing repository slug, binary name, environment variables (`PR_HORIZON_*`), cookies and GitHub App identifiers remain unchanged (#30, @websanya).
- Direct links and shortcuts with `?view=`, `?bucket=`, `?blocker=`, `?state=`, `?snoozed=`, `?pr=`, `?issue=`, or `?kind=pulls|issues` continue opening their target `Pull requests` or `Issues` views directly (#30, @websanya).
- The empty Inbox state shows `You're all caught up` only when unread is empty, coverage is complete, no sync is active, and issues loaded cleanly. Partial coverage reports `No unread updates in the available data` (#30, @websanya).

## [0.7.2] - 2026-12-29

### Changed

- Open dashboards now pick up new builds automatically after a pause in activity. The update preserves filters, hidden columns, scroll position and keyboard focus in pull request and issue queues. If you have an older version open, refresh the tab to load v0.7.2 and enable automatic updates (#24).

## [0.7.1] - 2026-12-29

### Changed

- The active queue uses the maintainer or author color. Saved filters now sit under Views in both queues (#22).
- The pull request table fits the space below the filters. Phone cards scroll with the page (#22).
- Keyboard navigation moves focus to the selected pull request or issue. Refreshing the same issue queue restores the loaded pages and active issue (#22).
- Account settings show the last sync cost and whether it included closed history. The demo omits live quota details (#22).

## [0.7.0] - 2026-12-29

Back up SQLite before upgrading. Migration 8 stores the sync schedule for each local account. Restore the backup before running an older binary.

- Choose an automatic or fixed interval in the account menu. Automatic mode adjusts the wait to the remaining GraphQL budget.
- Refresh open pull requests and issues on every pass and read closed history less often. Manual syncs still include history.
- See when the next sync starts, how many GraphQL points the last pass used and when each queue last updated.

## [0.6.0] - 2026-12-29

Back up SQLite before upgrading. Migrations 6 and 7 store scope settings and issues. Restore that backup before you run an older binary. A fine-grained PAT needs the Issues read permission.

- Change coverage modes in Scopes without reconnecting GitHub or losing local triage.
- Track open and closed issues in Maintainer and My Issues.
- Fit the pull request table to laptop screens and collapse mobile filters.

## [0.5.0] - 2026-12-29

Back up SQLite before upgrading. Migration 5 stores the repository mode. Restore the matching backup if you roll back to an older binary.

### Added

- Choose repositories before the first PR sync. The selection applies to both queues and can be changed in Scopes. Existing connections keep automatic coverage.

### Fixed

- Verify GitHub access before sending the app manifest so an authentication challenge cannot discard the initial form submission.
- Omit unused webhook settings so GitHub accepts registrations from loopback addresses.

## [0.4.0] - 2026-12-28

Back up SQLite before upgrading. To roll back to an older binary, restore the matching pre-upgrade backup as well.

### Added

- Register a private GitHub App from the dashboard without copying OAuth credentials into environment variables (#15)
- Recover from a changed origin or an unreadable registration without deleting the app on GitHub (#15)

### Fixed

- Read the default branch from the REST repository list so private repositories can sync without granting access to repository contents (#15)
- Keep previous PR dependencies and report partial coverage when GitHub omits the default branch (#15)

## [0.3.0] - 2026-12-28

### Added

- Expand `Partial coverage` on the dashboard to see where the last GitHub sync fell short, with the repository, PR number and field when available (#14)

## [0.2.3] - 2026-12-28

### Fixed

- PR Horizon now fetches checks beyond the first 30 on a commit, so failures on later pages appear in the dashboard (#13)
- An interrupted sync keeps previously fetched checks for the same commit and marks coverage as partial (#13)
- Sync now reads up to 20 pages of closed and merged pull requests updated in the last 30 days, up from five (#13)

## [0.2.2] - 2026-12-27

### Fixed

- Legato UI tags now render bundled Lucide icons as inline SVGs (#10)
- GitHub label tags in the pull request table now show a tag icon and use the compact density (#10)

## [0.2.1] - 2026-12-27

### Fixed

- Signing in starts the first sync if GitHub is already connected and no sync has finished yet (#8)
- The dashboard shows progress and loads pull requests even if it misses the first sync notification (#8)
- Blocker counts and filters now match the active queue and exclude snoozed pull requests. The overall total includes snoozed pull requests and counts each pull request once across both queues (#8)
- Deployments support restricted backup commands and can roll back to releases that stored the image tag and digest in the release pointer (#8)

## [0.2.0] - 2026-12-26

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
- Read-only PR Artifacts metadata adapter (API version `2026-03-10`) that discards `body` during deserialization, keeps HEAD-bound and newer stale versions side by side, checks `node_id` and `head.sha`, steps down `per_page` on oversized pages, and can be disabled with `PR_HORIZON_ARTIFACTS_ENABLED=false` (#6)
- Extended `timelineItems` queries with separate `readyTimeline` and `xrefTimeline` aliases, `head_ref_deleted` detection on an explicit null `headRef`, and a stacked pull request dependency graph in `DependencyGraph.vue` (#6)
- `merge_latency` statistics over merged pull requests only, `30d/90d/365d` analytics windows, and click-to-filter drilldown from the heatmap and table (#6)

### Changed

- Made `compose.prod.yml` a live configuration bound to `127.0.0.1:8787`, and updated `deploy.yml` to validate `VPS_PORT`, `VPS_HOST`, and `VPS_USER`, run with `main() </dev/null`, and roll back atomically through `.last_good_release` (#6)
- Changed the `osv-scanner.toml` waiver field from `ignoreUntil` to `effectiveUntil` (`2027-03-31`) (#6)
