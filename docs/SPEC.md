# Спецификация PR Horizon

Статус: предложение к реализации, 24 декабря 2026 г. Дополнено 25 декабря 2026 г. Проект пока не реализован. Целевой продукт: персональный OSS-дашборд GitHub pull requests с self-hosted установкой и PWA.

## 1. Зачем проект

Хочу видеть PR с двух сторон. В одном представлении находятся все входящие PR в мои репозитории и репозитории, за которые я отвечаю. Во втором находятся PR, которые я сам отправил, в том числе в чужие проекты. Ни assignee, ни review request не определяют попадание в эти списки.

Главный вопрос на экране: что сейчас происходит с каждым PR и что мешает сдвинуть его дальше. Требуется состояние обсуждений, ревью, CI/CD, актуального коммита, связанных issue и зависимостей между PR. Не нужно в десяти вкладках отдельно смотреть логи тестов, последний комментарий и статус аппрува.

Позиционирование: **персональная диспетчерская PR по обе стороны мержа**. Сильные существующие аналоги уже умеют приоритетные очереди и графики; сравнение в [RESEARCH.md](RESEARCH.md). Поэтому отличия должны быть проверяемыми:

- Охват Maintainer и My PRs с прозрачным определением ответственности и ручной настройкой.
- Объяснение следующего действия по фактам GitHub, с источником каждого сигнала и временем проверки. Без непрозрачного AI-score.
- Видимость сложных сценариев: собственный PR в собственном репозитории, внешний PR без назначенных ревьюеров, несколько стадий CI, неразрешенные треды, связанная задача, зависимые PR.
- Быстрый интерфейс с локальным индексом, установка на телефон/десктоп, работа на собственной инфраструктуре. Никаких обязательных сервисов анализа кода.

В первом релизе продукт только читает GitHub. Все действия approve, comment, merge, close, rerun выполняются по ссылкам в GitHub. Не строим замену GitHub review UI, редактор кода, систему управления задачами, CI runner или автоматический merge queue.

## 2. Сценарии и границы охвата

Пользователь входит в сервис (один GitHub-аккаунт на экземпляр в MVP). После первичного сканирования видит список своих репозиториев и доступных репозиториев с ролями. Можно сразу убрать архивные, форки, учебные репозитории, целую организацию либо вручную добавить доступный репозиторий. Каждый выбор сопровождается причиной включения, ролью и временем проверки.

### Maintainer (входящие)

- Все открытые PR, у которых base repository входит в область ответственности. Автор, назначения и запросы ревью не влияют на охват; драфты видны и фильтруются.
- По умолчанию включить собственные личные репозитории и доступные репозитории с ролью `ADMIN` или `MAINTAIN`. Роль `WRITE` включается опционально. `READ` и `TRIAGE` не означают ответственность. Администратора организации нельзя автоматически считать мейнтейнером всех недоступных ему репозиториев.
- Пользовательский include/exclude имеет приоритет над автоопределением (при фактическом доступе). Указать причину `owned`, `admin`, `maintain`, `write_opt_in`, `manual`. Настраивать организации и правила исключений, не требовать изменения CODEOWNERS. Семантическую ответственность GitHub не знает, роль только сигнал для первоначальной настройки.
- PR автора из fork относится к base repo, а не к fork. Собственный PR в собственном репозитории допускается в обеих вкладках: одна запись, две роли. Счетчики объединенного отчета не удваиваются.

### My PRs (исходящие)

- Все доступные PR, автор которых совпадает с текущим GitHub user ID, включая репозитории других владельцев, организации и внешние контрибуции. Не подменять условием `assignee:me`, `involves:me` или `review-requested:me`.
- Охват не зависит от того, была ли установлена GitHub App в конкретном репозитории, где пользователь работал, но ограничивается фактическими возможностями выбранного режима авторизации. Недоступные приватные репозитории не считать просмотренными.
- История закрытых/merged PR по обоим представлениям за 30/90/365 дней с настраиваемой загрузкой; MVP ориентирован на открытые PR и последние 90 дней. Статистика явно показывает дату начала покрытия, частичную загрузку и размер выборки.

Пример: в Maintainer видны PR от контрибьюторов в Slovobot и Ironscribe без назначенного ревьюера; в My PRs видны собственные PR в Teloxide и других upstream, даже если ты не можешь мержить. При перекрестной роли строка получает две метки. Приватный репозиторий, для которого доступ отозван, пропадает из обеих выборок после проверки доступа, а не превращается в «0 PR».

## 3. UX и интерфейс

### Основной экран

Две равноправные вкладки `Maintainer` / `My PRs` с счетчиками открытых и требующих внимания. История merged/closed через фильтр внутри вкладки. Не добавлять третий обязательный экран для списка назначений. Фильтры review requested / assigned остаются вспомогательными, полезны для выбора, но не ограничивают данные.

Верхняя панель каждой вкладки:

- Сейчас открыто, требуют внимания, на ревью, ждут автора, CI failed/pending, кандидаты на merge, без активности N дней, drafts. Каждая карточка фильтрует список.
- Строка поиска по repo/owner, номеру, названию, автору, labels, связанным issues. Фильтры организация/репозиторий/роль/состояние/возраст/ветка/автор/review/CI/mergeability и сохраненные представления. Отдельно unread, pinned, snoozed. Сохраненные фильтры, read-state и pin/snooze только локальные, без изменения GitHub.
- Последняя синхронизация, coverage, индикатор API rate budget и кнопка «Обновить». Обновление запускает фоновое задание; список остается доступным. При ошибке показать область, которую не удалось синхронизировать, и время последнего достоверного результата.

На десктопе плотная таблица со сменными колонками. На телефоне компактные карточки, а не горизонтальная прокрутка таблицы:

| Поле | Что видно сразу |
|---|---|
| Репозиторий и PR | owner/repo, `#number`, заголовок, автор, avatar при доступности, head → base, draft, labels |
| Size | `+/-` строки, changed files, commits (когда данные доступны) |
| Review | GitHub reviewDecision, число и состояние reviewer, команды, незакрытые треды, последнее review |
| CI | видимые обязательные и необязательные проверки, success/fail/pending/unknown, текущая ревизия, ссылка на упавший check |
| Evidence | опциональный индикатор PR Artifacts (P2): есть отчет для текущего HEAD, только старый, без привязки либо статус неизвестен |
| Issue | связанные задачи, состояние open/closed, различать реальные closing references и упоминания |
| Dependency | родительский PR, ожидающие зависимые PR, блокирующая ветка (вид и уверенность связи) |
| Activity | последний человеческий и последний общий event, новые события после моего чтения, возраст PR |
| Next | один главный reason label и действие (открыть проверку, открыть тред, перейти в PR), остальные причины в detail |

По клику открывается боковая панель на широком экране и отдельный полноэкранный экран на мобильном, без потери фильтра и положения списка. Deep link `/pr/:id` (стабильный внутренний ID, не догадки по номеру) с проверкой авторизации.

### Детальная карточка PR (360)

- Сверху канонический URL, автор, repository base/head, актуальный SHA, изменения с последнего просмотра, state/draft/conflicts и время обновления. Ссылки Open PR / Files changed / Commits, не клонировать репозиторий и не исполнять diff.
- Timeline, типизированная лента: opened, commit/force push, review requested, approval/changes requested/commented/dismissed, discussion reply, thread resolved/reopened, label/assignment, ready for review, merge/close/reopen, connected issue, CI events, если доступны. Различать реальные timestamps GitHub и наблюдение индексатора. Клик по событию открывает соответствующую страницу/комментарий.
- Reviews: актуальное состояние каждого reviewer, отображение review для старого SHA и dismissed, requested users/teams, required review decision GitHub, сообщения ревью и страницы threads. Отдельно общие comments и комментарии к коду. Unresolved vs outdated (независимые признаки). По умолчанию сокращенное содержимое с безопасным отображением Markdown; полное по запросу, без remote image/embed/HTML execution.
- Checks: current head/подтвержденный merge/queue SHA, required/optional/unknown, check suite, вывод статуса/конклюзии, provider, старт/конец, попытка run, ссылка на GitHub Actions или внешний CI. Не переносить зеленый статус прошлой ревизии на текущую. Raw CI logs и архивы GitHub Actions artifacts не скачивать; они могут содержать секреты и большие объемы данных. PR Artifacts (отдельный API) описаны ниже. Отдельно deployments/environments, если доступны, с явной пометкой когда нет прав.
- Issues: реальные closingIssuesReferences и видимые cross references, ручные связи (если появятся), состояние/labels/summary по разрешениям. Не превращать каждое упоминание `#123` в утверждение, что issue закрывается автоматически.
- Stacked PR: граф upstream/base/head. Ссылки из GitHub или явные данные продукта использовать прежде всего; совпадение branch/base это лишь кандидат связи, который нужно пометить как предположение и проверить по repo/ID/актуальным refs. Циклы, форки, удаленные ветки и невидимые родительские PR показывать явно. Пользовательский сценарий: PR #9 зависит от #8 и не должен теряться в общей очереди.

### PR Artifacts и актуальность доказательств (P2)

GitHub 15 декабря 2026 г. открыл [Pull Request Artifacts в public preview](https://blog.github.com/changelog/2026-12-15-pull-request-artifacts-public-preview/). Это отдельные Markdown/HTML-отчеты в PR, не архивы GitHub Actions. В них могут лежать результаты тестов, сравнение скриншотов, замеры, диаграммы и демонстрации изменений. Хочу видеть, относятся ли эти материалы к тому коду, который сейчас предлагается мержить.

- В detail добавить раздел Evidence. Для каждого артефакта показать имя, тип, автора, время обновления, SHA привязки, состояние актуальности и ссылку на соответствующий PR в GitHub. Индикатор в строке списка опциональный, не забивает главные review/CI статусы.
- `current`: `commit_oid` совпадает с текущим HEAD; это лишь привязка автора отчета к ревизии, а не подтверждение его содержания, успешного CI или разрешения на merge.
- `stale`: отчет привязан к другому SHA, в том числе к синтетическому merge SHA, который нельзя уверенно сопоставить с HEAD. Показать SHA и дать перейти к отчету. `unbound`: `commit_oid == null`, актуальность не подтверждена. `unknown`: HEAD/метаданные/доступ неизвестны либо данные давно не обновлялись. `empty`: успешная полная выборка не нашла артефактов. Эти состояния не сводить к одному «нет отчета».
- Учитывать версии одного артефакта. Новейшая версия вообще может относиться к другому коммиту, а сохраненная версия для текущего HEAD все еще доступна. Показывать HEAD-версию при наличии, отдельно более новые версии с другой привязкой. После push или force-push заново определять актуальность, не переносить состояние отчета на новый HEAD. После изменения состава отчета/привязки обновлять его даже без изменений HEAD.
- Не считать отсутствие Evidence блокером по умолчанию, не присваивать отчетам оценку доверия с помощью LLM и не использовать их как источник статуса CI. Ни на P1, ни на P2 не публиковать, не обновлять и не удалять артефакты. На P2 работать только с метаданными, переход к содержимому на github.com; HTML не рендерить, Markdown-отчет не вставлять, изображения/iframe и скрипты не загружать. API может возвращать `body` даже при list; ограничить response size, отбросить тело на backend, не сохранять его в БД, логи, browser cache или экспорт.

### Триаж и «Что делать дальше»

Показывать все объективные признаки одновременно и выводить один ведущий blocker по детерминированным правилам. Прикладные состояния: draft, конфликт на текущем head, изменения запрошены, CI failure, CI pending, required review, неразрешенный тред, ожидание автора/мейнтейнера (гипотеза), merge queue, ready candidate, no checks, unknown/stale. Closed/merged отдельно.

Различать `needs my attention` и `waiting on someone else` в зависимости от роли. Например, входящий PR с changes requested ждет автора, исходящий PR с changes requested требует моей реакции. Если review requested мне одновременно с CI fail, оба признака видны. Не назначать виноватого по `updated_at` или последнему автору комментария. Вывести «нет данных для определения следующего шага», когда оснований недостаточно. Показать точный факт, например «build на HEAD 2f57… завершился failure в 17:20; открыть job» или «2 unresolved threads, открыть тред». Не считать PR готовым только потому, что число approvals > 0. `Ready candidate` означает пройденные видимые гейты на текущих данных, не обещание, что GitHub разрешит merge.

Непрочитанность определяется локальным watermarked просмотром события/версии списка; не помечать GitHub notifications read. Можно пометить прочитанным, закрепить, отложить до даты или следующего существенного события. Сохраненный статус не скрывает новые блокеры. Никакого автоматического approve или отправки напоминаний другим участникам.

## 4. Аналитика и графики

Не отдельная перегруженная BI-система. На странице списка показывать компактные ряды баров и счетчики, а подробные графики раскрывать по запросу. Любая точка/сегмент открывает точный набор PR и источник метрики.

1. Aging queue: buckets `<24h`, 1–3d, 3–7d, 7–14d, >14d, отдельно для drafts, активных и waiting. Тепловая карта repo × blocker, stacked bars по входящим/исходящим состояниям. Возраст от openedAt/createdAt; время с последнего meaningful event отдельная величина.
2. Поток за неделю/месяц: opened, merged, closed unmerged, reopen; backlog на начало/конец. Если PR виден с обеих сторон, в общей сумме один ID. Счетчики событий не равны числу уникальных PR.
3. Время первой человеческой реакции и первого substantive review (от ready-for-review, если получили эту историю; иначе от создания с пометкой). p50/p90 по видимой когорте, количество наблюдений, окно и число открытых еще без review. Для merged time-to-merge и cycle time определять отдельно; unmerged не подставлять в них ноль. Слабые/малые выборки указывать.
4. Время ожидания по причинам: если храним исторические состояния, оценивать длительность наблюдаемого blocker; между редкими наблюдениями показывать точность/неизвестный интервал, не ретроспективно восстанавливать невидимые события. Для начальной истории GitHub timestamps и локальная история наблюдений явно разделены.
5. CI: failed/pending by repo/workflow/check, время выполнения по актуальному run attempt, failure → success на неизменном SHA как сигнал возможной нестабильности (не доказательство flaky), отдельно optional/required и unknown checks. Вторая фаза, после надежного сопоставления run/PR/head.
6. Граф PR dependency и отдельные timeline бары на старых PR. Без рейтингов людей, line count не равно ценность, аналитика помогает увидеть процесс и точку ожидания.

## 5. GitHub API и ограничения

Подробные официальные источники и таблица полей в [RESEARCH.md](RESEARCH.md).

### Discovery

- Аутентифицированный `viewer { id login }` и REST `GET /user/repos?affiliation=owner,collaborator,organization_member&visibility=all&per_page=100` пагинируются. Repository ID стабильный при переименовании. Проверить доступные `permissions`/`viewerPermission`; unknown не превращать в MAINTAIN. Пересчитать авторизацию, ручные правила и архивные repo при изменении доступа.
- Для выбранных base repo пагинировать `repository.pullRequests(states:[OPEN], orderBy:{field:UPDATED_AT,direction:DESC})` либо REST `GET /repos/{owner}/{repo}/pulls?state=open`. Не использовать глобальный search as sole truth для входящих. На старте быстро получить скелет очереди, детализацию загружать по мере потребности. Для истории разбивать запросы по периоду; на числовой PR ID опираться только в пределах repo, общая дедупликация по node ID.
- Для исходящих пагинировать `viewer.pullRequests`/`user.pullRequests`; проверять author node ID. Дополнительная сверка `is:pr author:@me`, с фиксацией окна и параметров. Search index может запаздывать и ограничивать выдачу 1000 результатами. Разбивать историю по датам/репозиториям, обрабатывать `incomplete_results`/ошибки; не считать незавершенный scan полным. Для закрывшихся PR обновлять ранее известные открытые ID даже если они больше не попадают в open search.
- Один запрос/страница GraphQL может вернуть частичные data рядом с errors. Различать missing, `null` по недоступности и реально пустую connection. Пагинация независимо для всех connection. Ограничения на стоимость и nodes; не делать запрос «все треды, комменты и checks всех PR на одной странице».

### Детали и состояние

GraphQL PullRequest: state, isDraft, createdAt, updatedAt, mergedAt, closedAt, author, base/head ref & SHA, changes, labels, mergeable, mergeStateStatus, reviewDecision, latestReviews/reviews/reviewRequests, reviewThreads/comments, timelineItems, closingIssuesReferences, autoMergeRequest/mergeQueueEntry там, где разрешено. Часть полей требует отдельной пагинации и прав. Не переносить старый reviewDecision на новый SHA без повторной проверки.

REST workflow runs, check runs, combined commit statuses, issue/comment/deployment endpoint для дополнительной информации. Для видимых check/status применять `isRequired(pullRequestId)` (где поддерживается и доступно), не считать вывод всех required checks исчерпывающим без проверки политики. `mergeable=UNKNOWN` или REST null иногда вычисляется асинхронно. Запросить повторно с разумным backoff. Сопоставление CI учитывает синтетические merge SHA, fork, queue SHA, run attempts, GitHub association PR и check suite. При отсутствии доказательства связи остается unknown. Не связывать по совпадению имени ветки или workflow.

### PR Artifacts API (public preview)

Официальный [REST контракт](https://docs.github.com/en/rest/pulls/artifacts?apiVersion=2026-03-10) требует авторизацию даже для public repo. GitHub App user/installation access token и fine-grained PAT с `Pull requests: read` поддерживаются по документации. Дополнительные write permissions не нужны.

- `GET /repos/{owner}/{repo}/pulls/{pull_number}/artifacts?commit_oid=<head_oid>` возвращает новейшую сохраненную версию каждого артефакта для заданного коммита, а при ее отсутствии может вернуть непривязанную версию. Поэтому сравнивать фактический `commit_oid`, а не считать весь ответ актуальным. Фиксировать HEAD, по которому начат запрос, отбрасывать поздний ответ для старого HEAD.
- `commit_oid=all` отключает фильтр по коммиту и возвращает новейшую сохраненную версию каждого артефакта, но не всю историю. Для обнаружения старых отчетов объединить результат с HEAD-выборкой по стабильному artifact ID, сохранив метаданные разных версий. При необходимости `GET /repos/{owner}/{repo}/pulls/{pull_number}/artifacts/{identifier}` (числовой номер) возвращает версии артефакта, с пагинацией. Не подтягивать всю историю для всей очереди.
- Поддержать `page`/`per_page` и Link headers. `404` не считать пустой выборкой без подтверждения доступа и поддержки API; обрабатывать `403`/`429`/`503`, partial scan и изменения схемы отдельно от основного PR. Public preview может измениться; read-only адаптер за feature flag, выключаемый независимо от основной синхронизации. Проверить контракт на тестовой App в P0, не утверждать работоспособность до проверки.

## 6. Архитектура и стек

Рекомендую Rust backend с независимым фоновым циклом синхронизации, локальным SQLite и Nuxt. Нагрузка в основном I/O с GitHub, поэтому выбор Rust не означает, что он будет быстрее Go. Для этого проекта важна существующая практика Rust в Slovobot и Ironscribe: Tokio, SQLx, типы ошибок, миграции, telemetry, mock API. Rust даст строгую типизацию модели источников и состояний, компактное распространение и переиспользуемые подходы к безопасным интеграциям. Go тоже подходит и был бы проще для небольшой команды без Rust-контекста. Не использовать два backend-языка.

На 24 декабря 2026 г. `nuxt@latest` = 4.7.1, `nuxt@alpha`/`5x` = 5.0.0-alpha.1. Начать с последней стабильной линии Nuxt 4.7.1 и предусмотреть миграцию на Nuxt 5 после проверки стабильности. Alpha 5 можно отдельно проверить на spike, но не обещать совместимость PWA и UI-модулей без тестов. Для дашборда SSR не обязателен: Nuxt работает в SPA/static режиме, а Rust раздает его с того же origin. Маркетинговая страница в будущем может быть prerendered, без второго production backend. Решение о версиях зависимостей принять при первом кодовом PR и закрепить lockfiles. Альтернативный режим SSR возможен только при измеренной потребности и описанном lifecycle второго процесса Nitro.

| Часть | Выбор |
|---|---|
| Backend | Rust, Axum/Tokio, Tower middleware, `reqwest` с rustls, Serde, bounded worker pool и timeouts. GitHub REST клиент на `reqwest` или тонкий typed adapter; GraphQL документированные typed queries, HTTP transport общий. При выборе `octocrab` проверить покрытие нужных полей, типизацию и совместимость заголовков. |
| Storage | SQLx SQLite WAL, migrations, индексы для repo+state+updatedAt, author+state, head SHA и timeline/event key. Один сериализованный writer, батчи UPSERT, транзакции. Для single-user основной вариант; PostgreSQL только при реальной потребности в multi-user/HA. FTS5 проверить, не тянуть ORM автоматически. |
| Frontend | Nuxt 4.7.1 + Vue 3 + TS + Nuxt UI, `@tanstack/vue-query` или Nuxt async data (выбрать один механизм кеша для списка, не дублировать данные), TanStack Table+Virtual для плотного списка с тысячами элементов. Pinia только если сложность settings/UX state потребует. CSS variables и доступные primitives на базе Nuxt UI, свои компактные компоненты. |
| Charts | ECharts с выборочным импортом и lazy-load аналитики (bar, line, heatmap), доступный табличный эквивалент. Бейджи и sparklines без полноценной chart lib. |
| PWA | `@vite-pwa/nuxt`/Workbox, manifest, icon192/512 и maskable; Service Worker с кешем hash-stamped static assets. Freshness через API, устанавливаемая PWA с HTTPS. Проверить поддержку выбранной версии Nuxt/Nitro и secure cache при fixture test. |
| Transport | JSON REST локального сервера с описанными схемами (OpenAPI), cursor pagination, SSE для invalidation/новых данных при открытом приложении, poll fallback. Не ставить GraphQL сервер поверх GitHub. |
| Distribution | Один бинарник с встроенной static сборкой Nuxt (например `rust-embed` либо `include_dir`, определить на spike), Linux amd64/arm64 container non-root + volume, Compose пример, `--demo` с синтетикой; локальный macOS/Linux запуск. Сетевой интерфейс только loopback по умолчанию, HTTPS reverse proxy для PWA/внешнего доступа. Docker healthcheck. |
| Tests | Rust unit/integration, настоящая SQLite с изолированной копией, recorded sanitized fixtures, fake GitHub HTTP, Vitest + Playwright на synthetic UI, accessibility checks, CI без реальных токенов. |

```
Browser/PWA -> /api/v1/* -> Axum HTTP API -> read model in SQLite
                         -> /events  <- event hub
GitHub -> optional webhooks -> verify + durable queue
GitHub <- shared client <- scheduler + discovery/hydration/reconcile -> SQLite -> event hub
```

Поток UI не ждет GitHub. Сначала отдавать локально индексированный список и age. Если индекс пуст, onboarding/progress с постепенно появляющимися PR, честный счетчик покрытия. Синхронизация пишет короткими транзакциями и не блокирует чтение. Никаких отдельных брокеров, Redis и Kubernetes для первого релиза.

Модульный Rust workspace (один серверный бинарник, не микросервисы): `app`, `github` (auth/client/discovery/detail), `sync` (queue, cursor, backoff), `storage`, `domain` (triage, states, role, analytics), `http_api`, `web/`, `docs/`, `testdata/`. Начать с crate `server` и обычных модулей, выделять crates по устойчивым границам только при необходимости. Traits `GitHubProvider`, `Clock`, `Repository`, `JobQueue`, `TriageEngine` там, где реально нужны подмена/раздельная реализация. API: `GET /api/v1/me`, `/scopes`, `/prs?view=maintainer|mine&...`, `/prs/{id}`, `/prs/{id}/timeline?cursor=...`, `/prs/{id}/checks`, `/analytics?...`, `GET /events`, `POST /sync` (локальный trigger), `PATCH /preferences`, `POST /prs/{id}/seen|pin|snooze` (только локально). Ни один endpoint не изменяет данные GitHub в MVP.

### Модель данных (минимум)

`accounts` (GitHub user node ID, login, config, credential reference), `sessions`; `repositories` (node ID, full_name, visibility, owner ID, last auth check), `repo_scopes` (account, repo, role, source, include/exclude, permission evidence); `pull_requests` (node ID, base repo ID, number, author node ID, head repo/ref/SHA, base ref/SHA, title/state/draft, times, merge fields, source timestamps), `pr_roles` (maintainer/authored, computed); `pr_reviews` (id, reviewer, state, commit SHA, time), `review_threads` (id, resolved/outdated), `comments` (id, type/parent thread, timestamps, author, optional bounded body); `check_runs`/`workflow_runs` (logical ID, SHA, attempt, source, status, conclusion, is_required nullable), `pr_artifact_versions` (P2, artifact ID, number, name, type, commit_oid nullable, actor metadata, version identifier when provided, timestamps/coverage; no body), `issue_refs` (relation type, source ID, certainty/visibility), `dependency_edges` (evidence/certainty), `pr_events` (stable event ID, source time vs observed time, payload type), `local_preferences` (seen/pin/snooze/saved views), `sync_jobs`/`sync_cursor`/`coverage`, `webhook_deliveries` (delivery ID/event). Store raw source snapshot only when actually needed, capped and redacted. Account and authorization context on all data paths; never cross-account share rows based on SSOT GitHub IDs alone. Удалять приватные данные и derived metrics после подтвержденного отзыва доступа/удаления аккаунта. Retention history configurable.

## 7. Auth, PWA и privacy

MVP: один self-hosted экземпляр на одного пользователя, при первом запуске явный onboarding. Для полноценной авторизации предпочтительна зарегистрированная пользователем GitHub App с user access token (read-only permissions); доступ к приватному repo ограничен фактической установкой, app permissions и user permissions. Для webhook нужны установка и корректно настроенный endpoint, но публичные upstream PR пользователя вне установки должны опрашиваться независимо, по доступности выбранного токена. Не расширять права за счет installation token. Показать список покрытых организаций и ограничения. Проверить device flow / веб-авторизацию и истечение app token на прототипе; пользователь самостоятельно подтверждает GitHub permissions. Fine-grained PAT допустим как простой режим для self-hosted с явным ограничением resource owner/outside collaborator. Classic OAuth `repo` дает широкие права, потенциально write: только отдельный режим совместимости, не default и с предупреждением до подключения.

Минимум permissions: Metadata/read, Pull requests/read, Issues/read, Checks/read, Commit statuses/read, Actions/read при использовании workflow details; Deployments/read опционально. Organization membership/contents только после проверки, зачем действительно нужны. Не запрашивать secrets/administration/write. Private access denial не исправлять несанкционированным повышением прав. Revoke/disconnect/delete доступно из UI. Вся GitHub авторизация на backend, HTTPS, HttpOnly Secure SameSite session cookie, CSRF/state (PKCE при поддержке), no token in JS/localStorage/IndexedDB, no token query/logs; server token storage encrypted with key supplied outside DB. Credentials and keys never in git/image. DB/backup содержит приватный контент, для него ограниченные права доступа, шифрованное хранилище/диск и политика удаления; не утверждать что SQLite itself encrypted.

Безопасный PWA default: только оболочка, CSS, JS, иконки и шрифты offline. `Cache-Control: no-store` там, где есть auth/private data, Service Worker не кеширует `/api/`, `/auth/`, `/events`, private navigation, authorized responses. Не показывать чужие приватные данные при смене аккаунта, logout очищает UI state/cache, проверки revocation purge серверные записи. При недоступности GitHub не показывать приватные cached payload после истечения последней подтвержденной авторизации (порог и покрытие видны). Позднее opt-in offline snapshot с коротким TTL, минимумом полей и шифрованием после исследования рисков: офлайн нельзя проверить отзыв прав, поэтому не обещать это; отключить для ограниченных организаций. PWA install, update prompt, shortcuts на две вкладки, responsive keyboard navigation. Push только потом и opt-in: generic «PR требуются действия» без приватных заголовков, refresh после авторизации. iOS ограничения Web Push учитывать, не обещать обновления сервис-воркером в фоне.

Markdown/XSS: безопасный renderer с allowlist, escape текста, CSP, без remote HTML, arbitrary link schemes, automatic image fetch или iframe. Внешние ссылки только явно по клику, `noopener/noreferrer`. Никаких локальных git checkout/выполнения кода и сторонних LLM по умолчанию. Авторизация и access check до любого deep link и экспорта. Ограничить request/response sizes, SQL parameters, input validation, HMAC webhook raw-body validation, rate limit на локальные API. Не записывать содержимое приватных комментариев в telemetry. Error reports и metrics только агрегаты.

## 8. Синхронизация

Начальная загрузка: viewer/repos/coverage, открытые входящие + исходящие по страницам, запись скелета до detail. Hot queue (pinned, new, opened, pending CI) каждые 30–120 секунд, cold 10–30 мин, discovery разрешений/репо регулярно и на auth changes, реже для истории. Это стартовые настройки, не обещанные интервалы. Один bounded scheduler с priority/lease, coalescing update IDs, timeouts, retry exponential jitter, GitHub Retry-After/reset/secondary throttling. GraphQL budget учитывать `rateLimit { cost remaining resetAt }`, REST headers. ETag/If-None-Match для conditional GET (auth 304 не расходует primary budget по docs). Не запускать бесконтрольный опрос каждого PR от каждого клиента браузера. Job timeout/partial results не затирают валидные предыдущие данные. Проверять текущие ID и SHA, закрытие/merge, даже если open listing изменился; CI может измениться без `updatedAt` PR; для PR Artifacts также не полагаться на изменение `updatedAt` PR. Evidence проверять при открытии detail, смене HEAD и в отдельном ограниченном фоновом цикле для видимых PR; не опрашивать версии каждого артефакта на каждом tick. State version и epoch помогают не применить запоздалый snapshot на новый HEAD.

Webhooks optional в следующих версиях: `pull_request`, `pull_request_review`, `pull_request_review_comment`, `issue_comment`, `pull_request_review_thread`, `check_run`, `check_suite`, `status`, `workflow_run`, `merge_group`, `deployment_status`, installation/repository changes где разрешены. Подписывать/проверять HMAC SHA256 исходного body, dedup `X-GitHub-Delivery`, durable enqueue, отвечать 2xx быстро (GitHub рекомендует до 10 секунд), обрабатывать повторы/перестановку событий и пропуски. Webhook ускоряет refresh, не заменяет periodic reconcile; не рассчитывать на наблюдение чужих upstream PR без установки. Не использовать Notifications API для определения охвата PR (уведомления только подписки). Отдельно показывать lag, последнее полное сканирование, неполное покрытие и причины.

## 9. Verify, performance, observability

Планируемые критерии, не результаты существующего продукта:

- Desktop/mobile: warm list из локального индекса отображает первую страницу <=1.5 s на обычном ноутбуке/телефоне в LAN; p95 локального `/prs` <=150 ms при синтетических 5 000 PR / 100 repo. Записать сценарий, сетевые/CPU ограничения, холодный/теплый cache отдельно. Первый scan GitHub измеряется отдельно от UI response. Прокрутка не подтягивает все detailed body/check logs; тысячи строк виртуализованы; чарты загружаются лениво.
- Coverage acceptance: 20–30 собственных/поддерживаемых repo, входящий PR без assignee/reviewer, собственный внешний PR и внешний fork, PR в обеих ролях, ручной include/exclude, TRIAGE/READ/WRITE/MAINTAIN, недоступная орг/приватная репа, renamed repo, pagination 100+, historical search >1000 и partial errors. Сравнить IDs с прямыми выборками GitHub на специально разрешенном тестовом наборе; никаких fake 0.
- Evidence: approval dismissed, changes requested → push, старые зеленые checks, current failed/pending/neutral/skipped/cancelled, mergeable unknown, conflict, отсутствие checks vs недоступность, required rule unknown, review threads resolved/outdated, bot vs human comment, retry run attempts, synthetic merge SHA, missing fork association, issue mention not closing, dependency graph cycle/deleted branch.
- PR Artifacts (P2): current HEAD, только предыдущий SHA, непривязанный отчет, HEAD-версия при более новой версии для другого SHA, force-push во время запроса, смена привязки без push, пагинация, пустой полный ответ vs 404/недоступность/частичный ответ, malicious HTML/oversized body (тело не доходит до UI/БД/логов), удаление данных при отзыве доступа. Проверить API на отдельном тестовом PR, остальное на offline fixtures. Не считать прочитанный отчет доказательством прохождения CI.
- Sync/UX: rate 403/429 Retry-After/backoff, token expiration/refresh/revoke, interrupted scan with resume, out-of-order webhook/replay/forged signature, failed enrich preserves state, local read/snooze/pin persistence, SSE reconnect, history toggle, no duplicate rows/counters, links preserve correct repo/PR/issue. Android/desktop PWA install плюс iOS home screen manually, fresh shell after update, offline shell, logout and no API private cache (CacheStorage/IndexedDB checks). Accessibility keyboard and mobile text scaling, status labels+icons not colors alone, reduced motion.
- Security: synthetic private data across two accounts (isolation even if MVP single account), stale permissions, stale/deep URL, XSS in Markdown/PullRequest title, malicious link, path traversal/SSRF from user content, unbounded payload, no secret in server/log/client/telemetry, CSRF/session fixation. Use mock/minimal sandbox app, no prod credentials in CI, no actions against real mutable PRs.
- Metrics: `sync_last_success`, coverage by scope, queue lag, sync_duration/errors per endpoint, API budget, retry count, local request latency, DB size. Health/readiness distinguish app live/DB ready vs GitHub unavailable. OpenMetrics endpoint optional with auth/bind restrictions. No user names, repo titles, queries, token or PR body in label values. Export JSON/Markdown report with linkable evidence optional, explicitly scoped and triggered, not automatic LLM upload.

## 10. Этапы

- P0: статический demo on synthetic data, responsive list + detail, tab UX and design tokens, benchmark; ADR auth role discovery and read-only permissions. Проверить GitHub API контракт на тестовой App и сравнить открытые входящие/исходящие IDs. Отдельно проверить read-only контракт PR Artifacts, доступность preview и семантику `commit_oid` на тестовом PR.
- P1 (MVP): Rust/Axum monolith, Nuxt, SQLite + safe config, auth onboarding, role selection, both PR tabs, incoming/outgoing discovery/coverage, incremental poll, review/CI/issue detail, transparent triage, pins/snooze/read state/search/filters, PWA shell, basic aging/backlog charts, `--demo`, Compose and tests. No webhooks required for MVP. First release after tests.
- P2: enrich timeline, history/percentiles and CI attempts, optional read-only PR Artifacts metadata and HEAD freshness, dependency graph, saved views/keyboard polish, per-scope coverage export, optional webhook, push notifications. Evaluate explicit project membership and GH Enterprise Server API compatibility before claiming it.
- P3: optional authorized multi-user/auth policies, local encrypted offline snapshot, PR briefing export/agent context (preview and no background transmission), deploy overview, advanced analytics and configurable integrations. Local read-only MCP for agent-assisted triage only if useful. Separate design review before any GitHub mutation capability. GitLab/Forgejo are later adapter research, not MVP requirement.

Не открывать десятки issue заранее до согласования MVP и spike. Каждый этап завершается проверяемым результатом. Код, GitHub App, release automation, лицензия и публикация публичной версии требуют следующих решений. Предлагаемая лицензия MIT или Apache-2.0, зависимости и заимствования проверять отдельно.
