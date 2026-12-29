<script setup lang="ts">
import { computed, ref } from 'vue'
import type { AuthStatusResponse, MeResponse, PrView } from '../types/api'

interface RoleCount { open: number; needs_attention: number }

const showMore = ref(false)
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

const rate = computed<string | null>(() => {
  const budget = props.authStatus?.rate_budget
  if (budget?.graphql_remaining == null) return null
  return `GQL ${budget.graphql_remaining}/${budget.graphql_limit ?? '?'}`
})
</script>

<template>
  <header class="hdr">
    <div class="brand">
      <svg width="24" height="24" viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round">
        <path d="M2 13h7M15 13h7" />
        <circle cx="12" cy="13" r="2.5" />
        <path d="M5 5c4 0 5 2 6 5M19 21c-4 0-5-2-6-5" />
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

    <nav class="tabs" aria-label="Role">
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
        <small v-else>{{ openCount(tab.key) }} open, {{ counts[tab.key]?.needs_attention ?? '?' }} need attention</small>
      </button>
    </nav>

    <div class="status">
      <WlPill v-if="me" tone="neutral" class="pill-desktop">{{ me.login }} · {{ me.auth_mode }}</WlPill>
      <WlPill v-if="me" tone="neutral">{{ (authStatus?.coverage_complete ?? me.coverage_complete) ? 'Full coverage' : 'Partial coverage' }}</WlPill>
      <WlPill v-if="rate" tone="neutral">{{ rate }}</WlPill>
      <span role="status" aria-live="polite">
        <template v-if="syncing">↻ Syncing<template v-if="syncPhase">: {{ syncPhase }}</template></template>
        <template v-else-if="lastSync !== null">✓ Synced <WlRelativeTime :value="lastSync" :interval="1000" /></template>
        <template v-else>? Not synced yet</template>
      </span>
      <WlButton size="sm" :loading="syncing" :disabled="syncing" @click="emit('sync')">Refresh</WlButton>
    </div>

    <div class="actions">
      <WlButton size="sm" @click="emit('scopes')">Scopes</WlButton>
      <div class="actions-more" :class="{ expanded: showMore }">
        <button type="button" class="actions-summary" :aria-expanded="showMore" @click="showMore = !showMore">More</button>
        <div class="actions-inner">
          <WlButton size="sm" :aria-pressed="analyticsOpen" @click="emit('analytics')">Analytics</WlButton>
          <WlButton size="sm" @click="emit('palette')">
            <span class="cmd">Commands <WlKbd :keys="['Ctrl/⌘', 'K']" class="kbd-desktop" /></span>
          </WlButton>
          <WlButton size="sm" @click="emit('account')">Account</WlButton>
          <WlButton size="sm" :aria-label="dark ? 'Switch to light theme' : 'Switch to dark theme'" @click="emit('theme')">
            {{ dark ? '☾ Dark' : '☀ Light' }}
          </WlButton>
        </div>
      </div>
    </div>
  </header>
</template>

<style scoped>
.hdr { display: flex; flex-wrap: wrap; align-items: center; gap: 12px; padding: 10px 16px; border-bottom: 1px solid color-mix(in srgb, currentColor 18%, transparent); }
.brand { display: flex; align-items: center; gap: 8px; }
h1 { margin: 0; font-size: 16px; }
.tabs { display: flex; gap: 4px; }
.tab { display: flex; flex-direction: column; align-items: flex-start; padding: 4px 12px; background: none; color: inherit; border: 0; border-bottom: 3px solid transparent; cursor: pointer; }
.tab small { font-size: 11px; opacity: 0.75; }
.tab.active { font-weight: 700; }
.tab-maintainer.active { border-bottom-color: var(--prh-incoming, currentColor); }
.tab-mine.active { border-bottom-color: var(--prh-outgoing, currentColor); }
.tabs-kind .tab { flex-direction: row; border-bottom-width: 2px; }
.tabs-kind .tab-pulls.active { border-bottom-color: var(--prh-incoming, currentColor); }
.tabs-kind .tab-issues.active { border-bottom-color: var(--prh-outgoing, currentColor); }
.status, .actions { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; font-size: 13px; }
.actions { margin-left: auto; }
.cmd { display: inline-flex; align-items: center; gap: 6px; }
.actions-more { display: contents; }
.actions-summary { display: none; }
.actions-inner { display: contents; }

@media (max-width: 640px) {
  .hdr { gap: 8px; padding: 8px 12px; }
  h1 { font-size: 14px; }
  .tab { padding: 4px 8px; }
  .tabs { width: 100%; }
  .tabs-kind { width: auto; margin-left: auto; }
  .tabs-kind .tab { flex: 0 0 auto; }
  .tab { flex: 1; }
  .pill-desktop { display: none; }
  .actions-summary {
    display: inline-flex; align-items: center; padding: 4px 10px;
    font-size: 12px; cursor: pointer; list-style: none;
    background: none; color: inherit;
    border: 1px solid color-mix(in srgb, currentColor 22%, transparent);
    border-radius: 8px;
  }
  .actions-more > .actions-inner { display: none; }
  .actions-more.expanded > .actions-inner { display: flex; flex-wrap: wrap; gap: 6px; padding-top: 6px; }
  .kbd-desktop { display: none; }
  .cmd { gap: 0; }
}
</style>
