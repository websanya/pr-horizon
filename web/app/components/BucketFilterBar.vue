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
      <WlInput
        class="search"
        size="sm"
        clearable
        placeholder="Search repo, #number, title, author, label, issue"
        aria-label="Search pull requests"
        :model-value="filters.q"
        @update:model-value="(value: string) => patch({ q: value })"
      />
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
      <details class="columns">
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
      <WlSelect
        size="sm" placeholder="Saved views" aria-label="Saved views"
        :options="viewOptions" option-label="label" option-value="value"
        :model-value="null"
        @update:model-value="onSavedView"
      />
      <WlInput v-model="viewName" size="sm" placeholder="View name" aria-label="New view name" @keydown.enter="save" />
      <WlButton size="sm" :disabled="!viewName.trim()" @click="save">Save current view</WlButton>
    </div>
  </section>
</template>

<style scoped>
.bar { display: grid; gap: 8px; padding: 10px 16px; }
.buckets, .controls { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.bucket { display: inline-flex; gap: 6px; align-items: center; padding: 6px 12px; background: none; color: inherit; border: 1px solid color-mix(in srgb, currentColor 22%, transparent); border-radius: 8px; cursor: pointer; }
.bucket[aria-pressed='true'] { border-color: currentColor; box-shadow: inset 0 0 0 1px currentColor; }
.search { flex: 1 1 280px; }
.columns { position: relative; font-size: 13px; }
.columns summary { cursor: pointer; }
.menu { position: absolute; right: 0; z-index: 20; display: grid; gap: 4px; padding: 10px; white-space: nowrap; background: var(--wl-bg-raised); color: var(--wl-text); border: 1px solid var(--wl-border); border-radius: 8px; }
</style>
