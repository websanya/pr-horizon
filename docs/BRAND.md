# Брендинг PR Horizon

Название PR Horizon выбрано для образа горизонта и двух направлений движения PR. Имя репозитория `pr-horizon`. PR Radar хорошо описывает продукт, но как имя имеет прямые совпадения с [DeployHQ PR Radar](https://github.com/deployhq/pr-radar), [PR Radar для десктопа](https://vlor999.github.io/pr-radar/) и другими инструментами. Также уже существует [PullRadar](https://github.com/manuelamr/pullradar). Это не юридическая проверка товарных знаков, только проверка очевидной путаницы в нише.

## Суть

- Category: personal GitHub pull request dashboard.
- Short description: `Self-hosted pull request dashboard for maintainers and contributors.`
- Tagline: `Every pull request, in perspective.`
- More descriptive line: `Incoming contributions. Your outgoing PRs. One view of what needs attention.`
- RU: «Все входящие и исходящие PR на одном экране. Понятно, кто и чего ждет».

Аудитория: OSS-мейнтейнеры, индивидуальные контрибьюторы, CTO/TechLead с несколькими проектами. Не продавать «AI productivity» и «сливайте PR быстрее». Польза измеряется тем, как быстро можно обнаружить блокер и перейти к конкретному треду/проверке. Не называть себя продуктом GitHub; не использовать логотип Octocat как свой.

## Визуальный язык

Логотип: абстрактный горизонт (горизонтальная линия, разрыв/узел в центре) и два небольших графа веток Git, входящий и исходящий. Основная форма видна в 16×16, одна монохромная версия, одна двухцветная. Иконка в квадрате со скруглениями, без буквенных подписей и микродеталей, maskable safe area. В качестве визуальной метафоры можно использовать орбитальный обзор/сектора только на пустом demo, не имитировать постоянную анимацию радара, которая мешает читать таблицу.

Цветовые токены (начальные, подлежат проверке контраста в светлой и темной палитре):

| Role | Dark | Light | Meaning |
|---|---|---|---|
| `canvas` | `#10141C` | `#F5F7FA` | фон |
| `surface` | `#171D27` | `#FFFFFF` | карточки/таблица |
| `border` | `#30394B` | `#D6DEE8` | границы, не декоративный шум |
| `text` | `#EAF0F7` | `#172033` | основной текст |
| `muted` | `#A1AEC1` | `#526276` | время, meta |
| `incoming` | `#4DD8C7` | `#087C72` | вкладка Maintainer |
| `outgoing` | `#B6A1FF` | `#6341B9` | вкладка My PRs |
| `pass` | `#62D29F` | `#17653B` | checks passed |
| `warn` | `#F7C86C` | `#8A4F07` | ожидание |
| `fail` | `#FF8A96` | `#A91E31` | failure |

Цвета ролей не совпадают с семантикой CI. Цвет всегда сопровождается значком/словом. Предпочтительно WCAG AA для текста, фокуса и читаемости графиков. Запрещены пульсация и градиенты в строках статусов, лишний blur и glassmorphism. Светлую тему не делать просто инверсией темной. Шрифты IBM Plex Sans/Inter (проверить лицензию и self-host) и JetBrains Mono для номеров PR, SHA и числа. Нативные системные fallback. Публичный сайт и PWA не должны грузить шрифты или аналитику третьей стороны по умолчанию.

## Макет

Десктоп: компактный header, вкладки по ролям с counts, справа покрытие/sync/profile. Ниже actionable фильтры, таблица с плотной строкой и правый drawer. На узком экране эта же информация формирует карточки с раскрытием detail; 2 tabs всегда доступны. Draft и stale имеют явные labels. Графики в отдельном раскрываемом разделе, а не занимают первый экран.

```text
┌──────────────────────────────────────────────────────────────────┐
│ PR Horizon   [Maintainer 18] [My PRs 7]   ● synced 12s   ⚙    │
├──────────────────────────────────────────────────────────────────┤
│ Needs attention 5  │ Review 8 │ CI 3 │ Ready 4 │ Stale 2 │ ⚠ 1 │
│ [Search................................]  [repos] [state] [view] │
├───────────────────────────────────┬──────────────────────────────┤
│ REPO / PR     Review  CI  Issue   │ PR #81  [Open GitHub]         │
│ slovobot #81   2✓     1×  #54     │ Current HEAD 2f57…           │
│ tg-raw #11    wait    2✓  #2      │ Blocked: test failed         │
│ ironscribe #72 1✓     …   #66     │ Reviews | Checks | Timeline  │
│ ...                               │ • 17:20 CI failure            │
│                                   │ • 17:12 Comment (unread)     │
│ [← prev]  Showing 1–40            │ [Open failing check]         │
└───────────────────────────────────┴──────────────────────────────┘
```

Значения, названия и номера в макете иллюстративные, не утверждение текущего состояния. Для публичной демонстрации использовать вымышленные repo и события, не реальные приватные данные.

## Публичные материалы после MVP

1. README: короткое позиционирование, скриншот синтетического UI с двумя ролями, run demo, install + authentication paths, privacy and limitations, links.
2. GitHub Releases: amd64/arm64 и Compose, capability matrix/read-only permissions, checksums; не обещать неподдерживаемые OS/интеграции.
3. GitHub Pages: SSG landing с интерактивной synthetic демкой (без GitHub токена, без production API). Статичное OG-изображение, favicon, manifest icons.
4. Topics: `github`, `pull-requests`, `code-review`, `github-api`, `dashboard`, `pwa`, `self-hosted`, `rust`, `nuxt`, `open-source`. Публичный hub и профиль обновить только после решения о публикации.
