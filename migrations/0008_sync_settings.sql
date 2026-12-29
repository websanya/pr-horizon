ALTER TABLE accounts ADD COLUMN sync_mode TEXT NOT NULL DEFAULT 'automatic'
    CHECK (sync_mode IN ('automatic', 'fixed'));
ALTER TABLE accounts ADD COLUMN sync_interval_seconds INTEGER
    CHECK (sync_interval_seconds IS NULL OR sync_interval_seconds BETWEEN 60 AND 86400);
