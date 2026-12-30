<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import type { AuthStatusResponse, MeResponse } from '../types/api'
import SyncSettingsPanel from './SyncSettingsPanel.vue'
import { safeInstallUrl } from '../utils/githubManifest'
import { useTheme, type AppearanceMode } from '../composables/useTheme'

const props = defineProps<{
  visible: boolean
  status: AuthStatusResponse | null
  me: MeResponse | null
  busy: boolean
  error: string | null
  syncing?: boolean
}>()

const emit = defineEmits<{
  'update:visible': [value: boolean]
  logout: []
  disconnect: []
  sync: []
}>()

const { appearance, setAppearance } = useTheme()

const appearanceOptions: Array<{ value: AppearanceMode; label: string }> = [
  { value: 'cloud', label: 'Light' },
  { value: 'night', label: 'Dark' },
  { value: 'system', label: 'System' },
]

function onAppearance(value: string | number | boolean | null | undefined): void {
  if (value !== 'cloud' && value !== 'night' && value !== 'system') return
  setAppearance(value)
}

const confirming = ref(false)
const nowMs = ref(Date.now())
let clock: ReturnType<typeof setInterval> | undefined

function stopClock(): void {
  clearInterval(clock)
  clock = undefined
}

watch(() => props.visible, (visible) => {
  confirming.value = false
  stopClock()
  if (!visible) return
  nowMs.value = Date.now()
  clock = setInterval(() => { nowMs.value = Date.now() }, 1000)
}, { immediate: true })

onBeforeUnmount(stopClock)

const login = computed(() => props.status?.login ?? props.me?.login ?? 'Unknown')
const authMode = computed(() => props.status?.auth_mode ?? props.me?.auth_mode ?? 'unknown')
const patMode = computed(() => authMode.value.toLowerCase() === 'pat')
const coverage = computed(() => (props.status?.coverage_complete ?? props.me?.coverage_complete)
  ? 'Full coverage'
  : 'Partial coverage')
const budget = computed(() => props.status?.rate_budget ?? null)
const installUrl = computed(() => props.status?.authenticated ? safeInstallUrl(props.status.github_app_install_url) : null)
const backoff = computed(() => {
  const until = budget.value?.backoff_until
  return props.visible && until && Date.parse(until) > nowMs.value ? until : null
})

function amount(remaining: number | null | undefined, limit: number | null | undefined): string {
  return `${remaining ?? '?'}/${limit ?? '?'}`
}

function when(value: string | null | undefined): string {
  const time = value ? Date.parse(value) : Number.NaN
  return Number.isNaN(time) ? 'unknown' : `${new Date(time).toISOString().slice(0, 16).replace('T', ' ')} UTC`
}
</script>

<template>
  <WlDialog :visible="visible" header="Account" modal @update:visible="(value: boolean) => emit('update:visible', value)">
    <div class="account">
      <p v-if="status?.demo_mode">Demo mode uses sample data. No GitHub account is connected.</p>
      <div class="row">
        <WlButton size="sm" :disabled="busy || syncing" @click="emit('sync')">Sync now</WlButton>
        <WlButton v-if="status?.local_auth_required" size="sm" :disabled="busy" @click="emit('logout')">Sign out</WlButton>
      </div>

      <section class="appearance" aria-label="Appearance">
        <span class="appearance-label">Appearance</span>
        <WlSegmented
          aria-label="Appearance"
          :model-value="appearance"
          :options="appearanceOptions"
          :block="true"
          :animated-indicator="false"
          @update:model-value="onAppearance"
        />
      </section>

      <p v-if="status?.sync_error" role="status">! {{ status.sync_error }}</p>
      <p v-if="error" role="alert">✕ {{ error }}</p>
      <p v-if="backoff && !status?.demo_mode" role="status">! Backing off from GitHub until {{ when(backoff) }}.</p>

      <SyncSettingsPanel v-if="visible && (status?.github_connected || status?.demo_mode)" :syncing="!!syncing" :demo="!!status?.demo_mode" />

      <details v-if="!status?.demo_mode" class="details" :open="coverage === 'Partial coverage' || !!status?.sync_error">
        <summary>Account and GitHub limits</summary>
        <dl>
          <dt>Login</dt><dd>{{ login }}</dd>
          <dt>Auth mode</dt><dd>{{ authMode }}</dd>
          <dt>Coverage</dt><dd>{{ coverage }}</dd>
          <dt>REST budget</dt><dd>{{ amount(budget?.rest_remaining, budget?.rest_limit) }}, resets {{ when(budget?.rest_reset_at) }}</dd>
          <dt>GraphQL budget</dt><dd>{{ amount(budget?.graphql_remaining, budget?.graphql_limit) }}, resets {{ when(budget?.graphql_reset_at) }}</dd>
          <dt>Last query cost</dt><dd>{{ budget?.graphql_cost_last ?? 'unknown' }}</dd>
        </dl>
        <div v-if="patMode">
          <p>Fine-grained PAT limitations:</p>
          <ul>
            <li>Single resource owner</li>
            <li>Outside collaborator repos may be inaccessible</li>
            <li>Organization policy may block or require approval</li>
            <li>Some endpoints such as Checks may report unknown</li>
          </ul>
        </div>
        <a v-if="installUrl" :href="installUrl">Install or manage GitHub App</a>
      </details>

      <div v-if="status && !status.demo_mode && status.github_connected" class="danger">
        <WlButton v-if="!confirming" size="sm" :disabled="busy" @click="confirming = true">
          Disconnect GitHub &amp; purge local data
        </WlButton>
        <template v-else>
          <p>This removes the GitHub connection and deletes the locally stored data. It cannot be undone.</p>
          <div class="row">
            <WlButton size="sm" :loading="busy" :disabled="busy" @click="emit('disconnect')">Confirm disconnect</WlButton>
            <WlButton size="sm" :disabled="busy" @click="confirming = false">Cancel</WlButton>
          </div>
        </template>
      </div>
    </div>
  </WlDialog>
</template>

<style scoped>
.account { display: grid; grid-template-columns: minmax(0, 1fr); gap: 12px; box-sizing: border-box; width: min(440px, 82vw); max-width: 100%; font-size: 13px; white-space: normal; overflow-wrap: anywhere; }
dl { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 4px 12px; margin: 0; }
dt { opacity: 0.75; }
dd { margin: 0; overflow-wrap: anywhere; }
p { margin: 0; max-width: 100%; white-space: normal; overflow-wrap: anywhere; }
ul { margin: 4px 0 0; padding-left: 20px; }
.row { display: flex; flex-wrap: wrap; gap: 8px; max-width: 100%; }
.appearance { display: grid; grid-template-columns: minmax(0, 1fr); gap: 6px; }
.appearance-label { color: var(--prh-muted); font-size: 12px; }
.appearance :deep(.wl-segmented) { display: flex; width: 100%; }
.appearance :deep(.wl-segmented__item) { flex: 1; justify-content: center; }
.details > :not(summary) { margin-top: var(--wl-space-8); }
summary { cursor: pointer; }
.danger { display: grid; grid-template-columns: minmax(0, 1fr); gap: 8px; justify-items: start; min-width: 0; padding-top: 12px; border-top: 1px solid color-mix(in srgb, currentColor 18%, transparent); }
.danger :deep(button) { max-width: 100%; white-space: normal; }
</style>
