<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { errorStatus, usePrApi } from '../composables/usePrApi'
import { formatRelativeTime } from '../composables/useFormat'
import type { IssueCounts, IssueItem, IssueQuery } from '../types/issues'
import { issueFilters, type IssueFilters } from '../types/issues'
import type { PrView, SavedView } from '../types/api'
import IssueDrawer from './IssueDrawer.vue'

const props = defineProps<{
  view: PrView
  revision: number
  analyticsOpen: boolean
  blocked: boolean
  issueId: string | null
  restoreCount?: number
  savedViews?: SavedView[]
}>()
const emit = defineEmits<{
  select: [id: string | null]
  saveView: [name: string, filters: IssueFilters]
  applyView: [view: SavedView]
  counts: [value: { maintainer?: number; mine?: number }]
  loaded: []
}>()

const api = usePrApi()
const PAGE = 50

const rows = ref<IssueItem[]>([])
const filters = defineModel<IssueFilters>('filters', { default: () => issueFilters() })
const q = ref(filters.value.q)
const viewName = ref('')
function field<K extends keyof IssueFilters>(key: K) {
  return computed({
    get: () => filters.value[key],
    set: (value: IssueFilters[K]) => { filters.value = { ...filters.value, [key]: value } },
  })
}
const state = field('state')
const bucket = field('bucket')
const repo = field('repo')
const label = field('label')

function saveCurrent() {
  const name = viewName.value.trim()
  if (!name) return
  emit('saveView', name, { ...filters.value, q: q.value })
  viewName.value = ''
}

function pick(event: Event) {
  const target = event.target as HTMLSelectElement
  const saved = props.savedViews?.find(entry => entry.id === target.value)
  if (saved) emit('applyView', saved)
  target.value = ''
}

const covered = ref(false)
const next = ref<number | null>(null)
const total = ref(0)
const repos = ref<string[]>([])
const labels = ref<string[]>([])
const counts = ref<IssueCounts>({ open: 0, closed: 0, attention: 0, assigned: 0, unassigned: 0, stale: 0, unread: 0, pinned: 0, snoozed: 0 })
const loading = ref(false)
const error = ref('')
const filtersOpen = ref(false)
const active = ref(-1)
const rowEls: HTMLElement[] = []
defineExpose({ loadedCount: computed(() => rows.value.length), loading, viewName })

const query = computed<IssueQuery>(() => ({
  view: props.view,
  state: state.value,
  q: filters.value.q || undefined,
  repo: repo.value || undefined,
  label: label.value || undefined,
  bucket: bucket.value || undefined,
  limit: PAGE,
}))


const buckets = computed(() => [
  { value: 'attention', label: `Needs attention (${counts.value.attention})` },
  { value: 'unread', label: `Unread (${counts.value.unread})` },
  { value: 'assigned', label: `Assigned to me (${counts.value.assigned})` },
  { value: 'unassigned', label: `Unassigned (${counts.value.unassigned})` },
  { value: 'stale', label: `Stale (${counts.value.stale})` },
  { value: 'pinned', label: `Pinned (${counts.value.pinned})` },
  { value: 'snoozed', label: `Snoozed (${counts.value.snoozed})` },
])

const stats = computed(() => [
  { label: 'Open', value: counts.value.open },
  { label: 'Closed', value: counts.value.closed },
  { label: 'Attention', value: counts.value.attention },
  { label: 'Assigned to me', value: counts.value.assigned },
  { label: 'Unassigned', value: counts.value.unassigned },
  { label: 'Stale', value: counts.value.stale },
  { label: 'Unread', value: counts.value.unread },
  { label: 'Pinned', value: counts.value.pinned },
  { label: 'Snoozed', value: counts.value.snoozed },
])

let ctrl: AbortController | null = null
let seq = 0
let timer: ReturnType<typeof setTimeout> | undefined
let queryKey = ''
let loadedPages = 0
let activeId: string | null = null
let pendingRow: ReturnType<typeof visibleRow> = null

function visibleRow() {
  const hasFocus = active.value >= 0 && rowEls[active.value] === document.activeElement
  const index = hasFocus ? active.value : rowEls.findIndex(el => {
    const rect = el?.getBoundingClientRect()
    return rect && rect.bottom > 0 && rect.top < window.innerHeight
  })
  const item = rows.value[index]
  const row = rowEls[index]
  return item && row ? { id: item.id, top: row.getBoundingClientRect().top, y: window.scrollY, focus: hasFocus, source: hasFocus ? null : document.activeElement } : null
}

function clearResults(): void {
  rows.value = []
  rowEls.length = 0
  active.value = -1
  next.value = null
  total.value = 0
  repos.value = []
  labels.value = []
  counts.value = { open: 0, closed: 0, attention: 0, assigned: 0, unassigned: 0, stale: 0, unread: 0, pinned: 0, snoozed: 0 }
  covered.value = false
  emit('counts', {})
}

async function load(append: boolean): Promise<void> {
  const currentQuery = { ...query.value }
  const key = JSON.stringify(currentQuery)
  const sameQuery = key === queryKey
  if (!sameQuery || append) pendingRow = null
  else if (rows.value.length) pendingRow = visibleRow()
  const wantedPages = Math.ceil((props.restoreCount ?? 0) / PAGE)
  const pagesToLoad = append ? 1 : Math.max(1, wantedPages, sameQuery ? loadedPages : 0)
  if (!sameQuery) {
    if (queryKey && props.issueId) emit('select', null)
    activeId = queryKey ? null : props.issueId
    queryKey = key
    loadedPages = 0
  }
  const cursor = append ? next.value : null
  ctrl?.abort()
  const mine = ++seq
  const ac = new AbortController()
  ctrl = ac
  if (!append) clearResults()
  loading.value = true
  error.value = ''
  try {
    const items: IssueItem[] = []
    let nextCursor = cursor
    let pageCount = 0
    let page
    do {
      const previousCursor = nextCursor
      page = await api.listIssues({ ...currentQuery, cursor: nextCursor ?? undefined }, ac.signal)
      if (mine !== seq) return
      items.push(...page.items)
      pageCount++
      nextCursor = page.next_cursor
      if (nextCursor !== null && previousCursor !== null && nextCursor <= previousCursor) throw new Error('Invalid issue cursor')
    } while (pageCount < pagesToLoad && nextCursor !== null)
    rows.value = append ? [...rows.value, ...items] : items
    rowEls.length = rows.value.length
    active.value = activeId ? rows.value.findIndex(item => item.id === activeId) : -1
    if (active.value < 0) activeId = null
    loadedPages = append ? loadedPages + pageCount : pageCount
    total.value = page.total
    next.value = page.next_cursor
    repos.value = page.repos
    labels.value = page.labels
    counts.value = page.counts
    covered.value = page.complete
    emit('loaded')
    emit('counts', {
      maintainer: page.complete || page.maintainer_open ? page.maintainer_open : undefined,
      mine: page.complete || page.mine_open ? page.mine_open : undefined,
    })
    const previous = pendingRow
    pendingRow = null
    if (previous) {
      await nextTick()
      if (mine !== seq) return
      if (document.activeElement !== document.body && document.activeElement !== previous.source) return
      const row = rowEls[rows.value.findIndex(item => item.id === previous.id)]
      if (!row) return window.scrollTo({ top: previous.y, behavior: 'instant' })
      if (previous.focus && !props.issueId && !props.blocked) row.focus({ preventScroll: true })
      const delta = row.getBoundingClientRect().top - previous.top
      if (delta) window.scrollBy(0, delta)
    }
  } catch (e) {
    if (mine !== seq || (e instanceof DOMException && e.name === 'AbortError')) return
    pendingRow = null
    const status = errorStatus(e)
    if (append && (status === null || status === 429 || status >= 500)) {
      error.value = 'Could not load more issues.'
      return
    }
    clearResults()
    activeId = null
    loadedPages = 0
    error.value = 'Could not load issues.'
  } finally {
    if (mine === seq) loading.value = false
  }
}

function reload(): void { void load(false) }
function loadMore(): void { if (next.value !== null && !loading.value) void load(true) }
function select(item: IssueItem): void {
  activeId = item.id
  active.value = rows.value.findIndex(row => row.id === item.id)
  emit('select', item.id)
}
function setRow(el: unknown, index: number): void { if (el instanceof HTMLElement) rowEls[index] = el }
async function focusActive(): Promise<void> {
  await nextTick()
  rowEls[active.value]?.focus()
  rowEls[active.value]?.scrollIntoView?.({ block: 'nearest' })
}

watch(q, (value) => {
  if (timer) clearTimeout(timer)
  if (value !== filters.value.q) {
    timer = setTimeout(() => { filters.value = { ...filters.value, q: value } }, 250)
  }
})
watch(filters, (updated) => {
  clearTimeout(timer)
  q.value = updated.q
})
watch([filters, () => props.view, () => props.revision], reload, { immediate: true })
watch(() => props.issueId, (id, previous) => {
  if (!id && previous && !props.blocked) void focusActive()
})

function onKey(event: KeyboardEvent): void {
  if (props.blocked || event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey) return
  const target = event.target
  if (target instanceof HTMLElement && (target.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(target.tagName))) return
  if (props.issueId) {
    if (event.key === 'Escape') {
      event.preventDefault()
      emit('select', null)
    }
    return
  }
  if (target instanceof HTMLElement && target.closest('[role="dialog"], dialog[open]')) return
  if (event.key === 'j' || event.key === 'k') {
    if (!rows.value.length) return
    event.preventDefault()
    const step = event.key === 'j' ? 1 : -1
    active.value = Math.min(rows.value.length - 1, Math.max(0, active.value + step))
    activeId = rows.value[active.value]?.id ?? null
    void focusActive()
  } else if (event.key === 'Enter') {
    const item = rows.value[active.value]
    const interactive = target instanceof HTMLElement && target.closest('a,button,summary')
    if (item && (!interactive || interactive === rowEls[active.value])) {
      event.preventDefault()
      select(item)
    }
  }
}

onMounted(() => window.addEventListener('keydown', onKey))
onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKey)
  seq++
  ctrl?.abort()
  if (timer) clearTimeout(timer)
})
</script>

<template>
  <section class="panel" :class="view" aria-label="Issues">
    <div class="bar">
      <input v-model="q" class="search" type="search" placeholder="Search issues or #number" title="Search by title, repository, number, author, label or assignee" maxlength="128" aria-label="Search issues" />
      <button type="button" class="fold" :aria-expanded="filtersOpen" aria-controls="issue-filters" @click="filtersOpen = !filtersOpen">
        {{ filtersOpen ? 'Hide filters' : 'Filters' }}
      </button>
      <div id="issue-filters" class="filters" :class="{ open: filtersOpen }">
        <select v-model="state" aria-label="State">
          <option value="all">All states</option>
          <option value="open">Open</option>
          <option value="closed">Closed</option>
        </select>
        <select v-model="bucket" aria-label="Bucket">
          <option value="">All issues</option>
          <option v-for="option in buckets" :key="option.value" :value="option.value">{{ option.label }}</option>
        </select>
        <select v-model="repo" aria-label="Repository">
          <option value="">All repositories</option>
          <option v-for="name in repos" :key="name" :value="name">{{ name }}</option>
        </select>
        <select v-model="label" aria-label="Label">
          <option value="">All labels</option>
          <option v-for="name in labels" :key="name" :value="name">{{ name }}</option>
        </select>
        <details class="saved">
          <summary>Views</summary>
          <div class="saved-controls">
            <select aria-label="Saved issue views" value="" @change="pick">
              <option value="">Saved issue views</option>
              <option v-for="entry in savedViews" :key="entry.id" :value="entry.id">{{ entry.name }}</option>
            </select>
            <input v-model="viewName" class="search" aria-label="Issue view name" placeholder="View name" maxlength="80" @keydown.enter="saveCurrent">
            <WlButton size="sm" :disabled="!viewName.trim()" @click="saveCurrent">Save view</WlButton>
          </div>
        </details>
      </div>
    </div>

    <div v-if="analyticsOpen && !loading && !error" class="stats" aria-label="Issue analytics">
      <span v-for="stat in stats" :key="stat.label" class="stat"><b>{{ stat.value }}</b> {{ stat.label }}</span>
      <span class="stat muted">{{ total }} matching · {{ rows.length }} loaded</span>
    </div>

    <p v-if="error" class="alert" role="alert">✕ {{ error }} <button type="button" @click="next !== null ? loadMore() : reload()">Retry</button></p>

    <p v-if="loading && !rows.length" aria-busy="true" role="status">Loading issues…</p>
    <p v-else-if="!error && !covered && !loading" role="status" class="notice">Issue coverage is incomplete. Some issues may be missing.</p>
    <ul class="list">
      <li v-for="(item, index) in rows" :key="item.id">
        <button :ref="(el) => setRow(el, index)" type="button" class="row" :data-row-id="item.id" :class="{ active: item.id === props.issueId || active === index }" @focus="active = index; activeId = item.id" @click="select(item)">
          <span class="line">
            <span class="mono">{{ item.repo_full_name }} #{{ item.number }}</span>
            <span v-if="item.state === 'closed'" class="chip">Closed</span>
            <span v-if="item.pinned" class="chip">Pinned</span>
            <span v-if="item.snoozed_until" class="chip">Snoozed</span>
            <span v-if="item.unread" class="chip unread">Unread</span>
            <span v-if="item.stale" class="chip warn">Stale</span>
            <span v-if="item.locked" class="chip">Locked</span>
          </span>
          <span class="line title">{{ item.title }}</span>
          <span class="line">
            <span v-if="item.labels.length" class="tags">{{ item.labels.join(', ') }}</span>
            <span v-if="item.milestone" class="muted">Milestone: {{ item.milestone }}</span>
          </span>
          <span class="line muted">
            <span class="person">Opened by <span class="mono">{{ item.author ?? 'unknown' }}</span></span>
            <span class="person">Assigned to {{ item.assignees.join(', ') || 'no one' }}</span>
            <span>{{ item.comments_count }} {{ item.comments_count === 1 ? 'comment' : 'comments' }}</span>
            <span>{{ formatRelativeTime(item.updated_at) }}</span>
          </span>
        </button>
      </li>
      <li v-if="!rows.length && !loading && !error" class="empty">
        {{ covered ? 'No issues match these filters' : 'No matching issues are available locally.' }}
      </li>
    </ul>

    <button v-if="next !== null && !error" type="button" class="more" :disabled="loading" @click="loadMore">
      {{ loading ? 'Loading…' : 'Load more' }}
    </button>
    <p v-else-if="rows.length && covered" class="muted end">End of results</p>
    <IssueDrawer :id="issueId" :revision="revision" @select="emit('select', $event)" @changed="reload" />
  </section>
</template>

<style scoped>
.panel { display: flex; flex-direction: column; gap: 8px; min-width: 0; color: var(--prh-text); }
.bar { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; min-width: 0; }
.search { flex: 1 1 220px; min-width: 0; padding: 6px 10px; min-height: 32px; background: var(--prh-surface); color: var(--prh-text); border: 1px solid var(--prh-border-control); border-radius: var(--wl-radius, 8px); accent-color: var(--prh-incoming); }
.search::placeholder { color: var(--prh-muted); opacity: 1; }
.fold { padding: 6px 10px; min-height: 32px; background: var(--prh-surface); color: var(--prh-text); border: 1px solid var(--prh-border-control); border-radius: var(--wl-radius, 8px); accent-color: var(--prh-incoming); cursor: pointer; }
.filters { display: none; flex: 1 1 100%; flex-wrap: wrap; gap: 6px; min-width: 0; }
.filters.open { display: flex; }
.filters select { flex: 1 1 140px; min-width: 0; padding: 6px; min-height: 32px; background: var(--prh-surface); color: var(--prh-text); border: 1px solid var(--prh-border-control); border-radius: var(--wl-radius, 8px); accent-color: var(--prh-incoming); white-space: nowrap; text-overflow: ellipsis; }
.saved { align-self: center; position: relative; }
.saved summary { cursor: pointer; font-size: var(--wl-font-label-size, 13px); }
.saved-controls { display: flex; flex-wrap: wrap; gap: var(--wl-space-8); padding: var(--wl-space-12); border-radius: var(--wl-radius, 8px); background: var(--prh-surface); border: 1px solid var(--prh-border); }
.saved-controls .search, .saved-controls select { flex-basis: 100%; }
.stats { display: flex; flex-wrap: wrap; gap: 6px 12px; padding: 8px; background: var(--prh-surface); border: 1px solid var(--prh-border); border-radius: 8px; font-size: 12px; }
.stat b { color: var(--prh-incoming); }
.alert { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin: 0; font-size: 13px; color: var(--prh-fail); }
.alert button { padding: 4px 8px; min-height: 24px; background: none; color: inherit; border: 1px solid currentColor; border-radius: 6px; cursor: pointer; }
.list { display: flex; flex-direction: column; gap: 2px; margin: 0; padding: 0; list-style: none; background: var(--prh-surface); border: 1px solid var(--prh-border); border-radius: 10px; overflow: hidden; }
.row { display: flex; flex-direction: column; gap: 2px; width: 100%; min-width: 0; padding: 6px 8px; text-align: left; background: none; color: inherit; border: 1px solid transparent; border-radius: 8px; cursor: pointer; }
.list li { min-width: 0; border-bottom: 1px solid var(--prh-border); }
.list li:last-child { border-bottom: 0; }
.line { overflow-wrap: anywhere; }
.notice { color: var(--prh-warn); font-size: var(--wl-font-label-size, 13px); margin: 0; }
.row:hover { background: var(--wl-bg-hover); }
.row:focus-visible { outline: 2px solid var(--wl-focus-color, var(--prh-incoming)); outline-offset: -2px; }
.row.active { border-color: var(--prh-incoming); background: var(--wl-bg-hover); box-shadow: inset 3px 0 0 var(--prh-incoming); }
.mine .row.active { border-color: var(--prh-outgoing); box-shadow: inset 3px 0 0 var(--prh-outgoing); }
.line { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 8px; min-width: 0; font-size: 12px; }
.title { font-size: 14px; font-weight: 600; }
.mono { font-family: var(--font-mono); overflow-wrap: anywhere; }
.tags, .person { min-width: 0; overflow-wrap: anywhere; }
.chip { padding: 1px 6px; border: 1px solid var(--prh-border); border-radius: 999px; font-size: 11px; white-space: nowrap; background: var(--wl-bg-soft); color: var(--prh-text); }
.chip.unread { font-weight: 600; }
.chip.warn { color: var(--prh-warn); border-color: var(--prh-warn); }
.muted { color: var(--prh-muted); }
.empty, .end { margin: 4px 0; font-size: 13px; color: var(--prh-muted); }
.more { align-self: flex-start; padding: 6px 12px; min-height: 32px; background: var(--prh-surface); color: var(--prh-text); border: 1px solid var(--prh-border-control); border-radius: var(--wl-radius, 8px); accent-color: var(--prh-incoming); cursor: pointer; }
@media (min-width: 720px) {
  .filters { display: flex; flex: 3 1 540px; }
  .filters > select { flex-basis: 104px; }
  .saved-controls { position: absolute; right: 0; top: 100%; width: min(300px, 85vw); z-index: 1; }
  .row { display: grid; grid-template-columns: minmax(0, 3fr) minmax(0, 2fr); align-items: center; gap: var(--wl-space-4) var(--wl-space-12); padding: var(--wl-space-8); }
  .row .title { grid-row: 2; grid-column: 1; }
  .row .line:nth-child(3), .row .line:nth-child(4) { grid-column: 2; }
  .row .line:nth-child(3) { grid-row: 1; }
  .fold { display: none; }
}
@media (max-width: 430px) {
  .line { font-size: 12px; }
  .title { font-size: 13px; }
  .row { padding: 8px 6px; }
}
@media (forced-colors: active) {
  .row.active { outline: 2px solid Highlight; outline-offset: -2px; }
}
</style>
