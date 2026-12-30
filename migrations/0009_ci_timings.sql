CREATE TABLE ci_workflow_runs (
    account_id     TEXT NOT NULL,
    repo_id        TEXT NOT NULL,
    run_id         INTEGER NOT NULL,
    attempt        INTEGER NOT NULL,
    workflow_id    INTEGER,
    workflow_name  TEXT NOT NULL,
    head_sha       TEXT NOT NULL,
    head_branch    TEXT,
    event          TEXT NOT NULL,
    status         TEXT NOT NULL,
    conclusion     TEXT,
    html_url       TEXT,
    created_at     TEXT,
    run_started_at TEXT,
    updated_at     TEXT,
    jobs_complete  INTEGER NOT NULL DEFAULT 0 CHECK (jobs_complete IN (0, 1)),
    fetched_at     TEXT NOT NULL,
    PRIMARY KEY (account_id, repo_id, run_id, attempt),
    FOREIGN KEY (account_id, repo_id) REFERENCES repositories(account_id, id) ON DELETE CASCADE
);
CREATE INDEX idx_ci_runs_repo_sha ON ci_workflow_runs(account_id, repo_id, head_sha);
CREATE INDEX idx_ci_runs_baseline ON ci_workflow_runs(account_id, repo_id, workflow_id, status, event);
CREATE INDEX idx_ci_runs_merge_group ON ci_workflow_runs(account_id, repo_id, event, head_branch);

CREATE TABLE ci_workflow_jobs (
    account_id        TEXT NOT NULL,
    repo_id           TEXT NOT NULL,
    run_id            INTEGER NOT NULL,
    attempt           INTEGER NOT NULL,
    job_id            INTEGER NOT NULL,
    workflow_id       INTEGER,
    event             TEXT NOT NULL,
    name              TEXT NOT NULL,
    status            TEXT NOT NULL,
    conclusion        TEXT,
    runner_profile    TEXT NOT NULL DEFAULT '',
    html_url          TEXT,
    created_at        TEXT,
    queued_at         TEXT,
    first_observed_at TEXT NOT NULL,
    started_at        TEXT,
    completed_at      TEXT,
    steps_json        TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY (account_id, repo_id, run_id, attempt, job_id),
    FOREIGN KEY (account_id, repo_id, run_id, attempt)
        REFERENCES ci_workflow_runs(account_id, repo_id, run_id, attempt) ON DELETE CASCADE
);
CREATE INDEX idx_ci_jobs_baseline
    ON ci_workflow_jobs(account_id, repo_id, workflow_id, name, event, conclusion, completed_at);

CREATE TABLE pr_ci_fetch_state (
    account_id        TEXT NOT NULL,
    pr_id             TEXT NOT NULL,
    head_sha          TEXT,
    state             TEXT NOT NULL,
    reason            TEXT,
    last_fetched_at   TEXT,
    last_attempted_at TEXT,
    PRIMARY KEY (account_id, pr_id),
    FOREIGN KEY (account_id, pr_id) REFERENCES pull_requests(account_id, id) ON DELETE CASCADE
);
