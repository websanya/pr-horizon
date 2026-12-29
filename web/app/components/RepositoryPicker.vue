<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { errorStatus, usePrApi } from '../composables/usePrApi'
import type { ScopeItem } from '../types/api'

const props = defineProps<{ initial: boolean, generation?: number, currentMode?: 'selected' | 'automatic' }>()
const emit = defineEmits<{ saved: [], conflict: [], retry: [], cancel: [] }>()
const api = usePrApi()
const controller = new AbortController()
const scopes = ref<ScopeItem[]>([])
const query = ref('')
const mode = ref<'selected' | 'automatic'>('selected')
const selected = ref<string[]>([])
const original = ref<string[]>([])

const loading = ref(true)
const loaded = ref(false)
const loadFailed = ref(false)
const loadedGeneration = ref<number | undefined>()
const busy = ref(false)
const submitted = ref(false)
const error = ref<string | null>(null)
const visible = computed(() => scopes.value.filter((scope) => scope.full_name.toLowerCase().includes(query.value.trim().toLowerCase())))
const missing = computed(() => selected.value.filter((id) => !scopes.value.some((scope) => scope.repo_id === id)))
// An ID kept from the stored selection stays valid even when the refreshed list no longer shows it.
const invalidSelection = computed(() => selected.value.some((id) => !original.value.includes(id) && !scopes.value.some((scope) => scope.repo_id === id && scope.permission !== 'unknown')))
const generationChanged = computed(() => loaded.value && loadedGeneration.value !== props.generation)
const canSave = computed(() => loaded.value && !loadFailed.value && !generationChanged.value && !loading.value && !busy.value && !submitted.value && Number.isSafeInteger(props.generation) && (mode.value === 'automatic' || (selected.value.length > 0 && !invalidSelection.value)))

let loadRequest = 0
async function load(preserveError = false): Promise<void> {
  const request = ++loadRequest
  loading.value = true
  if (!preserveError) error.value = null
  const generation = props.generation
  try {
    // Both reads must succeed: a partial load must not enable saving.
    const [result, ids] = await Promise.all([
      api.getScopes(controller.signal),
      props.initial ? Promise.resolve([] as string[]) : api.getSelectedScopeIds(controller.signal),
    ])
    if (controller.signal.aborted || request !== loadRequest) return
    if (generation !== props.generation) {
      error.value = 'The connection or selection changed. Refresh the repository list to start again.'
      return
    }
    loadFailed.value = false
    scopes.value = result
    if (!loaded.value || loadedGeneration.value !== generation) {
      // The stored selection is authoritative: it keeps IDs the list no longer
      // shows, including unknown permissions, until they are removed explicitly.
      selected.value = [...ids]
      original.value = [...selected.value]
      mode.value = 'selected'
    }
    loadedGeneration.value = generation
    loaded.value = true
  } catch {
    if (!controller.signal.aborted && request === loadRequest) {
      loadFailed.value = true
      error.value = 'Could not load repositories. Try again.'
    }
  } finally {
    if (!controller.signal.aborted && request === loadRequest) loading.value = false
  }
}

function toggle(scope: ScopeItem): void {
  if (busy.value || (scope.permission === 'unknown' && !selected.value.includes(scope.repo_id))) return
  selected.value = selected.value.includes(scope.repo_id) ? selected.value.filter((id) => id !== scope.repo_id) : [...selected.value, scope.repo_id]
}

function removeMissing(id: string): void {
  selected.value = selected.value.filter((value) => value !== id)
}

function selectVisible(): void {
  if (busy.value || submitted.value) return
  const ids = visible.value.filter((scope) => scope.permission !== 'unknown' || selected.value.includes(scope.repo_id)).map((scope) => scope.repo_id)
  selected.value = [...new Set([...selected.value, ...ids])]
}

function clearVisible(): void {
  if (busy.value || submitted.value) return
  const shown = new Set(visible.value.map((scope) => scope.repo_id))
  selected.value = selected.value.filter((id) => !shown.has(id))
}

async function save(): Promise<void> {
  if (!canSave.value || props.generation === undefined) return
  busy.value = true
  error.value = null
  try {
    await api.selectScopes({ generation: props.generation, mode: mode.value, repo_ids: mode.value === 'automatic' ? [] : [...selected.value] }, controller.signal)
    if (controller.signal.aborted) return
    submitted.value = true
    emit('saved')
  } catch (failure) {
    if (controller.signal.aborted) return
    if (errorStatus(failure) === 409) {
      error.value = 'The selection could not be saved while data changed or a sync was running. Review it and try again.'
      emit('conflict')
      await load(true)
    } else if (errorStatus(failure) === 400) error.value = 'The selection is no longer valid. Refresh the repository list and try again.'
    else error.value = 'Could not save the selection. Try again.'
  } finally {
    if (!controller.signal.aborted) busy.value = false
  }
}

onMounted(() => { void load() })
onBeforeUnmount(() => controller.abort())
defineExpose({ refresh: () => load() })
</script>

<template>
  <section class="picker" aria-label="Choose repositories">
    <p v-if="error" role="alert">{{ error }} <WlButton size="sm" :disabled="busy" @click="load()">{{ loaded ? 'Refresh list' : 'Retry' }}</WlButton></p>
    <p v-if="generationChanged" role="alert">The connection or selection changed. Refresh the repository list to start again. <WlButton size="sm" :disabled="busy" @click="load()">Refresh list</WlButton></p>
    <div v-if="loading" aria-busy="true">Loading repositories…</div>
    <template v-else>
      <template v-if="initial || currentMode !== 'automatic'">
        <label><input v-model="mode" type="radio" value="selected" :disabled="busy || submitted"> Select repositories</label>
        <label><input v-model="mode" type="radio" value="automatic" :disabled="busy || submitted"> Use automatic coverage</label>
        <p>In automatic mode, My PRs and My Issues can include other repositories.</p>
      </template>
      <p v-if="!initial" class="current-mode" role="status">{{ currentMode === 'automatic' ? 'Automatic coverage is active' : 'Manual selection is active' }}</p>
      <p v-if="!initial && currentMode === 'automatic'" class="current-mode">
        <WlButton size="sm" :disabled="busy || submitted" @click="emit('cancel')">Back to coverage controls</WlButton>
      </p>
      <p v-if="!initial && mode === 'selected'">PRs and issues will come only from selected repositories. Hidden history, pins and snoozes stay saved.</p>
      <p v-if="!initial && mode === 'automatic'">Your previous automatic rules will be restored. Your selection stays saved.</p>
      <template v-if="mode === 'selected'">
        <div class="search">
          <label for="repo-query">Search repositories</label>
          <input id="repo-query" v-model="query" type="search" aria-label="Search repositories" placeholder="Owner or repository name">
        </div>
        <div class="bulk">
          <p>{{ selected.length }} selected</p>
          <WlButton size="sm" :disabled="busy || submitted || !visible.length" @click="selectVisible">Select visible</WlButton>
          <WlButton size="sm" :disabled="busy || submitted || !visible.length" @click="clearVisible">Clear visible</WlButton>
        </div>
        <p v-if="loaded && !scopes.length">{{ initial ? 'No repositories found. You can use automatic coverage.' : 'No repositories found.' }}</p>
        <p v-else-if="!visible.length">No matching repositories.</p>
        <ul v-else class="list repos">
          <li v-for="scope in visible" :key="scope.repo_id">
            <label><input type="checkbox" :checked="selected.includes(scope.repo_id)" :disabled="busy || submitted || (scope.permission === 'unknown' && !selected.includes(scope.repo_id))" @change="toggle(scope)"> {{ scope.full_name }} <span v-if="scope.permission === 'unknown'">(permission unknown)</span></label>
          </li>
        </ul>
        <ul v-if="missing.length" class="list">
          <li v-for="id in missing" :key="id">Unavailable repository {{ id }} <WlButton size="sm" :disabled="busy || submitted" @click="removeMissing(id)">Remove</WlButton></li>
        </ul>
        <p v-if="invalidSelection" role="alert">Remove unavailable repositories or newly unknown permissions before saving.</p>
      </template>
      <p v-if="generation === undefined" role="alert">The selection version is unavailable. Refresh the page and try again.</p>
      <div class="save">
        <WlButton size="sm" :disabled="busy || submitted" @click="initial ? emit('retry') : load()">Refresh repositories</WlButton>
        <WlButton :disabled="!canSave" :loading="busy" @click="save">{{ mode === 'automatic' ? 'Use automatic coverage' : 'Save selection' }}</WlButton>
      </div>
    </template>
  </section>
</template>

<style scoped>
.picker { display: grid; gap: var(--wl-space-12); min-width: 0; }
.picker p { margin: 0; }
.save { display: grid; gap: var(--wl-space-8); }
@media (max-width: 640px) {
  .picker { gap: var(--wl-space-8); }
  .picker .repos { max-height: clamp(120px, 100dvh - 660px, 30dvh); }
}
.bulk { display: flex; flex-wrap: wrap; align-items: center; gap: var(--wl-space-8); }
.list { display: grid; gap: var(--wl-space-8); list-style: none; margin: 0; padding: 0; max-height: min(35dvh, calc(5 * var(--wl-space-64))); overflow-y: auto; overflow-wrap: anywhere; }
.search { display: grid; gap: var(--wl-space-8); min-width: 0; }
.search > label { font-size: var(--wl-text-sm, 0.875rem); color: var(--wl-color-text-muted, var(--prh-muted)); }
.search > input {
  box-sizing: border-box; width: 100%; min-width: 0; min-height: 44px;
  padding: var(--wl-space-8) var(--wl-space-12);
  background: var(--wl-color-surface, var(--prh-surface));
  color: var(--wl-color-text, var(--prh-text));
  border: 1px solid var(--wl-color-border, var(--prh-border));
  border-radius: var(--wl-radius-md, 8px);
  font: inherit;
}
.search > input::placeholder { color: var(--wl-color-text-muted, var(--prh-muted)); }
.search > input:focus-visible {
  outline: 2px solid var(--prh-incoming);
  outline-offset: 1px;
  border-color: var(--wl-color-focus, var(--prh-incoming));
}
.current-mode { display: flex; align-items: center; flex-wrap: wrap; gap: var(--wl-space-8); font-size: var(--wl-text-sm, 0.875rem); color: var(--wl-color-text-muted, var(--prh-muted)); }
label:has(> input[type='radio']) { display: flex; align-items: center; gap: var(--wl-space-8); min-height: 44px; }
.list > li > label { display: flex; align-items: center; gap: var(--wl-space-8); min-height: 44px; }
@media (min-width: 960px) {
  .repos { grid-template-columns: repeat(2, minmax(0, 1fr)); }
}
</style>
