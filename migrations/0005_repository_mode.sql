ALTER TABLE accounts ADD COLUMN repository_mode TEXT NOT NULL DEFAULT 'automatic'
    CHECK (repository_mode IN ('pending', 'selected', 'automatic'));

CREATE TABLE selected_repositories (
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    repo_id TEXT NOT NULL,
    PRIMARY KEY (account_id, repo_id)
);
