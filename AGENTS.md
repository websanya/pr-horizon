# AGENTS.md

Паспорт репозитория PR Horizon для AI-агентов.

## Что это

Персональный self-hosted дашборд GitHub PR с двумя очередями: «Maintainer» и «My PRs». Один бинарник на Rust/Axum со встроенным Nuxt 4.7.1 (PWA, Legato UI 1.7.0, ECharts 6.1), SQLite WAL. Лицензия MIT, публичный репозиторий.

Контракты и решения: `docs/SPEC.md`, `docs/ADR-001-auth-roles-and-api-contracts.md`, `SECURITY.md`. Статус реализации смотреть здесь и в `CHANGELOG.md`, а не в плановых разделах спецификации.

## Сделано в P0

- Единый бинарник со встроенной веб-сборкой и PWA.
- Режимы `--demo` и `--demo-scale 5000`.
- Бенчмарк на 5000 PR в 100 репозиториях: p95 49.3 мс в подкоманде `bench` и 56.7 мс в тесте `perf_prs_5000`.
- Read-only проба `spike-github`, проверена на живом GitHub: сверка авторских PR 87 == 87.
- Fail-closed при bind не на loopback.
- Каркас CI, SecOps, Docker, release и deploy на Debian 13.

## Сделано в P1

- Локальная авторизация с сессиями и проверкой пароля через Argon2id. Cookie сессии `HttpOnly` и `SameSite=Lax`, на не-loopback это `__Host-pr_horizon_session`. `X-CSRF-Token` сверяется в постоянном времени, выход и отключение отзывают сессии и сбрасывают `/events`.
- Учетные данные GitHub шифруются `ChaCha20Poly1305` с привязкой AAD и внешним ключом `PR_HORIZON_MASTER_KEY`.
- GitHub подключается через App OAuth с PKCE или fine-grained PAT. Есть онбординг в UI и bootstrap через `PR_HORIZON_GITHUB_TOKEN`.
- После подключения GitHub первая синхронизация запускается автоматически. Если она еще не прошла, при локальном входе сервер запускает ее с учетом текущей работы и лимитов GitHub. Дашборд отслеживает `sync_in_progress` и обновляет очереди даже при пропуске события SSE.
- Read-only синхронизация очередей «Maintainer» и «My PRs» с `ETag`/`304`, резервом GraphQL, сверкой открытых узлов и защитой от частичной выдачи `X-GitHub-SSO`. Потерянные приватные репозитории удаляются после двух полных пропусков.
- Эндпоинты `GET/PATCH /api/v1/preferences`, `POST /api/v1/sync` и `GET /api/v1/auth/status`. Команды CLI `hash-password` и `generate-master-key`.
- Fail-closed проверка `PR_HORIZON_PUBLIC_ORIGIN`. HTTPS и локальная авторизация обязательны при любом не-loopback bind или не-loopback публичном origin. TLS завершает внешний reverse proxy.

## Сделано в P2

- Read-only адаптер PR Artifacts на версии API `2026-03-10`. Используются только метаданные, поле `body` отбрасывается при десериализации. Адаптер управляется флагом `PR_HORIZON_ARTIFACTS_ENABLED`.
- Расширенный `timelineItems` с отдельными алиасами для `ready_at` и cross-references. Состояние `head_ref_deleted` определяется при явном `headRef: null`.
- Граф зависимостей для стеков PR с состояниями `Verified`, `BranchHeuristic`, `Cycle`, `DeletedBranch` и `InvisibleParent`. Компонент `DependencyGraph.vue` не показывает ложных блокеров на `default_branch`.
- Аналитика `merge_latency` только по смерженным PR, окна `30d/90d/365d`.
- Матрица блокеров и таблица показывают открытые PR текущей очереди без отложенных. По клику открывается тот же набор PR. Общий счетчик включает отложенные PR и учитывает каждый PR один раз, даже если он есть в обеих очередях.
- Рабочий `compose.prod.yml` с host port `127.0.0.1:8787`. В `deploy.yml` проверяются `VPS_PORT`, `VPS_HOST` и `VPS_USER`, атомарный откат выполняется через `.last_good_release`.

## Проверки

Запускать из корня репозитория. Если путь или цель расходятся с `Makefile` или CI, верить им и исправить этот файл.

```sh
npm --prefix web run typecheck
npm --prefix web test
npm --prefix web run build
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets --locked
make bench-5k
./target/release/pr-horizon bench --prs 5000 --repos 100 --iterations 100
bash tests/backup_restore.sh
make secrets
make compose-check
```

Веб-сборка нужна до cargo-проверок, так как бинарник ее встраивает. `make secrets` сканирует отслеживаемые файлы на случайно попавшие в них секреты и не создает локальных секретов. Не заявлять проверку пройденной без фактического запуска.

## Жесткие инварианты

- Публичный OSS-репозиторий (MIT). Не коммитить внутренние хосты, IP, домены, пути и секреты.
- GitHub только на чтение. Никаких мутаций.
- Bind не на loopback без настроенной авторизации запрещен (fail-closed).
- `body` из PR Artifacts отбрасывается на backend: не хранить, не логировать, не рендерить, не кешировать, не экспортировать.
- Service Worker не кеширует API, auth, события и приватные ответы.
- CSP разрешает inline-скрипты только по хешам SHA-256. Не добавлять `unsafe-inline` для скриптов.
- Все пути доступа к данным ограничены по `account_id`.
- UI строится на токенах Legato UI, без произвольных значений в обход них.
- Токены GitHub не попадают в браузер. В коде, логах и фикстурах нет секретов и приватных данных.
- Неизвестное состояние остается unknown: не превращать его в успех или «0 PR».

## Стиль

- README и публичные тексты: английская проза без рекламных слов и без жирных вводных в пунктах списков.
- Без длинных тире и без буквы между «е» и «ж» с двумя точками. В README не использовать двойной дефис в прозе.
- В русских текстах кавычки «», без U+202F.
- Не добавлять в репозиторий личные локальные пути.
