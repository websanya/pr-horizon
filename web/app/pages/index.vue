<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import type {
  BucketCounts, MeResponse, PrDetailResponse, PrListItem, PrListResponse,
  PrState, PrView, SavedView, SyncStatusEvent,
} from '../types/api'
import { usePrApi } from '../composables/usePrApi'
import { useTheme } from '../composables/useTheme'
import {
  BLOCKER_KINDS, BUCKET_KEYS, defaultFilters, fromParams, toParams, type PrFilters,
} from '../utils/filters'
import { loadSavedViews, storeSavedViews } from '../utils/savedViews'
import { parseSyncEvent } from '../utils/sync'
import AppHeader from '../components/AppHeader.vue'
import BucketFilterBar from '../components/BucketFilterBar.vue'
import PrTableDesktop from '../components/PrTableDesktop.vue'
import PrCardListMobile from '../components/PrCardListMobile.vue'
import PrDetailDrawer from '../components/PrDetailDrawer.vue'
import ScopesDialog from '../components/ScopesDialog.vue'
import AnalyticsPanel from '../components/AnalyticsPanel.vue'
import HorizonCommandPalette from '../components/HorizonCommandPalette.vue'

const api = usePrApi()
const route = useRoute()
const router = useRouter()
const { theme, toggleTheme } = useTheme()

const view = ref<PrView>('maintainer')
const filters = ref<PrFilters>(defaultFilters())
const selectedId = ref<string | null>(null)
const cursorId = ref<string | null>(null)

const items = ref<PrListItem[]>([])
const counts = ref<BucketCounts | null>(null)
const nextCursor = ref<string | null>(null)
const partial = ref(false)
const roleCounts = ref<Partial<Record<PrView, { open: number; needs_attention: number }>>>({})
const me = ref<MeResponse | null>(null)
const repos = ref<string[]>([])
const savedViews = ref<SavedView[]>([])
const hiddenColumns = ref<string[]>([])

const loading = ref(true)
const loadingMore = ref(false)
const listError = ref<string | null>(null)
const actionError = ref<string | null>(null)
const syncRequested = ref(false)
const syncEvent = ref<SyncStatusEvent | null>(null)

const detail = ref<PrDetailResponse | null>(null)
const detailLoading = ref(false)
const detailError = ref<string | null>(null)
const timelineLoading = ref(false)

const scopesOpen = ref(false)
const paletteOpen = ref(false)
const analyticsOpen = ref(false)
const revision = ref(0)
const mobile = ref(false)

const syncing = computed(() => {
  const event = syncEvent.value
  return syncRequested.value || (event !== null && event.total !== null && event.processed < event.total)
})

function queryString(key: string): string {
  const value = route.query[key]
  return typeof value === 'string' ? value : ''
}

function readQuery(): void {
  view.value = queryString('view') === 'mine' ? 'mine' : 'maintainer'
  const state = queryString('state')
  const next: PrFilters = {
    bucket: BUCKET_KEYS.find((k) => k === queryString('bucket')) ?? null,
    q: queryString('q'),
    repo: queryString('repo'),
    state: (['open', 'merged', 'closed'] as PrState[]).find((s) => s === state) ?? 'open',
    blocker: BLOCKER_KINDS.find((k) => k === queryString('blocker')) ?? null,
    snoozed: queryString('snoozed') === '1',
  }
  if (JSON.stringify(next) !== JSON.stringify(filters.value)) filters.value = next
  selectedId.value = queryString('pr') || null
}

function writeQuery(): void {
  const f = filters.value
  const query: Record<string, string> = { view: view.value, state: f.state }
  if (f.bucket) query.bucket = f.bucket
  if (f.q) query.q = f.q
  if (f.repo) query.repo = f.repo
  if (f.blocker) query.blocker = f.blocker
  if (f.snoozed) query.snoozed = '1'
  if (selectedId.value) query.pr = selectedId.value
  void router.replace({ query })
}

readQuery()

let listController: AbortController | null = null

async function loadList(keep: boolean): Promise<void> {
  listController?.abort()
  const current = new AbortController()
  listController = current
  const wanted = keep ? items.value.length : 0
  if (!keep) {
    items.value = []
    nextCursor.value = null
    counts.value = null
    loading.value = true
  }
  try {
    const params = toParams(view.value, filters.value)
    let page: PrListResponse = await api.listPrs(params, current.signal)
    const all = [...page.items]
    while (all.length < wanted && page.next_cursor) {
      page = await api.listPrs({ ...params, cursor: page.next_cursor }, current.signal)
      all.push(...page.items)
    }
    if (current.signal.aborted) return
    items.value = all
    counts.value = page.bucket_counts
    nextCursor.value = page.next_cursor
    partial.value = !page.coverage_complete
    listError.value = null
  } catch {
    if (!current.signal.aborted) listError.value = 'Could not refresh pull requests'
  } finally {
    if (!current.signal.aborted) loading.value = false
  }
}

async function loadMore(): Promise<void> {
  if (!nextCursor.value || loadingMore.value) return
  const controller = listController
  loadingMore.value = true
  try {
    const page = await api.listPrs({ ...toParams(view.value, filters.value), cursor: nextCursor.value }, controller?.signal)
    if (controller !== listController) return
    items.value = [...items.value, ...page.items]
    nextCursor.value = page.next_cursor
  } catch {
    listError.value = 'Could not load more pull requests'
  } finally {
    loadingMore.value = false
  }
}

function roleCount(c: BucketCounts) {
  return { open: c.total_open, needs_attention: c.needs_attention }
}

async function loadHeader(): Promise<void> {
  try {
    const [user, maintainer, mine] = await Promise.all([
      api.getMe(),
      api.listPrs({ view: 'maintainer', limit: 1 }),
      api.listPrs({ view: 'mine', limit: 1 }),
    ])
    me.value = user
    roleCounts.value = { maintainer: roleCount(maintainer.bucket_counts), mine: roleCount(mine.bucket_counts) }
  } catch {
    actionError.value = 'Could not refresh status'
  }
}

async function loadRepos(): Promise<void> {
  try {
    const scopes = await api.getScopes()
    repos.value = scopes.filter((s) => s.included).map((s) => s.full_name)
  } catch {
    actionError.value = 'Could not load repository list'
  }
}

let detailController: AbortController | null = null

async function loadDetail(): Promise<void> {
  detailController?.abort()
  const id = selectedId.value
  detailError.value = null
  if (!id) {
    detail.value = null
    detailLoading.value = false
    return
  }
  const current = new AbortController()
  detailController = current
  if (detail.value?.pr.id !== id) detail.value = null
  detailLoading.value = true
  try {
    const response = await api.getPrDetail(id, view.value, current.signal)
    if (current.signal.aborted) return
    detail.value = response
  } catch {
    if (!current.signal.aborted) detailError.value = 'Could not load this pull request'
  } finally {
    if (!current.signal.aborted) detailLoading.value = false
  }
}

async function loadTimeline(): Promise<void> {
  const current = detail.value
  if (!current?.timeline.next_cursor || timelineLoading.value) return
  timelineLoading.value = true
  try {
    const page = await api.getTimeline(current.pr.id, current.timeline.next_cursor)
    if (detail.value !== current) return
    detail.value = {
      ...current,
      timeline: { items: [...current.timeline.items, ...page.items], next_cursor: page.next_cursor },
    }
  } catch {
    detailError.value = 'Could not load more events'
  } finally {
    timelineLoading.value = false
  }
}

function refreshAll(): void {
  revision.value += 1
  void loadList(true)
  void loadHeader()
  void loadDetail()
}

async function act(run: () => Promise<unknown>): Promise<void> {
  actionError.value = null
  try {
    await run()
    refreshAll()
  } catch {
    actionError.value = 'The action failed. Try again.'
  }
}

function target(): PrListItem | null {
  const id = selectedId.value ?? cursorId.value
  if (!id) return null
  if (selectedId.value !== null && detail.value?.pr.id === id) return detail.value.pr
  return items.value.find((pr) => pr.id === id) ?? null
}

function markSeen(): void {
  const pr = target()
  if (pr) void act(() => api.markSeen(pr.id, pr.version))
}

function setPin(pinned: boolean): void {
  const pr = target()
  if (pr) void act(() => api.setPin(pr.id, pinned))
}

function setSnooze(until: string | null): void {
  const pr = target()
  if (pr) void act(() => api.setSnooze(pr.id, until, pr.version))
}

async function sync(): Promise<void> {
  if (syncing.value) return
  syncRequested.value = true
  actionError.value = null
  try {
    syncEvent.value = await api.triggerSync()
    refreshAll()
  } catch (error) {
    const unavailable = typeof error === 'object' && error !== null && 'statusCode' in error && error.statusCode === 501
    actionError.value = unavailable
      ? 'Live synchronization is not available yet. Nothing was synced.'
      : 'The action failed. Try again.'
  } finally {
    syncRequested.value = false
  }
}

function saveView(name: string): void {
  const next: SavedView[] = [
    ...savedViews.value,
    { id: crypto.randomUUID(), name, params: toParams(view.value, filters.value) },
  ]
  if (storeSavedViews(next)) savedViews.value = next
  else actionError.value = 'Could not save the view'
}

function applyView(saved: SavedView): void {
  view.value = saved.params.view
  filters.value = fromParams(saved.params)
}

function open(id: string): void {
  cursorId.value = id
  selectedId.value = id
}

function onCommand(command: 'maintainer' | 'mine' | 'theme' | 'scopes' | 'analytics' | 'sync'): void {
  if (command === 'maintainer' || command === 'mine') view.value = command
  else if (command === 'theme') toggleTheme()
  else if (command === 'scopes') scopesOpen.value = true
  else if (command === 'analytics') analyticsOpen.value = !analyticsOpen.value
  else void sync()
}

function onScopesChanged(): void {
  void loadRepos()
  refreshAll()
}

function moveCursor(step: number): void {
  if (!items.value.length) return
  const index = items.value.findIndex((pr) => pr.id === cursorId.value)
  const next = index < 0 ? 0 : Math.min(items.value.length - 1, Math.max(0, index + step))
  cursorId.value = items.value[next]?.id ?? null
  if (selectedId.value) selectedId.value = cursorId.value
  if (next >= items.value.length - 3) void loadMore()
}

function onKey(event: KeyboardEvent): void {
  if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
    event.preventDefault()
    paletteOpen.value = !paletteOpen.value
    return
  }
  if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey) return
  if (paletteOpen.value || scopesOpen.value) return
  if (event.key === 'Escape') {
    selectedId.value = null
    return
  }
  const element = event.target instanceof HTMLElement ? event.target : null
  if (element?.closest('input, textarea, select, [contenteditable="true"], [role="combobox"], [role="listbox"]')) return
  if (event.key === '?') {
    event.preventDefault()
    paletteOpen.value = true
  } else if (event.key === 'j') moveCursor(1)
  else if (event.key === 'k') moveCursor(-1)
  else if (event.key === 'Enter' && cursorId.value && !element?.closest('button, a, summary')) open(cursorId.value)
  else if (event.key === 'p') {
    const pr = target()
    if (pr) setPin(!pr.pinned)
  } else if (event.key === 'm') markSeen()
}

let source: EventSource | null = null
let media: MediaQueryList | null = null
let liveTimer: ReturnType<typeof setTimeout> | undefined
let filterTimer: ReturnType<typeof setTimeout> | undefined
let disconnected = false

function invalidate(): void {
  clearTimeout(liveTimer)
  liveTimer = setTimeout(refreshAll, 500)
}

function onMedia(): void {
  mobile.value = media?.matches ?? false
}

const listKey = computed(() => JSON.stringify(toParams(view.value, filters.value)))

watch(listKey, () => {
  cursorId.value = null
  clearTimeout(filterTimer)
  filterTimer = setTimeout(() => { void loadList(false) }, 250)
})
watch([view, filters, selectedId], writeQuery)
watch(() => route.query, () => { if (route.path === '/') readQuery() })
watch([selectedId, view], () => { void loadDetail() })

onMounted(() => {
  media = window.matchMedia('(max-width: 767px)')
  onMedia()
  media.addEventListener('change', onMedia)
  window.addEventListener('keydown', onKey)

  source = new EventSource('/events')
  source.onmessage = (message: MessageEvent<string>) => {
    const event = parseSyncEvent(message.data)
    if (!event) return
    syncEvent.value = event
    invalidate()
  }
  source.addEventListener('resync', () => {
    syncEvent.value = null
    invalidate()
  })
  source.addEventListener('error', () => { disconnected = true })
  source.addEventListener('open', () => {
    if (disconnected) {
      syncEvent.value = null
      invalidate()
    }
    disconnected = false
  })

  savedViews.value = loadSavedViews()
  void loadList(false)
  void loadHeader()
  void loadRepos()
  void loadDetail()
})

onBeforeUnmount(() => {
  source?.close()
  source = null
  media?.removeEventListener('change', onMedia)
  window.removeEventListener('keydown', onKey)
  clearTimeout(liveTimer)
  clearTimeout(filterTimer)
  listController?.abort()
  detailController?.abort()
})
</script>

<template>
  <div>
    <AppHeader
      :view="view"
      :counts="roleCounts"
      :me="me"
      :syncing="syncing"
      :analytics-open="analyticsOpen"
      :dark="theme === 'legato-dark'"
      @update:view="(value: PrView) => (view = value)"
      @sync="sync"
      @scopes="scopesOpen = true"
      @analytics="analyticsOpen = !analyticsOpen"
      @palette="paletteOpen = true"
      @theme="toggleTheme"
    />
    <main>
      <BucketFilterBar
        v-model:filters="filters"
        v-model:hidden-columns="hiddenColumns"
        :counts="counts"
        :repos="repos"
        :saved-views="savedViews"
        @apply-view="applyView"
        @save-view="saveView"
      />

      <div v-if="listError" class="banner" role="alert">
        ✕ {{ listError }}.
        <span v-if="items.length">Showing previously loaded data.</span>
        <WlButton size="sm" @click="loadList(true)">Retry</WlButton>
      </div>
      <div v-if="actionError" class="banner" role="alert">✕ {{ actionError }}</div>
      <div v-if="partial" class="banner" role="status">! Coverage is partial. Some repositories may be missing.</div>

      <div v-if="loading" class="pad" aria-busy="true" aria-label="Loading pull requests">
        <WlSkeleton v-for="n in 8" :key="n" height="32px" />
      </div>
      <PrCardListMobile v-else-if="mobile" :items="items" @select="open" />
      <PrTableDesktop
        v-else
        v-model:hidden-columns="hiddenColumns"
        :items="items"
        :cursor-id="cursorId"
        :loading="false"
        @select="open"
      />
      <div v-if="nextCursor" class="pad">
        <WlButton size="sm" :loading="loadingMore" @click="loadMore">Load more</WlButton>
      </div>

      <AnalyticsPanel v-model:expanded="analyticsOpen" :theme="theme" :revision="revision" />
    </main>

    <PrDetailDrawer
      :visible="selectedId !== null"
      :detail="detail"
      :loading="detailLoading"
      :error="detailError"
      :timeline-loading="timelineLoading"
      @update:visible="(value: boolean) => { if (!value) selectedId = null }"
      @mark-seen="markSeen"
      @pin="setPin"
      @snooze="setSnooze"
      @load-timeline="loadTimeline"
      @open-pr="open"
    />
    <ScopesDialog v-model:visible="scopesOpen" @changed="onScopesChanged" />
    <HorizonCommandPalette v-model:visible="paletteOpen" :items="items" @command="onCommand" @jump="open" />
  </div>
</template>

<style scoped>
.banner { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; margin: 4px 16px; padding: 8px 12px; border: 1px solid color-mix(in srgb, currentColor 35%, transparent); border-radius: 8px; }
.pad { display: grid; gap: 8px; padding: 8px 16px; justify-items: stretch; }
</style>
