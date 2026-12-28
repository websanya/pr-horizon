<script setup lang="ts">
import { computed } from 'vue'
import type { AuthStatusResponse, MeResponse, PrView } from '../types/api'

interface RoleCount { open: number; needs_attention: number }

const props = withDefaults(defineProps<{
  view: PrView
  counts: Partial<Record<PrView, RoleCount>>
  me: MeResponse | null
  syncing: boolean
  analyticsOpen: boolean
  dark: boolean
  authStatus?: AuthStatusResponse | null
  syncPhase?: string | null
}>(), { authStatus: null, syncPhase: null })

const emit = defineEmits<{
  'update:view': [view: PrView]
  sync: []
  scopes: []
  analytics: []
  palette: []
  theme: []
  account: []
}>()

const tabs: readonly { key: PrView; label: string }[] = [
  { key: 'maintainer', label: 'Maintainer' },
  { key: 'mine', label: 'My PRs' },
]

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
        <span>{{ tab.label }}</span>
        <small>{{ openCount(tab.key) }} open, {{ counts[tab.key]?.needs_attention ?? '?' }} need attention</small>
      </button>
    </nav>

    <div class="status">
      <WlPill v-if="me" tone="neutral">{{ me.login }} · {{ me.auth_mode }}</WlPill>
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
      <WlButton size="sm" :aria-pressed="analyticsOpen" @click="emit('analytics')">Analytics</WlButton>
      <WlButton size="sm" @click="emit('palette')">
        <span class="cmd">Commands <WlKbd :keys="['Ctrl/⌘', 'K']" /></span>
      </WlButton>
      <WlButton size="sm" @click="emit('account')">Account</WlButton>
      <WlButton size="sm" :aria-label="dark ? 'Switch to light theme' : 'Switch to dark theme'" @click="emit('theme')">
        {{ dark ? '☾ Dark' : '☀ Light' }}
      </WlButton>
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
.status, .actions { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; font-size: 13px; }
.actions { margin-left: auto; }
.cmd { display: inline-flex; align-items: center; gap: 6px; }
</style>
