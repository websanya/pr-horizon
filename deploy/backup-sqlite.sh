#!/usr/bin/env bash
# Usage: backup-sqlite.sh SOURCE_DB BACKUP_DIR
# Prints the path of the verified backup on stdout.
set -euo pipefail
umask 077

die() {
  printf 'backup-sqlite: %s\n' "$*" >&2
  exit 1
}

[[ $# -eq 2 ]] || die "usage: $0 SOURCE_DB BACKUP_DIR"
source_db=$1
backup_dir=$2

command -v sqlite3 >/dev/null 2>&1 || die "sqlite3 is required"
[[ -f $source_db ]] || die "source database not found: $source_db"
[[ $backup_dir != *"'"* && $backup_dir != *$'\n'* ]] || die "unsupported characters in backup directory"

mkdir -p -- "$backup_dir"
tmp=$(mktemp "$backup_dir/.backup.XXXXXX")
trap 'rm -f -- "$tmp" "$tmp-wal" "$tmp-shm" "$tmp-journal"' EXIT

sqlite3 -bail "$source_db" ".timeout 10000" ".backup '$tmp'"

# Make the backup a single self-contained file.
sqlite3 -bail "$tmp" 'PRAGMA journal_mode=DELETE;' >/dev/null

integrity=$(sqlite3 -bail "$tmp" 'PRAGMA integrity_check;')
[[ $integrity == ok ]] || die "integrity_check failed: $integrity"

violations=$(sqlite3 -bail "$tmp" 'PRAGMA foreign_key_check;')
[[ -z $violations ]] || die "foreign_key_check failed: $violations"

final="$backup_dir/pr-horizon-$(date -u +%Y%m%dT%H%M%SZ)-$$.db"
[[ ! -e $final ]] || die "refusing to overwrite $final"
mv -- "$tmp" "$final"
printf '%s\n' "$final"
