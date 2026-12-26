# Security policy

## Reporting a vulnerability

Report every vulnerability through [GitHub Private Vulnerability Reporting](https://github.com/websanya/pr-horizon/security/advisories/new). Never open a public issue, discussion, or pull request that describes a vulnerability.

GitHub offers private vulnerability reporting on public repositories, so it must be enabled when this repository becomes public. While the repository is private, do not disclose findings through any public channel.

A useful report includes the affected commit, steps to reproduce, the expected impact, and a minimal example built from synthetic data. Do not include real tokens, private repository content, or personal data.

## Supported versions

There is no public release yet. Security fixes apply to the latest commit on the default branch.

## Scope and design boundaries

- The MVP is read-only. It must not approve, comment on, merge, close, or rerun anything on GitHub. Any path that causes a GitHub write is a security defect.
- P0 runs a synthetic demo by default. It needs no GitHub token and contains no real repository data.
- Secrets must never be committed to the repository, baked into images, written to logs, or exposed to the browser.
- The server binds to loopback by default. Exposure on any other address requires local authentication and an HTTPS reverse proxy.
- The local database can hold private repository metadata once live access exists. Restrict access to the data volume and its backups.

## If a secret is exposed

Revoke the token or key on GitHub first, then report the exposure through the private channel above. Removing a secret from Git history does not make it safe to use again.
