<script setup lang="ts">
import { ref } from 'vue'
import type { PrListItem } from '../types/api'
import {
  artifactMeta, blockerMeta, checkMeta, formatRelativeTime, type UiMeta,
} from '../composables/useFormat'
import { TABLE_COLUMNS } from '../utils/filters'
import StatusChip from './StatusChip.vue'

defineProps<{
  items: readonly PrListItem[]
  cursorId: string | null
  loading: boolean
}>()

const emit = defineEmits<{ select: [id: string] }>()
const hiddenColumns = defineModel<string[]>('hiddenColumns', { required: true })
const sort = ref()

const columns = TABLE_COLUMNS.map((column) => ({
  key: column.key,
  label: column.label,
  kind: 'virtual' as const,
  width: column.width,
}))

const DUAL: UiMeta = { label: 'Both', icon: 'lucide:users', tone: 'accent' }
const UNREAD: UiMeta = { label: 'Unread', icon: 'lucide:circle-alert', tone: 'accent' }
const DRAFT = blockerMeta('draft')

function reviewMeta(pr: PrListItem): UiMeta {
  if (pr.changes_requested > 0) return blockerMeta('changes_requested')
  if (pr.approvals > 0) return { label: `${pr.approvals} approved`, icon: 'lucide:circle-check', tone: 'success' }
  return { label: 'No decision', icon: 'lucide:eye', tone: 'neutral' }
}

function onRowClick(detail: object): void {
  if (!('row' in detail)) return
  const row = detail.row
  if (typeof row === 'object' && row !== null && 'id' in row && typeof row.id === 'string') {
    emit('select', row.id)
  }
}
</script>

<template>
  <WlDataTable
    v-model:hidden-columns="hiddenColumns"
    v-model:sort="sort"
    :value="items"
    :columns="columns"
    row-key="id"
    :virtual="{ rowHeight: 40, overscan: 12 }"
    density="compact"
    sticky-header
    resizable-columns
    height="calc(100dvh - 260px)"
    aria-label="Pull requests"
    :loading="loading"
    empty-message="No pull requests match these filters"
    @row-click="onRowClick"
  >
    <template #cell-repo_pr="{ row }">
      <div class="cell" :aria-current="cursorId === row.id ? 'true' : undefined">
        <span v-if="cursorId === row.id" aria-hidden="true">▸</span>
        <StatusChip v-if="row.unread" :meta="UNREAD" />
        <button type="button" class="title" :title="row.title" @click.stop="emit('select', row.id)">
          <span class="mono">{{ row.repo_full_name }} #{{ row.number }}</span> {{ row.title }}
        </button>
        <span class="muted">{{ row.author_login }}{{ row.author_is_bot ? ' (bot)' : '' }}</span>
        <StatusChip v-if="row.is_draft" :meta="DRAFT" />
        <WlTag v-if="row.labels[0]" size="sm" density="compact" icon="lucide:tag">{{ row.labels[0] }}</WlTag>
        <StatusChip v-if="row.roles.length > 1" :meta="DUAL" />
      </div>
    </template>
    <template #cell-size="{ row }">
      <span class="mono">+{{ row.additions }}/-{{ row.deletions }} · {{ row.changed_files }}f</span>
    </template>
    <template #cell-review="{ row }">
      <div class="cell">
        <StatusChip :meta="reviewMeta(row)" />
        <span class="muted">{{ row.unresolved_threads }} open</span>
      </div>
    </template>
    <template #cell-ci="{ row }">
      <StatusChip :meta="checkMeta(row.check_state)" />
    </template>
    <template #cell-evidence="{ row }">
      <StatusChip :meta="artifactMeta(row.artifact_freshness)" />
    </template>
    <template #cell-issue="{ row }">
      <span v-if="row.issue_count" class="mono">{{ row.issue_count }} linked</span>
      <span v-else class="muted">No links</span>
    </template>
    <template #cell-dependency="{ row }">
      <span v-if="row.dependency_count" class="mono">{{ row.dependency_count }} linked</span>
      <span v-else class="muted">None found</span>
    </template>
    <template #cell-activity="{ row }">
      <span class="muted">
        Human {{ formatRelativeTime(row.last_human_activity_at) }}, any {{ formatRelativeTime(row.last_activity_at ?? row.updated_at) }}
      </span>
    </template>
    <template #cell-next="{ row }">
      <div class="cell">
        <StatusChip :meta="blockerMeta(row.triage.primary_blocker)" />
        <span>{{ row.triage.action_label || 'No action suggested' }}</span>
      </div>
    </template>
  </WlDataTable>
</template>

<style scoped>
.cell { display: flex; align-items: center; gap: 6px; min-width: 0; white-space: nowrap; overflow: hidden; }
.cell > :not(.title) { flex-shrink: 0; }
.title { flex: 1 1 160px; min-width: 120px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; background: none; border: 0; padding: 0; color: inherit; font: inherit; cursor: pointer; text-align: left; }
.mono { font-family: var(--prh-mono, ui-monospace, monospace); font-size: 12px; }
.muted { opacity: 0.72; font-size: 12px; }
</style>
