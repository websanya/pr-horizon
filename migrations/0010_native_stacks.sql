-- Native stacked pull requests (read-only), GitHub REST Stacks API.
CREATE TABLE pr_stacks (
    account_id   TEXT NOT NULL,
    id           TEXT NOT NULL,
    repo_id      TEXT NOT NULL,
    stack_number INTEGER NOT NULL,
    trunk_ref    TEXT NOT NULL,
    is_open      INTEGER NOT NULL DEFAULT 1 CHECK (is_open IN (0, 1)),
    incomplete   INTEGER NOT NULL DEFAULT 0 CHECK (incomplete IN (0, 1)),
    synced_at    TEXT NOT NULL,
    PRIMARY KEY (account_id, id),
    FOREIGN KEY (account_id, repo_id) REFERENCES repositories(account_id, id) ON DELETE CASCADE
);
CREATE INDEX idx_pr_stacks_repo ON pr_stacks(account_id, repo_id);

-- No foreign key on pr_id: older, closed or out-of-scope pull requests stay recorded.
CREATE TABLE pr_stack_entries (
    account_id TEXT NOT NULL,
    stack_id   TEXT NOT NULL,
    position   INTEGER NOT NULL,
    pr_number  INTEGER NOT NULL,
    pr_id      TEXT,
    state      TEXT NOT NULL,
    draft      INTEGER NOT NULL DEFAULT 0 CHECK (draft IN (0, 1)),
    head_ref   TEXT,
    head_sha   TEXT,
    PRIMARY KEY (account_id, stack_id, position),
    FOREIGN KEY (account_id, stack_id) REFERENCES pr_stacks(account_id, id) ON DELETE CASCADE
);
CREATE INDEX idx_pr_stack_entries_pr ON pr_stack_entries(account_id, pr_id);
CREATE INDEX idx_pr_stack_entries_number ON pr_stack_entries(account_id, pr_number);
