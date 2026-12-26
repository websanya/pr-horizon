#!/usr/bin/env bash
set -euo pipefail
umask 077

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
backup_script="$root/deploy/backup-sqlite.sh"
work=$(mktemp -d)
writer_pid=""

cleanup() {
  if [[ -n $writer_pid ]]; then
    kill "$writer_pid" 2>/dev/null || true
  fi
  rm -rf -- "$work"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$*" >&2
  exit 1
}

query() {
  sqlite3 -bail "$1" "$2"
}

mkdir -p "$work/source" "$work/backups" "$work/restore"
db="$work/source/pr-horizon.db"

# Keep a writer connection open so committed rows live only in the WAL and an
# uncommitted transaction is in flight while the backup runs.
mkfifo "$work/fifo"
sqlite3 -bail "$db" <"$work/fifo" >"$work/writer.log" 2>&1 &
writer_pid=$!
exec 3>"$work/fifo"
cat >&3 <<SQL
PRAGMA journal_mode=WAL;
PRAGMA wal_autocheckpoint=0;
PRAGMA foreign_keys=ON;
CREATE TABLE repositories (id INTEGER PRIMARY KEY, full_name TEXT NOT NULL UNIQUE);
CREATE TABLE pull_requests (
  id INTEGER PRIMARY KEY,
  repo_id INTEGER NOT NULL REFERENCES repositories(id),
  number INTEGER NOT NULL,
  title TEXT NOT NULL
);
BEGIN;
INSERT INTO repositories VALUES (1, 'synthetic/alpha'), (2, 'synthetic/beta'), (3, 'synthetic/gamma');
WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 50)
INSERT INTO pull_requests SELECT n, 1 + n % 3, n, 'Synthetic PR ' || n FROM seq;
COMMIT;
BEGIN IMMEDIATE;
INSERT INTO pull_requests VALUES (1000, 1, 1000, 'uncommitted');
.shell touch '$work/ready'
SQL

for _ in {1..100}; do
  [[ -e $work/ready ]] && break
  sleep 0.1
done
[[ -e $work/ready ]] || fail "writer did not become ready: $(<"$work/writer.log")"
[[ -s $db-wal ]] || fail "expected a non-empty WAL"

backup=$(bash "$backup_script" "$db" "$work/backups")
[[ -f $backup ]] || fail "backup file missing"

exec 3>&-
wait "$writer_pid"
writer_pid=""

restored="$work/restore/pr-horizon.db"
sqlite3 -bail "$restored" ".restore '$backup'"

[[ $(query "$restored" 'PRAGMA integrity_check;') == ok ]] || fail "integrity_check"
[[ -z $(query "$restored" 'PRAGMA foreign_key_check;') ]] || fail "foreign_key_check"

for table in repositories pull_requests; do
  expected=$(query "$db" "SELECT count(*) FROM $table;")
  actual=$(query "$restored" "SELECT count(*) FROM $table;")
  [[ $expected == "$actual" ]] || fail "$table row count: $expected != $actual"
done
[[ $(query "$restored" 'SELECT count(*) FROM pull_requests;') == 50 ]] || fail "expected 50 committed rows"

# A database with a foreign key violation must be rejected and leave nothing behind.
bad="$work/source/bad.db"
query "$bad" 'CREATE TABLE p (id INTEGER PRIMARY KEY); CREATE TABLE c (p_id INTEGER REFERENCES p(id)); INSERT INTO c VALUES (99);'
mkdir "$work/rejected"
if bash "$backup_script" "$bad" "$work/rejected" >/dev/null 2>&1; then
  fail "backup accepted a foreign key violation"
fi
[[ -z $(ls -A "$work/rejected") ]] || fail "temporary files left after failure"

printf 'backup/restore test passed\n'
