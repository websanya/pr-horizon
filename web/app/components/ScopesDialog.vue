<script setup lang="ts">
import { ref, watch } from 'vue'
import type { ScopeItem, ScopeReason, UpdateScopeRequest } from '../types/api'
import { formatRelativeTime, type UiMeta } from '../composables/useFormat'
import { usePrApi } from '../composables/usePrApi'
import StatusChip from './StatusChip.vue'
import RepositoryPicker from './RepositoryPicker.vue'

const props = defineProps<{ visible: boolean, selectedMode?: boolean, generation?: number }>()
const emit = defineEmits<{ 'update:visible': [visible: boolean]; changed: []; conflict: [] }>()

const api = usePrApi()
const scopes = ref<ScopeItem[]>([])
const loading = ref(false)
const busy = ref<string | null>(null)
const error = ref<string | null>(null)
const picking = ref(false)

async function load(): Promise<void> {
  loading.value = true
  error.value = null
  try {
    scopes.value = await api.getScopes()
  } catch {
    error.value = 'Could not load repositories'
  } finally {
    loading.value = false
  }
}

watch(() => props.visible, (open) => { if (open) { picking.value = false; if (!props.selectedMode) void load() } }, { immediate: true })

async function update(scope: ScopeItem, change: UpdateScopeRequest): Promise<void> {
  busy.value = scope.repo_id
  error.value = null
  try {
    await api.updateScope(scope.repo_id, change)
    emit('changed')
    scopes.value = await api.getScopes()
  } catch {
    error.value = `Could not update ${scope.full_name}`
  } finally {
    busy.value = null
  }
}

const REASONS: Record<ScopeReason, string> = {
  owned: 'Owned',
  admin: 'Admin',
  maintain: 'Maintain',
  write_opt_in: 'Write opt in',
  manual: 'Manual',
  triage: 'Triage only',
  read: 'Read only',
  excluded: 'Excluded',
}

function permissionMeta(scope: ScopeItem): UiMeta {
  const unknown = scope.permission === 'unknown'
  return {
    label: scope.permission.toUpperCase(),
    icon: unknown ? 'lucide:circle-help' : 'lucide:circle-check',
    tone: unknown ? 'warning' : 'neutral',
  }
}

function reasonMeta(scope: ScopeItem): UiMeta {
  return {
    label: REASONS[scope.reason] ?? 'Reason unknown',
    icon: scope.included ? 'lucide:circle-check' : 'lucide:circle-minus',
    tone: scope.included ? 'accent' : 'neutral',
  }
}

function coverageMeta(scope: ScopeItem): UiMeta {
  return { label: `Checked ${formatRelativeTime(scope.checked_at)}`, icon: 'lucide:circle-check', tone: 'success' }
}

const ARCHIVED: UiMeta = { label: 'Archived', icon: 'lucide:archive', tone: 'warning' }
</script>

<template>
  <WlDialog
    :visible="visible"
    header="Repository scopes"
    size="lg"
    @update:visible="(value: boolean) => emit('update:visible', value)"
  >
    <RepositoryPicker v-if="visible && (selectedMode || picking)" :initial="false" :generation="generation" :current-mode="selectedMode ? 'selected' : 'automatic'" @saved="emit('changed'); emit('update:visible', false)" @cancel="picking = false" @conflict="emit('conflict')" />
    <template v-else-if="!selectedMode">
    <div v-if="generation !== undefined" class="mode">
      <strong>Automatic coverage</strong>
      <WlButton size="sm" :disabled="busy !== null" @click="picking = true">Choose repositories</WlButton>
    </div>
    <p v-if="error" role="alert">✕ {{ error }}</p>
    <div v-if="loading" aria-busy="true"><WlSkeleton :lines="6" /></div>
    <WlEmpty v-else-if="!scopes.length" title="No repositories" description="Run a sync to discover repositories." />
    <ul v-else>
      <li v-for="scope in scopes" :key="scope.repo_id">
        <strong>{{ scope.full_name }}</strong>
        <StatusChip :meta="permissionMeta(scope)" />
        <StatusChip :meta="reasonMeta(scope)" />
        <StatusChip v-if="scope.is_archived" :meta="ARCHIVED" />
        <StatusChip :meta="coverageMeta(scope)" />
        <span class="muted">{{ scope.visibility }}{{ scope.is_fork ? ', fork' : '' }}</span>
        <span class="muted">Open PRs: {{ scope.open_pr_count }}</span>
        <span class="controls">
          <WlSwitch
            :model-value="scope.included"
            :disabled="busy !== null || scope.permission === 'unknown'"
            :loading="busy === scope.repo_id"
            :aria-label="`Include ${scope.full_name}`"
            @update:model-value="(value: boolean) => update(scope, { included: value })"
          >
            {{ scope.included ? 'Included' : 'Excluded' }}
          </WlSwitch>
          <WlSwitch
            v-if="scope.permission === 'write'"
            :model-value="scope.write_opt_in"
            :disabled="busy !== null"
            :aria-label="`Write opt in for ${scope.full_name}`"
            @update:model-value="(value: boolean) => update(scope, { write_opt_in: value })"
          >
            Write opt in
          </WlSwitch>
          <WlButton
            size="sm"
            :disabled="busy !== null || scope.manual_override === null"
            @click="update(scope, { clear_override: true })"
          >Auto</WlButton>
        </span>
      </li>
    </ul>
    </template>
  </WlDialog>
</template>

<style scoped>
.mode { display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; gap: var(--wl-space-8); padding-bottom: var(--wl-space-12); }
ul { list-style: none; margin: 0; padding: 0; }
li { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; padding: 8px 0; border-bottom: 1px solid color-mix(in srgb, currentColor 14%, transparent); }
.controls { display: flex; gap: 8px; margin-left: auto; }
.muted { opacity: 0.72; font-size: 12px; }
</style>
