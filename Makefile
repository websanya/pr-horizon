SHELL := bash
.DEFAULT_GOAL := help

SECRET_RE := gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{22,}|(^|[^A-Za-z0-9_-])sk-[A-Za-z0-9_-]{20,}|-----BEGIN ([A-Z ]+ )?PRIVATE KEY-----
DUMMY_DIGEST := sha256:0000000000000000000000000000000000000000000000000000000000000000

.PHONY: help fmt lint test web-check build bench-5k docker-build compose-check secrets backup-test

help: ## Show targets
	@grep -E '^[a-z0-9-]+:.*## ' $(MAKEFILE_LIST) | awk -F ':.*## ' '{printf "  %-14s %s\n", $$1, $$2}'

fmt: ## Format Rust code
	cargo fmt --all

lint: ## Check formatting, clippy and shell scripts
	cargo fmt --all --check
	cargo clippy --all-targets --locked -- -D warnings
	shellcheck deploy/*.sh tests/*.sh scripts/*.sh

test: ## Run Rust tests
	cargo test --all-targets --locked

web-check: ## Install, typecheck, test and generate the web app
	cd web && npm ci && npm run typecheck && npm test && npx nuxt generate

build: ## Build the SPA and the release binary
	cd web && npm ci && npx nuxt generate
	cargo build --release --locked --bin pr-horizon

bench-5k: ## Run the 5000 PR release latency benchmark
	cargo test --release --locked --test perf_prs_5000 -- --nocapture

docker-build: ## Build the local image
	docker build -t pr-horizon:local .

compose-check: ## Validate both Compose files
	@set -euo pipefail; \
	tmp=$$(mktemp -d); trap 'rm -rf "$$tmp"' EXIT; \
	docker compose -f docker-compose.yml config >"$$tmp/dev.yml"; \
	cp compose.prod.yml "$$tmp/"; touch "$$tmp/pr-horizon.env"; \
	PR_HORIZON_IMAGE_TAG=v0.0.0 PR_HORIZON_IMAGE_DIGEST=$(DUMMY_DIGEST) \
	  docker compose -f "$$tmp/compose.prod.yml" config >"$$tmp/prod.yml"; \
	if grep -E 'privileged:[[:space:]]*true|docker\.sock' "$$tmp/dev.yml" "$$tmp/prod.yml"; then \
	  echo 'forbidden Compose setting' >&2; exit 1; \
	fi; \
	echo 'compose files OK'

secrets: ## Grep tracked files for credentials
	@rc=0; \
	git grep -lIE -e '$(SECRET_RE)' -- . ':!testdata/github_fixtures' || rc=$$?; \
	case $$rc in \
	  0) echo 'possible secrets in the files above' >&2; exit 1 ;; \
	  1) echo 'no secrets found' ;; \
	  *) exit $$rc ;; \
	esac

backup-test: ## Test SQLite backup and restore
	bash tests/backup_restore.sh
