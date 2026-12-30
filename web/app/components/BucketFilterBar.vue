<script setup lang="ts">
import { computed, ref } from 'vue'
import type { BucketCounts, PrState, SavedView } from '../types/api'
import { blockerMeta } from '../composables/useFormat'
import { BLOCKER_KINDS, TABLE_COLUMNS, type BucketKey, type PrFilters } from '../utils/filters'

const props = defineProps<{
  filters: PrFilters
  counts: BucketCounts | null
  repos: readonly string[]
  savedViews: readonly SavedView[]
  hiddenColumns: string[]
}>()

const emit = defineEmits<{
  'update:filters': [filters: PrFilters]
  'update:hiddenColumns': [columns: string[]]
  'apply-view': [view: SavedView]
  'save-view': [name: string]
}>()

const viewName = ref('')
defineExpose({ viewName })

const buckets = computed<{ key: BucketKey; label: string; icon: string; count: number | null }[]>(() => [
  { key: 'attention', label: 'Needs attention', icon: '!', count: props.counts?.needs_attention ?? null },
  { key: 'review', label: 'Review', icon: '◉', count: props.counts?.review ?? null },
  { key: 'ci', label: 'CI failed', icon: '✕', count: props.counts?.ci_failed ?? null },
  { key: 'ready', label: 'Ready', icon: '✓', count: props.counts?.ready_candidate ?? null },
  { key: 'stale', label: 'Stale', icon: '◷', count: props.counts?.stale ?? null },
  { key: 'drafts', label: 'Drafts', icon: '✎', count: props.counts?.drafts ?? null },
  { key: 'pinned', label: 'Pinned', icon: '★', count: props.counts?.pinned ?? null },
  { key: 'unread', label: 'Unread', icon: '●', count: props.counts?.unread ?? null },
])

const stateOptions: { value: PrState; label: string }[] = [
  { value: 'open', label: 'Open' },
  { value: 'merged', label: 'Merged' },
  { value: 'closed', label: 'Closed' },
]
const repoOptions = computed(() => {
  const names = new Set(props.repos)
  if (props.filters.repo) names.add(props.filters.repo)
  return [...names].map((name) => ({ value: name, label: name }))
})
const blockerOptions = BLOCKER_KINDS.map((kind) => ({ value: kind, label: blockerMeta(kind).label }))
const viewOptions = computed(() => props.savedViews.map((view) => ({ value: view.id, label: view.name })))

const showFilters = ref(false)
const activeFilterCount = computed(() => {
  let count = 0
  if (props.filters.bucket) count++
  if (props.filters.repo) count++
  if (props.filters.blocker) count++
  if (props.filters.state !== 'open') count++
  if (props.filters.snoozed) count++
  return count
})

function patch(change: Partial<PrFilters>): void {
  emit('update:filters', { ...props.filters, ...change })
}

function toggleBucket(key: BucketKey): void {
  patch({ bucket: props.filters.bucket === key ? null : key, blocker: null })
}

function onState(value: unknown): void {
  if (value === 'open' || value === 'merged' || value === 'closed') patch({ state: value })
}

function onRepo(value: unknown): void {
  patch({ repo: typeof value === 'string' ? value : '' })
}

function onBlocker(value: unknown): void {
  const blocker = BLOCKER_KINDS.find((kind) => kind === value) ?? null
  patch({ blocker, bucket: null })
}

function onSavedView(value: unknown): void {
  const view = props.savedViews.find((item) => item.id === value)
  if (view) emit('apply-view', view)
}

function toggleColumn(key: string): void {
  const hidden = props.hiddenColumns
  emit('update:hiddenColumns', hidden.includes(key) ? hidden.filter((k) => k !== key) : [...hidden, key])
}

function save(): void {
  const name = viewName.value.trim()
  if (!name) return
  emit('save-view', name)
  viewName.value = ''
}
</script>

<template>
  <section class="bar" aria-label="Filters">
    <div class="bar-main">
      <WlInput
        class="search"
        size="sm"
        clearable
        placeholder="Search PRs, #number, repo, author"
        title="Search by repository, number, title, author, label or issue"
        aria-label="Search pull requests"
        :model-value="filters.q"
        @update:model-value="(value: string) => patch({ q: value })"
      />
      <div class="filters-disclosure" :class="{ expanded: showFilters }">
        <button type="button" class="filters-summary" :aria-expanded="showFilters" @click="showFilters = !showFilters" :aria-label="activeFilterCount ? `Filters, ${activeFilterCount} active` : 'Filters'">
          Filters<span v-if="activeFilterCount" class="filters-badge" aria-hidden="true">{{ activeFilterCount }}</span>
        </button>
        <div class="filters-content">
          <div class="buckets">
            <button
              v-for="bucket in buckets"
              :key="bucket.key"
              type="button"
              class="bucket"
              :data-bucket="bucket.key"
              :aria-pressed="filters.bucket === bucket.key"
              @click="toggleBucket(bucket.key)"
            >
              <span aria-hidden="true">{{ bucket.icon }}</span>
              <span>{{ bucket.label }}</span>
              <strong v-if="bucket.count !== null">{{ bucket.count }}</strong>
            </button>
          </div>

          <div class="controls">
            <WlSelect
              size="sm" clearable filter placeholder="All repositories" aria-label="Repository"
              :options="repoOptions" option-label="label" option-value="value"
              :model-value="filters.repo || null"
              @update:model-value="onRepo"
            />
            <WlSegmented size="sm" aria-label="State" :options="stateOptions" :model-value="filters.state" @update:model-value="onState" />
            <WlSelect
              size="sm" clearable placeholder="Any blocker" aria-label="Blocker"
              :options="blockerOptions" option-label="label" option-value="value"
              :model-value="filters.blocker"
              @update:model-value="onBlocker"
            />
            <details class="columns" name="pr-options">
              <summary>Columns</summary>
              <div class="menu">
                <label v-for="column in TABLE_COLUMNS" :key="column.key">
                  <input
                    type="checkbox"
                    :checked="!hiddenColumns.includes(column.key)"
                    :disabled="column.key === 'repo_pr'"
                    @change="toggleColumn(column.key)"
                  >
                  {{ column.label }}
                </label>
              </div>
            </details>
            <WlSwitch size="sm" :model-value="filters.snoozed" @update:model-value="(value: boolean) => patch({ snoozed: value })">
              Snoozed only
            </WlSwitch>
            <details class="saved" name="pr-options">
              <summary>Views</summary>
              <div class="saved-controls">
                <WlSelect
                  size="sm" placeholder="Saved views" aria-label="Saved views"
                  :options="viewOptions" option-label="label" option-value="value"
                  :model-value="null"
                  @update:model-value="onSavedView"
                />
                <WlInput v-model="viewName" size="sm" placeholder="View name" aria-label="New view name" @keydown.enter="save" />
                <WlButton size="sm" :disabled="!viewName.trim()" @click="save">Save current view</WlButton>
              </div>
            </details>
          </div>
        </div>
      </div>
    </div>
  </section>
</template>

<style scoped>
.bar { display: grid; gap: 8px; padding: 10px 16px; }
.bar-main { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.buckets, .controls { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.bucket { display: inline-flex; gap: 6px; align-items: center; padding: 6px 12px; background: var(--prh-surface); color: var(--prh-text); border: 1px solid var(--prh-border-control); border-radius: 8px; cursor: pointer; }
.bucket:hover { background: var(--wl-bg-hover); }
.bucket[aria-pressed='true'] { background: color-mix(in srgb, var(--queue-color, var(--prh-incoming)) 12%, var(--prh-surface)); border-color: var(--prh-text); box-shadow: inset 0 0 0 1px var(--prh-text); }
.search { flex: 1 1 280px; }
.filters-disclosure { display: contents; }
.controls { --wl-segmented-shadow: inset 0 0 0 1px var(--prh-border-control), inset 0 -2px var(--prh-text); }
.filters-summary { display: none; }
.filters-content { display: contents; }
.filters-badge { display: inline-flex; align-items: center; justify-content: center; min-width: 18px; height: 18px; margin-left: 4px; padding: 0 5px; font-size: 11px; font-weight: 700; line-height: 1; background: var(--h-accent-fill); color: var(--h-accent-ink); border-radius: 9px; }
.columns, .saved { position: relative; font-size: 13px; }
.columns summary, .saved summary { cursor: pointer; list-style: none; padding: 4px 10px; min-height: 32px; display: inline-flex; align-items: center; gap: 6px; background: var(--prh-surface); color: var(--prh-text); border: 1px solid var(--prh-border-control); border-radius: var(--wl-radius, 8px); }
.columns summary::-webkit-details-marker, .saved summary::-webkit-details-marker { display: none; }
.columns summary::after, .saved summary::after { content: '▾'; font-size: 11px; color: var(--prh-muted); }
.columns[open] summary::after, .saved[open] summary::after { content: '▴'; }
.columns summary:hover, .saved summary:hover { background: var(--wl-bg-hover); }
.saved-controls { display: grid; min-width: 0; gap: var(--wl-space-8); padding: var(--wl-space-12); background: var(--wl-bg-raised); border: 1px solid var(--prh-border); border-radius: var(--wl-radius); }
.bucket strong { font-family: var(--font-mono); font-variant-numeric: tabular-nums; }
.bucket[data-bucket="ci"] strong { color: var(--prh-fail); }
.bucket[data-bucket="ready"] strong { color: var(--prh-pass); }
.bucket[data-bucket="attention"] strong { color: var(--prh-warn); }

.menu { position: absolute; right: 0; z-index: 20; display: grid; gap: 4px; padding: 10px; white-space: nowrap; background: var(--wl-bg-raised); color: var(--wl-text); border: 1px solid var(--prh-border); border-radius: 8px; }

@media (min-width: 641px) {
  .controls { display: contents; }
  .columns, .saved { margin-inline-start: auto; }
  .saved-controls { position: absolute; z-index: 20; top: 100%; right: 0; width: min(320px, 88vw); }
  .controls > :deep(.wl-select) { min-width: 0; flex: 1 1 160px; }
  .search { flex: 2 1 220px; }
  .buckets { order: -1; flex-basis: 100%; }
}

@media (max-width: 767px) {
  .columns { display: none; }
}

@media (max-width: 640px) {
  .bar { padding: 8px 12px; }
  .bar-main { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: var(--wl-space-8); }
  .search { flex: 1 1 auto; min-width: 0; }
  .filters-content { grid-column: 1 / -1; }
  .filters-summary {
    display: inline-flex; align-items: center; gap: 2px; padding: 6px 12px;
    font-size: 13px; cursor: pointer; list-style: none;
    background: var(--prh-surface); color: var(--prh-text);
    border: 1px solid var(--prh-border-control);
    border-radius: 8px;
  }
  .filters-summary:hover { background: var(--wl-bg-hover); }
  .filters-disclosure > .filters-content { display: none; }
  .filters-disclosure.expanded > .filters-content { display: grid; gap: 8px; padding-top: 8px; }
  .buckets { flex-basis: 100%; }
  .bucket { padding: 5px 10px; font-size: 13px; }
  .controls { gap: 6px; }
  .saved[open] { width: 100%; }
}

@media (forced-colors: active) {
  .bucket[aria-pressed='true'] { background: Highlight; color: HighlightText; border-color: Highlight; box-shadow: none; forced-color-adjust: none; }
}
</style>
