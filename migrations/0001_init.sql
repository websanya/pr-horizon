-- WAL, synchronous=NORMAL and foreign_keys=ON are set per connection in storage::init_pool
-- (journal_mode cannot be changed inside a migration transaction).
-- Every data table is keyed by account_id and every foreign key includes it,
-- so a row can never reference another account's data.

CREATE TABLE accounts (
    id              TEXT PRIMARY KEY NOT NULL,
    github_node_id  TEXT NOT NULL,
    login           TEXT NOT NULL,
    name            TEXT,
    avatar_url      TEXT,
    auth_mode       TEXT NOT NULL DEFAULT 'demo',
    credential_ref  TEXT,
    config_json     TEXT NOT NULL DEFAULT '{}',
    coverage_complete INTEGER NOT NULL DEFAULT 0,
    last_sync_at    TEXT,
    created_at      TEXT NOT NULL
);

CREATE TABLE sessions (
    account_id  TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    id          TEXT NOT NULL,
    token_hash  TEXT NOT NULL UNIQUE,
    csrf_hash   TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    expires_at  TEXT NOT NULL,
    PRIMARY KEY (account_id, id)
);

CREATE TABLE repositories (
    account_id      TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    id              TEXT NOT NULL,
    owner           TEXT NOT NULL,
    name            TEXT NOT NULL,
    full_name       TEXT NOT NULL,
    owner_type      TEXT NOT NULL,
    visibility      TEXT NOT NULL,
    is_archived     INTEGER NOT NULL DEFAULT 0,
    is_fork         INTEGER NOT NULL DEFAULT 0,
    permission      TEXT NOT NULL DEFAULT 'unknown',
    last_auth_check TEXT NOT NULL,
    PRIMARY KEY (account_id, id),
    UNIQUE (account_id, full_name)
);

CREATE TABLE repo_scopes (
    account_id          TEXT NOT NULL,
    repo_id             TEXT NOT NULL,
    included            INTEGER NOT NULL,
    reason              TEXT NOT NULL,
    manual_override     INTEGER,
    write_opt_in        INTEGER NOT NULL DEFAULT 0,
    permission_evidence TEXT NOT NULL,
    checked_at          TEXT NOT NULL,
    PRIMARY KEY (account_id, repo_id),
    FOREIGN KEY (account_id, repo_id) REFERENCES repositories(account_id, id) ON DELETE CASCADE
);

CREATE TABLE pull_requests (
    account_id               TEXT NOT NULL,
    id                       TEXT NOT NULL,
    base_repo_id             TEXT NOT NULL,
    number                   INTEGER NOT NULL,
    author_id                TEXT NOT NULL,
    author_login             TEXT NOT NULL,
    author_is_bot            INTEGER NOT NULL DEFAULT 0,
    title                    TEXT NOT NULL,
    state                    TEXT NOT NULL CHECK (state IN ('open','closed','merged')),
    is_draft                 INTEGER NOT NULL DEFAULT 0,
    head_repo_full_name      TEXT,
    head_ref                 TEXT NOT NULL,
    head_sha                 TEXT,
    head_ref_deleted         INTEGER NOT NULL DEFAULT 0,
    base_ref                 TEXT NOT NULL,
    base_sha                 TEXT,
    mergeable                TEXT NOT NULL DEFAULT 'unknown',
    in_merge_queue           INTEGER NOT NULL DEFAULT 0,
    review_decision          TEXT,
    checks_observable        INTEGER NOT NULL DEFAULT 0,
    additions                INTEGER NOT NULL DEFAULT 0,
    deletions                INTEGER NOT NULL DEFAULT 0,
    changed_files            INTEGER NOT NULL DEFAULT 0,
    commits                  INTEGER NOT NULL DEFAULT 0,
    labels_json              TEXT NOT NULL DEFAULT '[]',
    created_at               TEXT NOT NULL,
    updated_at               TEXT NOT NULL,
    ready_at                 TEXT,
    closed_at                TEXT,
    merged_at                TEXT,
    last_human_activity_at   TEXT,
    last_activity_at         TEXT,
    last_meaningful_event_at TEXT,
    version                  INTEGER NOT NULL DEFAULT 1,
    artifact_coverage_complete INTEGER NOT NULL DEFAULT 0,
    artifact_checked_at      TEXT,
    synced_at                TEXT NOT NULL,
    PRIMARY KEY (account_id, id),
    UNIQUE (account_id, base_repo_id, number),
    FOREIGN KEY (account_id, base_repo_id) REFERENCES repositories(account_id, id) ON DELETE CASCADE
);
CREATE INDEX idx_pr_state_updated ON pull_requests(account_id, state, updated_at DESC);
CREATE INDEX idx_pr_repo_state_updated ON pull_requests(base_repo_id, state, updated_at DESC);

CREATE TABLE pr_roles (
    account_id TEXT NOT NULL,
    pr_id      TEXT NOT NULL,
    role       TEXT NOT NULL CHECK (role IN ('maintainer','authored')),
    PRIMARY KEY (account_id, pr_id, role),
    FOREIGN KEY (account_id, pr_id) REFERENCES pull_requests(account_id, id) ON DELETE CASCADE
);
CREATE INDEX idx_roles_role ON pr_roles(account_id, role, pr_id);

CREATE TABLE pr_reviews (
    account_id      TEXT NOT NULL,
    id              TEXT NOT NULL,
    pr_id           TEXT NOT NULL,
    reviewer_login  TEXT NOT NULL,
    reviewer_is_bot INTEGER NOT NULL DEFAULT 0,
    state           TEXT NOT NULL,
    commit_sha      TEXT,
    body_excerpt    TEXT,
    submitted_at    TEXT NOT NULL,
    PRIMARY KEY (account_id, id),
    FOREIGN KEY (account_id, pr_id) REFERENCES pull_requests(account_id, id) ON DELETE CASCADE
);
CREATE INDEX idx_reviews_pr ON pr_reviews(account_id, pr_id, submitted_at DESC);

CREATE TABLE review_threads (
    account_id  TEXT NOT NULL,
    id          TEXT NOT NULL,
    pr_id       TEXT NOT NULL,
    path        TEXT,
    line        INTEGER,
    is_resolved INTEGER NOT NULL,
    is_outdated INTEGER NOT NULL,
    updated_at  TEXT NOT NULL,
    PRIMARY KEY (account_id, id),
    UNIQUE (account_id, pr_id, id),
    FOREIGN KEY (account_id, pr_id) REFERENCES pull_requests(account_id, id) ON DELETE CASCADE
);
CREATE INDEX idx_threads_pr ON review_threads(account_id, pr_id);

CREATE TABLE comments (
    account_id    TEXT NOT NULL,
    id            TEXT NOT NULL,
    pr_id         TEXT NOT NULL,
    thread_id     TEXT,
    kind          TEXT NOT NULL,
    author_login  TEXT NOT NULL,
    author_is_bot INTEGER NOT NULL DEFAULT 0,
    body_excerpt  TEXT,
    created_at    TEXT NOT NULL,
    PRIMARY KEY (account_id, id),
    FOREIGN KEY (account_id, pr_id) REFERENCES pull_requests(account_id, id) ON DELETE CASCADE,
    FOREIGN KEY (account_id, pr_id, thread_id)
        REFERENCES review_threads(account_id, pr_id, id) ON DELETE CASCADE
);
CREATE INDEX idx_comments_pr ON comments(account_id, pr_id, created_at DESC);
CREATE INDEX idx_comments_thread ON comments(account_id, thread_id);

CREATE TABLE check_runs (
    account_id   TEXT NOT NULL,
    id           TEXT NOT NULL,
    pr_id        TEXT NOT NULL,
    head_sha     TEXT NOT NULL,
    name         TEXT NOT NULL,
    provider     TEXT NOT NULL,
    status       TEXT NOT NULL,
    conclusion   TEXT,
    is_required  INTEGER,
    attempt      INTEGER NOT NULL DEFAULT 1,
    details_url  TEXT,
    started_at   TEXT,
    completed_at TEXT,
    PRIMARY KEY (account_id, id),
    FOREIGN KEY (account_id, pr_id) REFERENCES pull_requests(account_id, id) ON DELETE CASCADE
);
CREATE INDEX idx_checks_head ON check_runs(account_id, pr_id, head_sha);

-- Metadata only. There is intentionally no body column.
CREATE TABLE pr_artifact_versions (
    account_id    TEXT NOT NULL,
    pr_id         TEXT NOT NULL,
    artifact_id   TEXT NOT NULL,
    version_id    TEXT NOT NULL,
    number        INTEGER NOT NULL,
    name          TEXT NOT NULL,
    artifact_type TEXT NOT NULL,
    commit_oid    TEXT,
    actor_login   TEXT,
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL,
    fetched_at    TEXT NOT NULL,
    PRIMARY KEY (account_id, pr_id, artifact_id, version_id),
    FOREIGN KEY (account_id, pr_id) REFERENCES pull_requests(account_id, id) ON DELETE CASCADE
);
CREATE INDEX idx_artifacts_pr ON pr_artifact_versions(account_id, pr_id, artifact_id);

CREATE TABLE issue_refs (
    account_id   TEXT NOT NULL,
    id           TEXT NOT NULL,
    pr_id        TEXT NOT NULL,
    issue_repo   TEXT NOT NULL,
    issue_number INTEGER NOT NULL,
    title        TEXT,
    state        TEXT,
    link_kind    TEXT NOT NULL,
    url          TEXT NOT NULL,
    visible      INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (account_id, id),
    FOREIGN KEY (account_id, pr_id) REFERENCES pull_requests(account_id, id) ON DELETE CASCADE
);
CREATE INDEX idx_issues_pr ON issue_refs(account_id, pr_id);

CREATE TABLE dependency_edges (
    account_id   TEXT NOT NULL,
    id           TEXT NOT NULL,
    pr_id        TEXT NOT NULL,
    parent_pr_id TEXT,
    parent_label TEXT NOT NULL,
    kind         TEXT NOT NULL,
    evidence     TEXT NOT NULL,
    PRIMARY KEY (account_id, id),
    FOREIGN KEY (account_id, pr_id) REFERENCES pull_requests(account_id, id) ON DELETE CASCADE,
    FOREIGN KEY (account_id, parent_pr_id) REFERENCES pull_requests(account_id, id) ON DELETE CASCADE
);
CREATE INDEX idx_deps_pr ON dependency_edges(account_id, pr_id);
CREATE INDEX idx_deps_parent ON dependency_edges(account_id, parent_pr_id);

CREATE TABLE pr_events (
    account_id   TEXT NOT NULL,
    id           TEXT NOT NULL,
    pr_id        TEXT NOT NULL,
    event_type   TEXT NOT NULL,
    actor_login  TEXT,
    actor_is_bot INTEGER NOT NULL DEFAULT 0,
    summary      TEXT NOT NULL,
    url          TEXT,
    source_at    TEXT NOT NULL,
    observed_at  TEXT NOT NULL,
    PRIMARY KEY (account_id, id),
    FOREIGN KEY (account_id, pr_id) REFERENCES pull_requests(account_id, id) ON DELETE CASCADE
);
CREATE INDEX idx_events_pr ON pr_events(account_id, pr_id, source_at DESC);

-- A row with pr_id IS NULL holds account-wide saved views.
CREATE TABLE local_preferences (
    account_id         TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    pr_id              TEXT,
    seen_version       INTEGER,
    seen_at            TEXT,
    pinned             INTEGER NOT NULL DEFAULT 0,
    snoozed_until      TEXT,
    snoozed_at_version INTEGER,
    saved_views_json   TEXT,
    UNIQUE (account_id, pr_id),
    FOREIGN KEY (account_id, pr_id) REFERENCES pull_requests(account_id, id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX idx_prefs_views ON local_preferences(account_id) WHERE pr_id IS NULL;

CREATE TABLE sync_cursors (
    account_id        TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    scope             TEXT NOT NULL,
    cursor            TEXT,
    last_success_at   TEXT,
    coverage_complete INTEGER NOT NULL DEFAULT 0,
    error             TEXT,
    PRIMARY KEY (account_id, scope)
);

CREATE TABLE webhook_deliveries (
    account_id   TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    delivery_id  TEXT NOT NULL,
    event        TEXT NOT NULL,
    received_at  TEXT NOT NULL,
    processed_at TEXT,
    PRIMARY KEY (account_id, delivery_id)
);
