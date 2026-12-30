<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import type { AuthStatusResponse, MeResponse, PrView } from '../types/api'
import HorizonMark from './HorizonMark.vue'

type Kind = 'inbox' | 'pulls' | 'issues'

interface RoleCount { open: number; needs_attention: number }

const props = withDefaults(defineProps<{
  kind: Kind
  view: PrView
  counts: Partial<Record<PrView, RoleCount>>
  issueCounts?: { maintainer?: number; mine?: number }
  inboxUnread?: number | null
  me: MeResponse | null
  syncing: boolean
  analyticsOpen: boolean
  dark: boolean
  authStatus?: AuthStatusResponse | null
  syncPhase?: string | null
}>(), {
  authStatus: null,
  syncPhase: null,
  inboxUnread: null,
})

const emit = defineEmits<{
  'update:kind': [kind: Kind]
  'update:view': [view: PrView]
  sync: []
  scopes: []
  analytics: []
  palette: []
  theme: []
  account: []
}>()

const showMore = ref(false)
const moreBtn = ref<HTMLButtonElement>()
watch(() => [props.kind, props.view], () => { showMore.value = false })
const today = ref(new Date().toDateString())
let clock: ReturnType<typeof setInterval> | undefined

onMounted(() => { clock = setInterval(() => { today.value = new Date().toDateString() }, 60_000) })
onBeforeUnmount(() => clearInterval(clock))

function closeMore(): void {
  if (!showMore.value) return
  moreBtn.value?.focus()
  showMore.value = false
}

const kinds: readonly { key: Kind; label: string }[] = [
  { key: 'inbox', label: 'Inbox' },
  { key: 'pulls', label: 'Pull requests' },
  { key: 'issues', label: 'Issues' },
]

const tabs: readonly { key: PrView; label: string }[] = [
  { key: 'maintainer', label: 'Maintainer' },
  { key: 'mine', label: 'My PRs' },
]

const unread = computed(() => {
  const value = props.inboxUnread
  if (typeof value !== 'number' || !Number.isFinite(value) || value <= 0) return 0
  return Math.floor(value)
})

const unreadLabel = computed(() => (unread.value > 99 ? '99+' : String(unread.value)))

function roleLabel(key: PrView): string {
  if (props.kind !== 'issues') return tabs.find((t) => t.key === key)?.label ?? key
  return key === 'mine' ? 'My Issues' : 'Maintainer'
}

function issueCount(key: PrView): number | string {
  if (props.kind !== 'issues') return ''
  return props.issueCounts?.[key] ?? '?'
}

function openCount(key: PrView): number | string {
  const fallback = key === 'maintainer' ? props.me?.maintainer_open : props.me?.authored_open
  return props.counts[key]?.open ?? fallback ?? '?'
}

const lastSync = computed<number | null>(() => {
  const value = props.me?.last_sync_at
  if (!value) return null
  const time = Date.parse(value)
  return Number.isNaN(time) ? null : time
})

const syncTime = computed(() => {
  if (lastSync.value === null) return ''
  const date = new Date(lastSync.value)
  if (date.toDateString() !== today.value) return date.toLocaleDateString()
  return date.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })
})

const rate = computed<string | null>(() => {
  const budget = props.authStatus?.rate_budget
  if (budget?.graphql_remaining == null) return null
  return `GQL ${budget.graphql_remaining}/${budget.graphql_limit ?? '?'}`
})
</script>

<template>
  <header class="hdr" :data-view="view" :data-kind="kind">
    <div class="brand">
      <HorizonMark :size="28" />
      <component :is="kind === 'inbox' ? 'span' : 'h1'" class="brand-name">Horizon</component>
    </div>

    <nav class="tabs tabs-kind" aria-label="Kind">
      <button
        v-for="item in kinds"
        :key="item.key"
        type="button"
        class="tab"
        :class="[`tab-${item.key}`, { active: kind === item.key }]"
        :aria-pressed="kind === item.key"
        @click="emit('update:kind', item.key)"
      >
        <span class="tab-label">{{ item.label }}</span>
        <span v-if="item.key === 'inbox' && unread > 0" class="badge">
          <span class="sr-only">{{ unread }} unread</span>
          <span aria-hidden="true">{{ unreadLabel }}</span>
        </span>
      </button>
    </nav>

    <nav v-if="kind !== 'inbox'" class="tabs tabs-role" aria-label="Role">
      <button
        v-for="tab in tabs"
        :key="tab.key"
        type="button"
        class="tab"
        :class="[`tab-${tab.key}`, { active: view === tab.key }]"
        :aria-pressed="view === tab.key"
        @click="emit('update:view', tab.key)"
      >
        <span class="role-head">
          <svg
            class="role-icon"
            viewBox="0 0 24 24"
            width="14"
            height="14"
            aria-hidden="true"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            stroke-linecap="round"
            stroke-linejoin="round"
          >
            <path v-if="tab.key === 'maintainer'" d="M12 3v10m0 0-4-4m4 4 4-4M4 17v2a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-2" />
            <path v-else d="M7 17 17 7m0 0H9m8 0v8" />
          </svg>
          <span>{{ roleLabel(tab.key) }}</span>
        </span>
        <small v-if="kind === 'issues'">{{ issueCount(tab.key) }} open</small>
        <small v-else>{{ openCount(tab.key) }} open · {{ counts[tab.key]?.needs_attention ?? '?' }} to triage</small>
      </button>
    </nav>

    <div class="status">
      <WlPill v-if="me" tone="neutral" class="pill-desktop">{{ me.login }} · {{ me.auth_mode }}</WlPill>
      <span v-if="me" class="coverage" :class="{ partial: !(authStatus?.coverage_complete ?? me.coverage_complete) }">
        {{ (authStatus?.coverage_complete ?? me.coverage_complete) ? 'Full coverage' : 'Partial coverage' }}
      </span>
      <WlPill v-if="rate" class="pill-desktop" tone="neutral">{{ rate }}</WlPill>
      <span class="sr-only" role="status">{{ syncing ? 'Syncing' : authStatus?.sync_error ? 'Last sync incomplete' : lastSync === null ? 'Not synced yet' : 'Sync finished' }}</span>
      <span class="freshness">
        <template v-if="syncing">↻ Syncing<template v-if="syncPhase">: {{ syncPhase }}</template></template>
        <template v-else-if="lastSync !== null">Synced <time :datetime="new Date(lastSync).toISOString()" :title="new Date(lastSync).toLocaleString()">{{ syncTime }}</time></template>
        <template v-else>? Not synced yet</template>
      </span>
    </div>

    <div class="actions">
      <WlButton size="sm" :loading="syncing" :disabled="syncing" @click="showMore = false; emit('sync')">Refresh</WlButton>
      <WlButton size="sm" @click="showMore = false; emit('scopes')">Scopes</WlButton>
      <div class="actions-more" :class="{ expanded: showMore }" @keydown.escape.stop="closeMore">
        <button ref="moreBtn" type="button" class="actions-summary" :aria-expanded="showMore" aria-controls="header-more-actions" @click="showMore = !showMore">More</button>
        <div id="header-more-actions" class="actions-inner">
          <WlButton size="sm" :aria-pressed="analyticsOpen" @click="closeMore(); emit('analytics')">Analytics</WlButton>
          <WlButton size="sm" @click="showMore = false; emit('palette')">
            <span class="cmd">Commands <WlKbd :keys="['Ctrl/⌘', 'K']" class="kbd-desktop" /></span>
          </WlButton>
          <WlButton size="sm" @click="showMore = false; emit('account')">Account</WlButton>
          <WlButton size="sm" :aria-label="dark ? 'Switch to light theme' : 'Switch to dark theme'" @click="closeMore(); emit('theme')">
            {{ dark ? '☾ Dark' : '☀ Light' }}
          </WlButton>
        </div>
      </div>
    </div>

    <nav class="bottom-nav" aria-label="Primary navigation">
      <button
        v-for="item in kinds"
        :key="item.key"
        type="button"
        class="bottom-nav-item"
        :class="[`bottom-nav-${item.key}`, { active: kind === item.key }]"
        :aria-pressed="kind === item.key"
        @click="emit('update:kind', item.key)"
      >
        <span class="bottom-nav-icon" aria-hidden="true">
          <svg
            v-if="item.key === 'inbox'"
            viewBox="0 0 24 24"
            width="20"
            height="20"
            fill="none"
            stroke="currentColor"
            stroke-width="1.8"
            stroke-linecap="round"
            stroke-linejoin="round"
          >
            <path d="M5.4 5.1 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.4-6.9A2 2 0 0 0 16.8 4H7.2a2 2 0 0 0-1.8 1.1z" />
            <path d="M2 12h6l2 3h4l2-3h6" />
          </svg>
          <svg
            v-else-if="item.key === 'pulls'"
            viewBox="0 0 24 24"
            width="20"
            height="20"
            fill="none"
            stroke="currentColor"
            stroke-width="1.8"
            stroke-linecap="round"
            stroke-linejoin="round"
          >
            <circle cx="6" cy="6" r="2.6" />
            <circle cx="18" cy="18" r="2.6" />
            <path d="M6 8.6v6.9a3 3 0 0 0 3 3h6.4" />
            <path d="M18 15.4V9a3 3 0 0 0-3-3H8.6" />
          </svg>
          <svg
            v-else
            viewBox="0 0 24 24"
            width="20"
            height="20"
            fill="none"
            stroke="currentColor"
            stroke-width="1.8"
            stroke-linecap="round"
            stroke-linejoin="round"
          >
            <circle cx="12" cy="12" r="9" />
            <circle cx="12" cy="12" r="3.2" fill="currentColor" stroke="none" />
          </svg>
        </span>
        <span class="bottom-nav-label">
          <span>{{ item.label }}</span>
          <span v-if="item.key === 'inbox' && unread > 0" class="badge">
            <span class="sr-only">{{ unread }} unread</span>
            <span aria-hidden="true">{{ unreadLabel }}</span>
          </span>
        </span>
      </button>
    </nav>
  </header>
</template>

<style scoped>
.hdr {
  --role: var(--prh-incoming);
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--wl-space-8);
  padding: var(--wl-space-8) var(--wl-space-12);
  border-bottom: 2px solid var(--role);
}
.hdr[data-view="mine"] { --role: var(--prh-outgoing); }
.hdr[data-kind="inbox"] { border-bottom-width: 1px; border-bottom-color: var(--prh-border); }

.brand, .tabs, .tab, .status, .actions, .cmd { display: flex; align-items: center; }
.brand { gap: var(--wl-space-8); }
.brand-name { margin: 0; font-size: 16px; font-weight: 700; letter-spacing: -0.01em; }

.tabs { min-width: 0; }
.tab {
  padding: var(--wl-space-4) var(--wl-space-8);
  font-family: inherit;
  font-size: var(--wl-font-label-size);
  background: none;
  color: inherit;
  border: 0;
  cursor: pointer;
}
.tab:focus-visible { outline: 2px solid var(--wl-focus-color, var(--prh-incoming)); outline-offset: -2px; border-radius: 999px; }
.tab.active { font-weight: 700; }

.tabs-kind {
  gap: 2px;
  padding: 3px;
  background: var(--prh-surface);
  border: 1px solid var(--prh-border);
  border-radius: 999px;
}
.tabs-kind .tab { justify-content: center; gap: 6px; white-space: nowrap; color: var(--prh-muted); border-radius: 999px; }
.tabs-kind .tab:hover { color: var(--prh-text); }
.tabs-kind .tab.active { background: var(--h-accent-fill); color: var(--h-accent-ink); }
.tabs-kind .tab.active:focus-visible { outline-color: var(--h-accent-ink); }

.badge {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 18px;
  height: 18px;
  padding: 0 5px;
  font-size: 11px;
  font-weight: 700;
  line-height: 1;
  font-variant-numeric: tabular-nums;
  color: var(--h-accent-ink);
  background: var(--h-accent-fill);
  border-radius: 999px;
}
.tabs-kind .tab.active .badge {
  background: var(--h-accent-ink, #082429);
  color: var(--h-accent-fill, #82d4d7);
}

.tabs-role .tab { flex-direction: column; align-items: flex-start; border-bottom: 2px solid transparent; color: var(--prh-muted); }
.tabs-role .tab-maintainer { --role: var(--prh-incoming); }
.tabs-role .tab-mine { --role: var(--prh-outgoing); }
.tabs-role .tab.active { color: var(--prh-text); border-bottom-width: 3px; border-color: var(--role); }
.role-head { display: inline-flex; align-items: center; gap: 5px; }
.role-icon { color: var(--role); flex: none; }
.tabs-role small { font-size: var(--wl-font-small-size); font-weight: 400; font-variant-numeric: tabular-nums; color: var(--prh-muted); }

.status, .actions { flex-wrap: wrap; gap: var(--wl-space-8); margin-left: auto; font-size: var(--wl-font-label-size); }
.freshness { color: var(--prh-muted); font-variant-numeric: tabular-nums; overflow-wrap: anywhere; }
.coverage { white-space: nowrap; }
.coverage.partial { color: var(--prh-warn); font-weight: 600; }
.cmd { gap: var(--wl-space-4); }
.actions-more, .actions-inner { display: contents; }
.actions-summary { display: none; }

.bottom-nav {
  display: none;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 2px;
  background: var(--prh-surface);
  border-top: 1px solid var(--prh-border);
}
.bottom-nav-item {
  position: relative;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 3px;
  min-height: 44px;
  padding: 6px 4px 8px;
  font-family: inherit;
  font-size: var(--wl-font-small-size, 12px);
  line-height: 1.2;
  color: var(--prh-muted);
  background: none;
  border: 0;
  cursor: pointer;
}
.bottom-nav-icon { display: flex; align-items: center; justify-content: center; }
.bottom-nav-icon svg { display: block; }
.bottom-nav-label { display: inline-flex; align-items: center; gap: 4px; }
.bottom-nav-item:focus-visible { outline: 2px solid var(--wl-focus-color, var(--prh-incoming)); outline-offset: -3px; }
.bottom-nav-item.active {
  font-weight: 700;
  color: var(--prh-incoming);
  background: color-mix(in srgb, var(--h-accent-fill) 14%, transparent);
}
.bottom-nav-item.active::before {
  content: "";
  position: absolute;
  top: 0;
  left: 50%;
  width: 34px;
  height: 3px;
  margin-left: -17px;
  border-radius: 0 0 3px 3px;
  background: var(--h-accent-fill);
}

.sr-only { position: absolute; clip-path: inset(50%); width: 1px; height: 1px; overflow: hidden; white-space: nowrap; }

@media (max-width: 1679px) {
  .pill-desktop, .kbd-desktop { display: none; }
}

@media (min-width: 721px) and (max-width: 1279px) {
  .hdr { display: grid; grid-template-columns: auto auto minmax(0, 1fr); grid-template-areas: "brand kind role" "status actions actions"; }
  .brand { grid-area: brand; }
  .tabs-kind { grid-area: kind; }
  .tabs-role { grid-area: role; justify-self: end; }
  .status { grid-area: status; margin-left: 0; min-width: 185px; }
  .actions { grid-area: actions; }
}

@media (max-width: 767px) {
  .tabs-kind { display: none; }
  .bottom-nav {
    position: fixed;
    left: 0;
    right: 0;
    bottom: 0;
    z-index: 40;
    display: grid;
    padding-bottom: max(0.5rem, env(safe-area-inset-bottom, 0px));
  }
}

@media (max-width: 720px) {
  .brand-name { font-size: 14px; }
  .tabs-role { width: 100%; align-items: stretch; }
  .tabs-role .tab { flex: 1; text-align: left; }
  .status { flex: 1 1 100%; justify-content: space-between; }
  .actions { width: 100%; margin-left: 0; }
  .actions-summary { margin-left: auto; }
  .status { margin-left: 0; font-size: var(--wl-font-small-size); }
  .actions-summary {
    display: inline-flex; align-items: center; padding: var(--wl-space-4) var(--wl-space-12);
    cursor: pointer; background: var(--prh-surface); color: inherit;
    border: 1px solid var(--prh-border-control); border-radius: var(--wl-radius);
  }
  .actions-more > .actions-inner { display: none; }
  .actions-more.expanded > .actions-inner { display: flex; flex-wrap: wrap; gap: var(--wl-space-8); }
}

@media (prefers-contrast: more) {
  .tab:focus-visible,
  .bottom-nav-item:focus-visible {
    outline-width: 3px;
  }
}

@media (forced-colors: active) {
  .tabs-kind .tab.active,
  .bottom-nav-item.active {
    background: Highlight;
    color: HighlightText;
    forced-color-adjust: none;
  }

  .tabs-kind .tab.active .badge {
    background: HighlightText;
    color: Highlight;
  }

  .bottom-nav-item.active::before {
    background: Highlight;
  }

  .tabs-role .tab.active {
    color: Highlight;
    border-bottom-color: Highlight;
  }
}
</style>
