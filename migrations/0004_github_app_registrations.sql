CREATE TABLE github_app_registrations (
    account_id     TEXT PRIMARY KEY NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    nonce_b64      TEXT NOT NULL,
    ciphertext_b64 TEXT NOT NULL
);
