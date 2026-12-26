#!/usr/bin/env bash
set -euo pipefail

root=$(git rev-parse --show-toplevel)
cd "$root"
hooks_dir=$(git rev-parse --git-path hooks)
hook="$hooks_dir/pre-push"
marker='pr-horizon-pre-push'

if [[ -e $hook ]] && ! grep -q "$marker" "$hook"; then
  printf 'Refusing to overwrite existing hook: %s\n' "$hook" >&2
  exit 1
fi

mkdir -p "$hooks_dir"
cat >"$hook" <<'HOOK'
#!/usr/bin/env bash
# pr-horizon-pre-push
set -euo pipefail

image='ghcr.io/betterleaks/betterleaks@sha256:f345c1ac502abc51ec334c3d815ad18a79fb1509555fc4496b2cb88e760681b3'
pattern='gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{22,}|(^|[^A-Za-z0-9_-])sk-[A-Za-z0-9_-]{20,}|-----BEGIN ([A-Z ]+ )?PRIVATE KEY-----'

remote=${1:-origin}
root=$(git rev-parse --show-toplevel)
common=$(cd "$(git rev-parse --git-common-dir)" && pwd -P)
tmp=$(mktemp)
trap 'rm -f -- "$tmp"' EXIT

while read -r _ local_sha _ remote_sha; do
  if [[ $local_sha =~ ^0+$ ]]; then
    continue
  fi
  if [[ ! $remote_sha =~ ^0+$ ]] && git cat-file -e "$remote_sha^{commit}" 2>/dev/null; then
    range=("$remote_sha..$local_sha")
  else
    range=("$local_sha" --not "--remotes=$remote")
  fi

  if command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1; then
    mounts=(-v "$root:$root:ro")
    if [[ $common != "$root"/* ]]; then
      mounts+=(-v "$common:$common:ro")
    fi
    docker run --rm --network none "${mounts[@]}" \
      -e GIT_CONFIG_COUNT=1 -e GIT_CONFIG_KEY_0=safe.directory -e 'GIT_CONFIG_VALUE_0=*' \
      "$image" git "$root" --config "$root/.betterleaks.toml" --redact --no-banner \
      --log-opts="${range[*]}" </dev/null
  else
    # Written to a file first: piping into grep -q under pipefail can hide a match.
    git log -p -m --text --no-color --no-ext-diff "${range[@]}" -- >"$tmp"
    if grep '^+' "$tmp" | grep -E -e "$pattern" >/dev/null; then
      printf 'pre-push: possible secret in outgoing commits (%s)\n' "${range[*]}" >&2
      exit 1
    fi
  fi
done
HOOK
chmod 0755 "$hook"
printf 'Installed %s\n' "$hook"
