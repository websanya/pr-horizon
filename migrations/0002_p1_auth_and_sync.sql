ALTER TABLE accounts ADD COLUMN connection_generation INTEGER NOT NULL DEFAULT 0;
ALTER TABLE accounts ADD COLUMN auth_generation TEXT;
ALTER TABLE accounts ADD COLUMN bootstrap_suppressed INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN auth_generation TEXT;
ALTER TABLE repositories ADD COLUMN missing_discovery_count INTEGER NOT NULL DEFAULT 0;

CREATE TABLE encrypted_credentials (
    account_id         TEXT PRIMARY KEY NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    auth_mode          TEXT NOT NULL CHECK (auth_mode IN ('github_app','pat')),
    nonce_b64          TEXT NOT NULL,
    ciphertext_b64     TEXT NOT NULL,
    access_expires_at  TEXT,
    refresh_expires_at TEXT,
    updated_at         TEXT NOT NULL,
    generation         INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE http_etags (
    account_id   TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    resource_key TEXT NOT NULL,
    etag         TEXT NOT NULL,
    checked_at   TEXT NOT NULL,
    PRIMARY KEY (account_id, resource_key)
);

CREATE TABLE rate_budgets (
    account_id        TEXT PRIMARY KEY NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    rest_remaining    INTEGER,
    rest_limit        INTEGER,
    rest_reset_at     TEXT,
    graphql_remaining INTEGER,
    graphql_limit     INTEGER,
    graphql_cost_last INTEGER,
    graphql_reset_at  TEXT,
    backoff_until     TEXT,
    updated_at        TEXT NOT NULL
);
