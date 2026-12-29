<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import type { SyncSettings } from '../types/api'
import { usePrApi } from '../composables/usePrApi'

const props = defineProps<{ syncing: boolean, demo?: boolean }>()
const api = usePrApi()
const settings = ref<SyncSettings | null>(null)
const loading = ref(false)
const saving = ref(false)
const error = ref<string | null>(null)
const saved = ref(false)
const attempted = ref(false)
let refreshPending = false
const mode = ref<'automatic' | 'fixed'>('automatic')
const minutes = ref('0')
const seconds = ref('0')
let requestId = 0

const total = computed(() => {
  if (!/^\d+$/.test(minutes.value) || !/^\d+$/.test(seconds.value)) return null
  const m = Number(minutes.value)
  const s = Number(seconds.value)
  if (!Number.isSafeInteger(m) || !Number.isSafeInteger(s) || s > 59) return null
  return m * 60 + s
})
const invalid = computed(() => total.value === null || total.value < 60 || total.value > 86400)
const dirty = computed(() => !!settings.value && (mode.value !== settings.value.mode || total.value !== settings.value.interval_seconds))

function setDraft(value: SyncSettings): void {
  mode.value = value.mode
  minutes.value = String(Math.floor(value.interval_seconds / 60))
  seconds.value = String(value.interval_seconds % 60)
}
function duration(value: number): string {
  const minutes = Math.floor(value / 60)
  const seconds = value % 60
  return [minutes ? `${minutes} min` : '', seconds || !minutes ? `${seconds} sec` : ''].filter(Boolean).join(' ')
}
function when(value: string | null): string {
  const time = value ? Date.parse(value) : NaN
  return Number.isNaN(time) ? 'unknown' : `${new Date(time).toISOString().slice(0, 19).replace('T', ' ')} UTC`
}
async function load(): Promise<void> {
  const id = ++requestId
  loading.value = true
  error.value = null
  try {
    const next = await api.getSyncSettings()
    if (id !== requestId) return
    const preserve = dirty.value
    settings.value = next
    if (!preserve) setDraft(next)
  } catch {
    if (id === requestId) error.value = 'Could not load sync settings.'
  } finally {
    if (id === requestId) loading.value = false
  }
}
async function save(): Promise<void> {
  attempted.value = true
  if (saving.value || invalid.value || total.value === null) return
  const id = ++requestId
  loading.value = false
  saving.value = true
  error.value = null
  saved.value = false
  try {
    const next = await api.saveSyncSettings({ mode: mode.value, interval_seconds: total.value })
    if (id !== requestId) return
    settings.value = next
    setDraft(next)
    saved.value = true
  } catch {
    if (id === requestId) error.value = 'Could not save sync settings.'
  } finally {
    saving.value = false
    if (refreshPending) { refreshPending = false; void load() }
  }
}
watch(() => props.syncing, (now, before) => {
  if (before && !now) {
    if (saving.value) refreshPending = true
    else void load()
  }
})
onMounted(() => { void load() })
</script>

<template>
  <section class="sync" aria-labelledby="sync-title">
    <h3 id="sync-title">Sync settings</h3>
    <p v-if="loading && !settings" role="status">Loading sync settings...</p>
    <p v-if="error" role="alert">{{ error }}</p>
    <WlButton v-if="error && !settings" size="sm" @click="load">Retry</WlButton>
    <template v-if="settings">
      <dl v-if="!demo" class="overview">
        <dt>Next sync</dt><dd>{{ when(settings.next_sync_at) }}</dd>
        <dt>Last sync cost</dt><dd>{{ settings.last_cost === null ? 'unknown' : `${settings.last_cost} points` }}</dd>
      </dl>
      <fieldset :disabled="saving">
        <legend>Schedule</legend>
        <label><input v-model="mode" type="radio" name="sync-mode" value="automatic"> Automatic</label>
        <label><input v-model="mode" type="radio" name="sync-mode" value="fixed"> Fixed</label>
      </fieldset>
      <p v-if="mode === 'automatic'">The interval is a minimum. Automatic sync may wait longer when the GitHub budget runs low.</p>
      <p v-else>Sync at the fixed interval.</p>
      <div class="interval" role="group" :aria-label="mode === 'automatic' ? 'Minimum interval' : 'Fixed interval'" aria-describedby="sync-hint">
        <label for="sync-minutes">Minutes</label>
        <input id="sync-minutes" v-model="minutes" type="number" inputmode="numeric" :aria-describedby="attempted && invalid ? 'sync-hint sync-error' : 'sync-hint'" min="0" max="1440" step="1" :disabled="saving" :aria-invalid="invalid">
        <label for="sync-seconds">Seconds</label>
        <input id="sync-seconds" v-model="seconds" type="number" inputmode="numeric" :aria-describedby="attempted && invalid ? 'sync-hint sync-error' : 'sync-hint'" min="0" max="59" step="1" :disabled="saving" :aria-invalid="invalid">
      </div>
      <p id="sync-hint">Choose 1 minute to 24 hours. Use 0 to 59 for seconds.</p>
      <p v-if="attempted && invalid" id="sync-error" role="alert">Enter an interval between 60 and 86400 seconds.</p>
      <div><WlButton size="sm" :disabled="saving" @click="save">Save settings</WlButton></div>
      <p v-if="saved && !dirty" role="status">Settings saved.</p>
      <p>Effective interval: {{ duration(settings.effective_interval_seconds) }}. Both modes respect GitHub pauses.</p>
      <details v-if="!demo">
        <summary>Sync details</summary>
        <dl>
          <dt>PRs last synced</dt><dd>{{ when(settings.prs_at) }}</dd>
          <dt>Issues last synced</dt><dd>{{ when(settings.issues_at) }}</dd>
          <dt>Closed history last synced</dt><dd>{{ when(settings.history_at) }}</dd>
          <dt>History cost</dt><dd>{{ settings.history_cost === null ? 'unknown' : `${settings.history_cost} points` }}</dd>
          <dt>History in last sync</dt><dd>{{ settings.included_history === null ? 'unknown' : settings.included_history ? 'yes' : 'no' }}</dd>
        </dl>
        <p>Closed history syncs hourly or when you sync now. Costs are GraphQL points.</p>
      </details>
    </template>
  </section>
</template>

<style scoped>
.sync { display: grid; gap: var(--wl-space-8); min-width: 0; padding-top: var(--wl-space-12); border-top: 1px solid var(--wl-color-border, var(--prh-border)); }
h3, p { margin: 0; }
fieldset { min-width: 0; margin: 0; display: flex; flex-wrap: wrap; gap: var(--wl-space-12); padding: 0; border: 0; }
fieldset label { display: flex; flex-wrap: wrap; align-items: center; gap: var(--wl-space-8); }
.interval { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: var(--wl-space-4) var(--wl-space-12); }
.interval label { grid-row: 1; }
.interval input { min-width: 0; width: 100%; box-sizing: border-box; padding: var(--wl-space-8); background: var(--wl-color-surface, var(--prh-surface)); color: var(--wl-color-text, var(--prh-text)); border: 1px solid var(--wl-color-border, var(--prh-border)); border-radius: var(--wl-radius-md, 8px); }
dl { display: grid; grid-template-columns: minmax(0, 2fr) minmax(0, 3fr); gap: var(--wl-space-4) var(--wl-space-12); margin: 0; }
dt { opacity: 0.75; }
dd { margin: 0; overflow-wrap: anywhere; }
.overview { padding: var(--wl-space-8); background: var(--wl-color-surface, var(--prh-surface)); border: 1px solid var(--wl-color-border, var(--prh-border)); border-radius: var(--wl-radius-md, 8px); }
summary { cursor: pointer; }
details dl, details p { margin-top: var(--wl-space-8); }
</style>
