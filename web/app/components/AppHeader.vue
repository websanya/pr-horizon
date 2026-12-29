<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import type { AuthStatusResponse, MeResponse, PrView } from '../types/api'

interface RoleCount { open: number; needs_attention: number }

const showMore = ref(false)
const moreBtn = ref<HTMLButtonElement>()
const today = ref(new Date().toDateString())
let clock: ReturnType<typeof setInterval> | undefined
onMounted(() => { clock = setInterval(() => { today.value = new Date().toDateString() }, 60_000) })
onBeforeUnmount(() => clearInterval(clock))

function closeMore(): void {
  if (!showMore.value) return
  moreBtn.value?.focus()
  showMore.value = false
}

const props = withDefaults(defineProps<{
  kind: 'pulls' | 'issues'
  view: PrView
  counts: Partial<Record<PrView, RoleCount>>
  issueCounts?: { maintainer?: number; mine?: number }
  me: MeResponse | null
  syncing: boolean
  analyticsOpen: boolean
  dark: boolean
  authStatus?: AuthStatusResponse | null
  syncPhase?: string | null
}>(), { authStatus: null, syncPhase: null })

const emit = defineEmits<{
  'update:kind': [kind: 'pulls' | 'issues']
  'update:view': [view: PrView]
  sync: []
  scopes: []
  analytics: []
  palette: []
  theme: []
  account: []
}>()

const kinds: readonly { key: 'pulls' | 'issues'; label: string }[] = [
  { key: 'pulls', label: 'Pull requests' },
  { key: 'issues', label: 'Issues' },
]

const tabs: readonly { key: PrView; label: string }[] = [
  { key: 'maintainer', label: 'Maintainer' },
  { key: 'mine', label: 'My PRs' },
]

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
  <header class="hdr" :data-view="view">
    <div class="brand">
      <svg width="24" height="24" viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke-width="1.8" stroke-linecap="round">
        <path d="M2 13h7" class="incoming" />
        <path d="M5 5c4 0 5 2 6 5" class="incoming" />
        <circle cx="12" cy="13" r="2.5" stroke="currentColor" />
        <path d="M15 13h7" class="outgoing" />
        <path d="M19 21c-4 0-5-2-6-5" class="outgoing" />
      </svg>
      <h1>PR Horizon</h1>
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
        <span>{{ item.label }}</span>
      </button>
    </nav>

    <nav class="tabs tabs-role" aria-label="Role">
      <button
        v-for="tab in tabs"
        :key="tab.key"
        type="button"
        class="tab"
        :class="[`tab-${tab.key}`, { active: view === tab.key }]"
        :aria-pressed="view === tab.key"
        @click="emit('update:view', tab.key)"
      >
        <span>{{ roleLabel(tab.key) }}</span>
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
      <WlButton size="sm" :loading="syncing" :disabled="syncing" @click="emit('sync')">Refresh</WlButton>
      <WlButton size="sm" @click="emit('scopes')">Scopes</WlButton>
      <div class="actions-more" :class="{ expanded: showMore }">
        <button ref="moreBtn" type="button" class="actions-summary" :aria-expanded="showMore" @click="showMore = !showMore">More</button>
        <div class="actions-inner">
          <WlButton size="sm" :aria-pressed="analyticsOpen" @click="closeMore(); emit('analytics')">Analytics</WlButton>
          <WlButton size="sm" @click="emit('palette')">
            <span class="cmd">Commands <WlKbd :keys="['Ctrl/⌘', 'K']" class="kbd-desktop" /></span>
          </WlButton>
          <WlButton size="sm" @click="emit('account')">Account</WlButton>
          <WlButton size="sm" :aria-label="dark ? 'Switch to light theme' : 'Switch to dark theme'" @click="closeMore(); emit('theme')">
            {{ dark ? '☾ Dark' : '☀ Light' }}
          </WlButton>
        </div>
      </div>
    </div>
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
.brand, .tabs, .tab, .status, .actions, .cmd { display: flex; align-items: center; }
.brand { gap: var(--wl-space-8); }
.brand .incoming { stroke: var(--prh-incoming); }
.brand .outgoing { stroke: var(--prh-outgoing); }
h1 { margin: 0; font-size: 16px; font-weight: 700; letter-spacing: -0.01em; }
.tabs { min-width: 0; }
.tab {
  padding: var(--wl-space-4) var(--wl-space-8);
  font-size: var(--wl-font-label-size);
  background: none;
  color: inherit;
  border: 0;
  cursor: pointer;
}
.tab:focus-visible { outline-offset: -2px; }
.tab.active { font-weight: 700; }
.tabs-kind { border: 1px solid var(--prh-border); border-radius: var(--wl-radius); overflow: hidden; }
.tabs-kind .tab { justify-content: center; white-space: nowrap; color: var(--prh-muted); }
.tabs-kind .tab.active { background: var(--wl-bg-soft); color: var(--prh-text); box-shadow: inset 0 -2px currentColor; }
.tabs-role .tab { flex-direction: column; align-items: flex-start; border-bottom: 2px solid transparent; }
.tabs-role .tab.active { color: var(--role); border-color: var(--role); }
.tabs-role small { font-size: var(--wl-font-small-size); font-weight: 400; font-variant-numeric: tabular-nums; color: var(--prh-muted); }
.status, .actions { flex-wrap: wrap; gap: var(--wl-space-8); margin-left: auto; font-size: var(--wl-font-label-size); }
.freshness { color: var(--prh-muted); font-variant-numeric: tabular-nums; overflow-wrap: anywhere; }
.coverage { white-space: nowrap; }
.coverage.partial { color: var(--prh-warn); font-weight: 600; }
.cmd { gap: var(--wl-space-4); }
.actions-more, .actions-inner { display: contents; }
.actions-summary { display: none; }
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
@media (max-width: 720px) {
  h1 { font-size: 14px; }
  .tabs-role { width: 100%; align-items: stretch; }
  .tabs-role .tab { flex: 1; text-align: left; }
  .status { flex: 1 1 100%; justify-content: space-between; }
  .actions { width: 100%; margin-left: 0; }
  .actions-summary { margin-left: auto; }
  .tabs-kind { margin-left: auto; }
  .status { margin-left: 0; font-size: var(--wl-font-small-size); }
  .actions-summary {
    display: inline-flex; align-items: center; padding: var(--wl-space-4) var(--wl-space-12);
    cursor: pointer; background: none; color: inherit;
    border: 1px solid var(--prh-border); border-radius: var(--wl-radius);
  }
  .actions-more > .actions-inner { display: none; }
  .actions-more.expanded > .actions-inner { display: flex; flex-wrap: wrap; gap: var(--wl-space-8); }
}
</style>
