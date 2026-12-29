ALTER TABLE repo_scopes ADD COLUMN automatic_override INTEGER CHECK (automatic_override IN (0, 1));

-- Inaccessible rows stay on disk until the next complete discovery.
CREATE VIEW visible_repo_scope AS
SELECT r.account_id, r.id AS repo_id, COALESCE(s.included, 0) AS included,
       (a.repository_mode = 'automatic' OR s.included = 1) AS allow_authored
FROM repositories r
JOIN accounts a ON a.id = r.account_id
LEFT JOIN repo_scopes s ON s.account_id = r.account_id AND s.repo_id = r.id
WHERE a.repository_mode <> 'pending' AND r.missing_discovery_count = 0
  AND (a.repository_mode = 'automatic' OR s.included = 1);
