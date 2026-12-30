# Security policy

## Reporting a vulnerability

Report every vulnerability through [GitHub Private Vulnerability Reporting](https://github.com/websanya/pr-horizon/security/advisories/new). Never open a public issue, discussion, or pull request that describes a vulnerability.

Private vulnerability reporting is enabled on this repository. Do not disclose findings through any public channel.

A useful report includes the affected commit, steps to reproduce, the expected impact, and a minimal example built from synthetic data. Do not include real tokens, private repository content, or personal data.

## Supported versions

Security fixes apply to the latest `0.7.x` release and the default branch.

## Scope and design boundaries

- Repository access is read-only. PR Horizon must never approve, comment on, merge, close, or rerun anything on GitHub.
- A signed-in administrator can explicitly initiate registration of a private GitHub App. GitHub handles confirmation and installation. The server exchanges a single-use code and encrypts the OAuth client configuration under the external master key. It discards the app private key and webhook secret. Keep query strings out of proxy logs on all authentication routes.
- P0 runs a synthetic demo by default. It needs no GitHub token and contains no real repository data.
- Secrets must never be committed to the repository, baked into images, written to logs, or exposed to the browser.
- The server binds to loopback by default. Exposure on any other address requires local authentication and an HTTPS reverse proxy.
- Discovery can store metadata about repositories outside a saved selection. In selected mode, PR Horizon reads pull requests and issues only for the chosen repositories and skips the account-wide author search.
- SQLite can hold private repository metadata, issue descriptions and recent comments. The dashboard renders issue text as plain text. Restrict access to the database and backups.
- Actions collection reads run, job and step metadata only. It does not download job logs, artifacts or secrets.
- The `runner_name` and `runner_group_name` fields are dropped before storage, so hostnames reported there never enter SQLite or the browser. Runner labels are stored as a normalized profile, so do not put internal hostnames in custom labels.
- Workflow, job and step names can describe private systems. Protect them like other repository metadata.
- Changing Scopes hides work outside the selection and keeps local history and preferences. Disconnect GitHub to clear local GitHub data. Existing backups may still contain this data.

## If a secret is exposed

Revoke the token or key on GitHub first, then report the exposure through the private channel above. Removing a secret from Git history does not make it safe to use again.
