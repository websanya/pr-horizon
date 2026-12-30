<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import type { PrListItem } from '../types/api'
import { artifactMeta, blockerMeta, checkMeta, formatRelativeTime, reviewMeta, type UiMeta } from '../composables/useFormat'
import { TABLE_COLUMNS } from '../utils/filters'
import { ROW_HEIGHT, fitColumns, responsiveColumns } from '../utils/tableLayout'
import StatusChip from './StatusChip.vue'

defineProps<{
  items: readonly PrListItem[]
  cursorId: string | null
  loading: boolean
}>()

const emit = defineEmits<{ select: [id: string]; cursor: [id: string] }>()
const hiddenColumns = defineModel<string[]>('hiddenColumns', { required: true })
const sort = ref()
const table = ref<{ scrollToRow: (index: number) => void } | null>(null)
defineExpose({ scrollToRow: (index: number) => table.value?.scrollToRow(index) })

const DUAL: UiMeta = { label: 'Both', icon: 'lucide:users', tone: 'accent' }
const UNREAD: UiMeta = { label: 'Unread', icon: 'lucide:circle-alert', tone: 'accent' }
const DRAFT = blockerMeta('draft')

const shell = ref<HTMLElement | null>(null)
const measured = ref(1260)
const height = ref(320)
let observer: ResizeObserver | undefined

onMounted(() => {
  const node = shell.value
  if (!node) return
  measured.value = Math.round(node.getBoundingClientRect().width)
  height.value = node.clientHeight
  if (typeof ResizeObserver === 'undefined') return
  observer = new ResizeObserver((entries) => {
    height.value = node.clientHeight
    const width = entries[0]?.contentRect.width ?? 0
    if (width > 0) measured.value = Math.round(width)
  })
  observer.observe(node)
})

onBeforeUnmount(() => {
  observer?.disconnect()
  observer = undefined
})

const columns = computed(() => fitColumns(responsiveColumns(measured.value, TABLE_COLUMNS, hiddenColumns.value), measured.value)
  .map(column => ({ ...column, kind: 'virtual' as const })))
const virtual = { rowHeight: ROW_HEIGHT, overscan: 8 }
// Optional meta only when the measured table fits it without starving repo and author.
const roomy = computed(() => measured.value >= 1400)

function detailText(row: PrListItem): string {
  return [
    row.title,
    `${row.repo_full_name} #${row.number}`,
    row.author_login + (row.author_is_bot ? ' (bot)' : ''),
    `+${row.additions}/-${row.deletions} · ${row.changed_files} ${row.changed_files === 1 ? 'file' : 'files'}`,
    `${reviewMeta(row).label} · ${row.unresolved_threads} ${row.unresolved_threads === 1 ? 'open thread' : 'open threads'}`,
    checkMeta(row.check_state).label,
    artifactMeta(row.artifact_freshness).label,
    row.triage.action_label || 'No action suggested',
    formatRelativeTime(row.last_human_activity_at),
    row.is_draft ? 'Draft' : '',
  ].filter(Boolean).join(' · ')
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
  <div ref="shell" class="pr-shell">
    <WlDataTable
      ref="table"
      v-model:hidden-columns="hiddenColumns"
      v-model:sort="sort"
      :value="items"
      :columns="columns"
      row-key="id"
      :virtual="virtual"
      density="compact"
      sticky-header
      :height="height + 'px'"
      aria-label="Pull requests"
      :loading="loading"
      empty-message="No pull requests match these filters"
      @row-click="onRowClick"
    >
      <template #cell-repo_pr="{ row }">
        <div
          class="cell"
          :title="detailText(row)"
        >
          <button
            type="button"
            class="title"
            :data-row-id="row.id"
            :aria-current="cursorId === row.id ? 'true' : undefined"
            :aria-label="`${row.unread ? 'Unread, ' : ''}${row.repo_full_name} #${row.number}: ${row.title}`"
            :title="row.title"
            @focus="emit('cursor', row.id)"
            @click.stop="emit('select', row.id)"
          >
            <span v-if="cursorId === row.id" class="cursor" aria-hidden="true">▸</span>
            <span v-if="row.unread" class="dot" role="img" :aria-label="UNREAD.label"></span>
            <span class="truncate"><strong>{{ row.title }}</strong></span>
          </button>
          <div class="meta">
            <span class="mono repo truncate" :title="row.repo_full_name">{{ row.repo_full_name }}</span>
            <span class="mono num">#{{ row.number }}</span>
            <span v-if="row.pinned" title="Pinned">★</span>
            <span class="muted author truncate">{{ row.author_login }}{{ row.author_is_bot ? ' (bot)' : '' }}</span>
            <StatusChip v-if="row.is_draft && row.triage.primary_blocker !== 'draft'" :meta="DRAFT" />
            <span v-if="roomy && row.labels[0]" class="muted truncate">{{ row.labels[0] }}</span>
            <StatusChip v-if="roomy && row.roles.length > 1" :meta="DUAL" />
          </div>
        </div>
      </template>

      <template #cell-size="{ row }">
        <div class="cell">
          <span class="mono truncate">+{{ row.additions }}/-{{ row.deletions }}</span>
          <span class="muted">{{ row.changed_files }} {{ row.changed_files === 1 ? 'file' : 'files' }}</span>
        </div>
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
        <span v-if="row.artifact_freshness === 'empty'" class="muted" title="No artifacts" role="img" aria-label="No artifacts">–</span>
        <StatusChip v-else :meta="artifactMeta(row.artifact_freshness)" />
      </template>

      <template #cell-issue="{ row }">
        <span v-if="row.issue_count" class="mono">{{ row.issue_count }} linked</span>
        <span v-else class="muted" title="No linked issues" role="img" aria-label="No linked issues">–</span>
      </template>

      <template #cell-dependency="{ row }">
        <span v-if="row.dependency_count" class="mono">{{ row.dependency_count }} linked</span>
        <span v-else class="muted" title="No dependencies" role="img" aria-label="No dependencies">–</span>
      </template>

      <template #cell-activity="{ row }">
        <span class="muted">{{ formatRelativeTime(row.last_human_activity_at ?? row.updated_at) }}</span>
      </template>

      <template #cell-next="{ row }">
        <div class="cell">
          <StatusChip :meta="blockerMeta(row.triage.primary_blocker)" />
          <span class="truncate">{{ row.triage.action_label || 'No action suggested' }}</span>
        </div>
      </template>
    </WlDataTable>
  </div>
</template>

<style scoped>
.pr-shell { min-width: 0; width: 100%; height: max(320px, 60dvh); background: var(--prh-surface); border-top: 1px solid var(--prh-border); }
.cell {
  display: grid; grid-template-columns: minmax(0, 1fr); align-content: center;
  justify-items: start; gap: var(--wl-space-4); min-width: 0; white-space: nowrap;
}
.cell > * { max-width: 100%; }
.meta { display: flex; align-items: center; gap: var(--wl-space-4); min-width: 0; overflow: hidden; }
.meta > .repo { flex: 1 1 auto; }
.meta > .num { flex: 0 0 auto; }
.meta > .author { flex: 0 1 auto; }
.title {
  /* Keep the focused title below the sticky column headings. */
  scroll-margin-block: var(--wl-control-height-md) var(--wl-space-12);
  display: flex; align-items: center; gap: var(--wl-space-4);
  min-width: 0; flex: 1 1 auto; min-height: 24px;
  background: none; border: 0; padding: 0;
  color: inherit; font: inherit; font-weight: 600; cursor: pointer; text-align: left;
}
.title:hover { text-decoration: underline; }
.title:focus-visible { outline: 2px solid currentColor; outline-offset: -1px; }
.truncate { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.cursor { flex-shrink: 0; color: var(--queue-color); }
.dot { flex-shrink: 0; width: 8px; height: 8px; border-radius: 50%; background: var(--queue-color, currentColor); }
.mono { font-family: var(--font-mono); font-size: var(--wl-font-small-size, 0.75rem); }
.muted { color: var(--prh-muted); font-size: var(--wl-font-small-size, 0.75rem); overflow: hidden; text-overflow: ellipsis; }
</style>
