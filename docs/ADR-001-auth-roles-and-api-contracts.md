# ADR-001. Authentication, roles, and API contracts

## Status

Proposed on 26 December 2026. It applies to P1. API behavior described here must be confirmed with `spike-github` before it is treated as supported.

## Context

PR Horizon is a self-hosted, single-user dashboard. It shows pull requests and issues in maintained repositories and work opened by the signed-in user. It only reads from GitHub. It may hold private repository metadata, so authentication, scope discovery, and data handling need fixed rules.

## Decision

### Authentication modes

P1 supports two modes. All GitHub calls are made by the backend, and no GitHub token is ever stored in or sent to the browser.

#### GitHub App user access token

This is the preferred mode. The user authorizes a GitHub App through the OAuth web flow with PKCE and a CSRF `state` value. The backend receives an expiring user access token and a refresh token.

Each instance can register its own private app through the GitHub App Manifest flow. A local session, a configured public origin and the external master key are required. The server binds the registration and callback to separate, single-use states for that session and connection generation. An existing app or user connection blocks registration. A complete environment configuration takes precedence over a stored registration.

The dashboard opens GitHub access verification in a separate tab before issuing the single-use manifest request. The manifest omits webhook settings because synchronization uses polling. It requests the following read-only permissions.

- Metadata
- Pull requests
- Issues
- Checks
- Commit statuses
- Actions

The sync reads `default_branch` from the REST repository list and scopes the saved value to the account and repository ID. A missing branch keeps the graph incomplete. The app does not request Contents permission.

Tokens are encrypted at rest with `PR_HORIZON_MASTER_KEY`, which is supplied from outside SQLite. The browser receives only a session cookie marked `HttpOnly`, `Secure`, and `SameSite=Lax`. State-changing local requests require CSRF protection.

Access is limited by the App installation, the App permissions, and the user's own permissions. The interface must show what is covered.

#### Fine-grained personal access token

This is the fast-start mode. It has limitations that the interface must state.

- A token is limited to one resource owner.
- Repositories where the user is an outside collaborator may be inaccessible.
- Organization policy may require approval or block the token.
- Some endpoints, including the Checks API, may not accept this token type. CI state that cannot be read is reported as unknown.
- Step timings need the Actions read permission. Without it they are reported as unavailable.

### Startup invariant

The server fails closed. If the bind address is anything other than `127.0.0.1` or `::1`, startup is refused unless a local UI password hash and session authentication are configured. This also applies to containers that bind to `0.0.0.0`.

### Scope discovery

New connections begin in `pending`. The worker fetches the viewer and repository metadata only. The timer, local sign-in and manual refresh respect this state. Discovery does not set `last_sync_at`.

The client reads `repository_mode` and `selection_generation` from authenticated status and lists candidates with `GET /api/v1/scopes`. When editing a selection, the client also reads all saved IDs from `GET /api/v1/scopes/select`. It submits `generation`, `mode` and `repo_ids` to `POST /api/v1/scopes/select`. A stale generation or an active sync returns 409. Saving the selection advances the generation and queues a sync.

- `selected` requires a nonempty list. New IDs must belong to accessible repositories. A previously selected ID remains valid if access lapses, even after the local repository data is removed. Omitting that ID from the next selection drops it. Repository scans derive both roles from each PR or issue. The worker skips global author queries and search. Saving a new list hides work outside the selection. Local history and preferences survive the change.
- `automatic` requires an empty request list. Returning to this mode restores automatic overrides and keeps the last manual selection. Migration 5 assigns this mode to existing connections.

Migration 6 stores the automatic override separately. The visibility rule rejects pending connections and repositories missing from a complete discovery. Mode changes invalidate ETags and outstanding sync writes. A second consecutive complete miss removes the repository and its local data. External public and internal placeholders with authored work are exempt.

#### Issue tracking

Migration 7 stores issues and local triage by account, with a cascading repository foreign key. The server separates discussion text from list data. Issue synchronization follows pull request synchronization and shares the GraphQL reserve. The viewer query runs only in automatic mode and checks author IDs. Repository queries verify repository IDs. If a previously open issue disappears from a scan, reconciliation checks its node. An ambiguous response preserves the snapshot and marks the scan incomplete.

- `GET /api/v1/issues` accepts `view`, `state`, `bucket`, `repo`, `label`, `q`, `limit` and `cursor`. The response includes role totals, filter counts, the next offset and a completeness flag.
- `GET /api/v1/issues/{id}` adds the description and recent comments. Out-of-scope issues return 404.
- `PATCH /api/v1/issues/{id}` accepts `version` and a local action of `seen`, `pin`, `unpin`, `day`, `week` or `unsnooze`. A stale version returns 409. This endpoint never writes to GitHub.

#### CI queue wait and step timings

Migration `0009` adds `ci_workflow_runs`, `ci_workflow_jobs` and `pr_ci_fetch_state`. `GET /api/v1/prs/{id}/checks` returns `ci_details`, and the dashboard requests it only while the Checks tab is open. Collection is read-only. The `runner_name` and `runner_group_name` fields are dropped before storage.

- Each queue wait carries its basis: the queued timestamp, job creation, run start or first observation. Only the queued timestamp is exact. A wait that cannot be established is null and is never shown as zero.
- Workflow execution time is the union of job intervals, so parallel jobs count once. Total wall-clock time is reported separately.
- The baseline uses successful comparable runs from the last 30 days and needs at least three samples. Failed, cancelled and skipped runs are counted apart. A job is longer than usual when it exceeds both 1.5 times the median and the median plus 60 seconds.
- Results are separated into `current_head`, `prior_attempt`, `merge_queue` and `older_commit`. Results from one revision are never carried over to another.
- The fetch state is `fresh`, `stale`, `partial`, `unavailable` or `unknown`. A stale snapshot shows when it was last fetched. Degraded states keep check runs visible and never imply success.

#### Maintainer view

The view contains open pull requests whose base repository is in scope. Each repository records one reason for inclusion:

- `owned`
- `admin`
- `maintain`
- `write_opt_in`
- `manual`

`TRIAGE` and `READ` roles are excluded by default. A manual include or exclude rule takes priority over automatic discovery, but an include rule applies only when access has been verified. Unknown permissions are never promoted to a higher role.

When access to a private repository is confirmed as revoked, its records and derived data are purged. The repository must not appear with a count of 0 pull requests. A temporary API error is not proof of revocation.

#### My PRs view

A pull request belongs here when its author ID matches `viewer.id`. Assignment, review requests, and mentions do not count.

Results are cross-checked with `is:pr author:@me`. Search returns at most 1,000 results per query and may set `incomplete_results`, so history is split into smaller windows. An unfinished scan is reported as partial coverage.

#### Pull requests with both roles

A pull request that matches both views is stored once, keyed by its node ID. It carries two role labels. Combined counters count it once.

### PR Artifacts contract

PR Artifacts is a GitHub public preview, so the adapter is read-only and behind a feature flag that can be disabled without affecting the main synchronization. Requests use REST `apiVersion=2026-03-10`.

- `?commit_oid=<head>` asks for artifacts relevant to the current head. The response may include an unbound version, so each returned `commit_oid` is compared with the head.
- `?commit_oid=all` removes the commit filter and returns the newest retained version of each artifact. It is not the full version history.

The results are merged by artifact ID. A response that arrives after the head has changed is discarded.

| State | Meaning |
|---|---|
| `current` | The artifact is bound to the current head SHA |
| `stale` | The artifact is bound to a different SHA |
| `unbound` | The artifact has no commit binding |
| `unknown` | Head, access, or metadata cannot be established, or the data is out of date |
| `empty` | A complete and successful query found no artifacts |

A `404`, a permission error, or a partial response does not produce `empty`. The `current` state shows a commit binding only. It does not show that the content is correct or that checks passed.

The artifact body is dropped immediately during deserialization, and the response size has a strict byte limit. The body is never rendered, stored, logged, cached, or exported.

### Security and observability boundaries

- The browser holds no GitHub token.
- The Service Worker caches static assets only. It never caches API, authentication, event stream, or private responses. Private responses are sent with `Cache-Control: no-store`.
- The Content Security Policy allows inline scripts only through their `sha256` hashes.
- Metrics have low cardinality and carry no repository, user, or pull request labels.
- Logs contain no tokens, keys, or private content.

## Consequences

- The GitHub App mode needs more setup but gives narrow permissions and revocable, expiring credentials.
- The fine-grained token mode starts faster but may give partial coverage, which must be visible.
- Losing the master key makes stored tokens unreadable, and the user must authorize again.
- Remote access requires local authentication and HTTPS.
- A preview API change can disable artifact status while the rest of the dashboard keeps working.
