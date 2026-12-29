ALTER TABLE accounts ADD COLUMN issues_complete INTEGER NOT NULL DEFAULT 0
    CHECK (issues_complete IN (0, 1));
UPDATE accounts SET coverage_complete = 0 WHERE last_sync_at IS NOT NULL;

CREATE TABLE issues (
    account_id   TEXT NOT NULL,
    repo_id      TEXT NOT NULL,
    id           TEXT NOT NULL,
    number       INTEGER NOT NULL,
    state        TEXT NOT NULL CHECK (state IN ('open', 'closed')),
    authored     INTEGER NOT NULL DEFAULT 0 CHECK (authored IN (0, 1)),
    core_json    TEXT NOT NULL,
    detail_json  TEXT NOT NULL,
    version      INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
    unread       INTEGER NOT NULL DEFAULT 1 CHECK (unread IN (0, 1)),
    hidden       INTEGER NOT NULL DEFAULT 0 CHECK (hidden IN (0, 1)),
    pinned       INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
    snoozed_until TEXT,
    updated_at   TEXT NOT NULL,
    PRIMARY KEY (account_id, id),
    UNIQUE (account_id, repo_id, number),
    FOREIGN KEY (account_id, repo_id) REFERENCES repositories (account_id, id) ON DELETE CASCADE
);

CREATE INDEX idx_issues_account_state ON issues (account_id, state, updated_at);
CREATE INDEX idx_issues_repo ON issues (account_id, repo_id);

CREATE VIEW scoped_issues AS
SELECT i.*, s.included AS maintainer, r.full_name, a.login
FROM issues i
JOIN visible_repo_scope s ON s.account_id = i.account_id AND s.repo_id = i.repo_id
JOIN repositories r ON r.account_id = i.account_id AND r.id = i.repo_id
JOIN accounts a ON a.id = i.account_id
WHERE s.included OR (s.allow_authored AND i.authored);

CREATE VIEW visible_issues AS
SELECT * FROM scoped_issues WHERE hidden = 0;
