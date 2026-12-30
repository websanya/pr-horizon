<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import type {
  AuthStatusResponse, BlockerKind, BucketCounts, MeResponse, PrDetailResponse, PrListItem, PrListResponse,
  PrState, PrView, SavedView, SyncStatusEvent,
} from '../types/api'
import { issueFilters, type IssueFilters } from '../types/issues'
import { errorStatus, hasPendingWrites, setCsrfToken, setUnauthorizedHandler, usePrApi } from '../composables/usePrApi'
import { useTheme } from '../composables/useTheme'
import {
  BLOCKER_KINDS, BUCKET_KEYS, defaultFilters, fromParams, toParams, type PrFilters,
} from '../utils/filters'
import { loadSavedViews, SAVED_VIEWS_KEY, storeSavedViews } from '../utils/savedViews'
import { parseSyncEvent } from '../utils/sync'
import { watchDashboardBuild } from '../utils/dashboardUpdate'
import { captureQueue, focusQueueRow, queueScope, restoreQueue, saveQueue, takeQueue, type QueuePosition } from '../utils/queuePosition'
import { isManifestRegisterUrl } from '../utils/githubManifest'
import AccountDialog from '../components/AccountDialog.vue'
import AppHeader from '../components/AppHeader.vue'
import AuthGate from '../components/AuthGate.vue'
import RepositoryOnboarding from '../components/RepositoryOnboarding.vue'
import BucketFilterBar from '../components/BucketFilterBar.vue'
import PrTableDesktop from '../components/PrTableDesktop.vue'
import PrCardListMobile from '../components/PrCardListMobile.vue'
import PrDetailDrawer from '../components/PrDetailDrawer.vue'
import ScopesDialog from '../components/ScopesDialog.vue'
import AnalyticsPanel from '../components/AnalyticsPanel.vue'
import HorizonCommandPalette from '../components/HorizonCommandPalette.vue'
import IssuesPanel from '../components/IssuesPanel.vue'
import InboxPanel from '../components/InboxPanel.vue'
import IssueDrawer from '../components/IssueDrawer.vue'
import CoverageDiagnostics from '../components/CoverageDiagnostics.vue'

const api = usePrApi()
const route = useRoute()
const router = useRouter()
const { theme, isDark, toggleTheme } = useTheme()

const authStatus = ref<AuthStatusResponse | null>(null)
const authBusy = ref(false)
const authError = ref<string | null>(null)
const oauthError = ref<string | null>(null)
const bootError = ref<string | null>(null)
const accountOpen = ref(false)
const accountBusy = ref(false)
const accountError = ref<string | null>(null)

const view = ref<PrView>('maintainer')
const kind = ref<'inbox' | 'pulls' | 'issues'>('inbox')
const selectedIssueId = ref<string | null>(null)
const issueCounts = ref<{ maintainer?: number; mine?: number }>()
const scopeRevision = ref(0)
const issuesBlocked = computed(() => accountOpen.value || paletteOpen.value || scopesOpen.value)
const issueFilter = ref(issueFilters())
const filters = ref<PrFilters>(defaultFilters())
const selectedId = ref<string | null>(null)
const cursorId = ref<string | null>(null)

const inboxTab = ref<'unread' | 'all'>('unread')
const inboxRepo = ref('')
const inboxQ = ref('')
const inboxUnread = ref<number | null>(null)
const inboxPrView = ref<PrView>('maintainer')
const inboxPanel = ref<InstanceType<typeof InboxPanel> | null>(null)

const items = ref<PrListItem[]>([])
const counts = ref<BucketCounts | null>(null)
const nextCursor = ref<string | null>(null)
const roleCounts = ref<Partial<Record<PrView, { open: number; needs_attention: number }>>>({})
const me = ref<MeResponse | null>(null)
const repos = ref<string[]>([])
const savedViews = ref<SavedView[]>([])
const hiddenColumns = ref<string[]>([])

const loading = ref(true)
const loadingMore = ref(false)
const listError = ref<string | null>(null)
const actionError = ref<string | null>(null)
const statusError = ref<string | null>(null)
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
const build = import.meta.env.PROD ? useRuntimeConfig().app.buildId : ''
let updates: ReturnType<typeof watchDashboardBuild> | undefined
const resume = ref<QueuePosition | null>(null)
let restoring: AbortController | undefined

// `active` marks a running dashboard session; `epoch` discards responses from an ended one.
// `authEpoch` discards auth responses that a later sign-in or sign-out has overtaken.
let active = false
let epoch = 0
let authEpoch = 0
let savedViewEdits = 0

const ACTIVE_PHASES = new Set(['queued', 'discovering', 'syncing', 'reconciling', 'refreshing'])

// The first pass can start before this page subscribes to /events.
const initialSyncPending = computed(() => {
  const status = authStatus.value
  return status !== null && !status.demo_mode && !isGated(status)
    && status.sync_in_progress && status.last_sync_at === null
})
const initialSyncError = ref<string | null>(null)
let initialSyncTimer: ReturnType<typeof setTimeout> | undefined
let statusRequest = 0
let statusRetryDelay = 6000

const syncing = computed(() => {
  const event = syncEvent.value
  return syncRequested.value || !!authStatus.value?.sync_in_progress || (event !== null && ACTIVE_PHASES.has(event.phase))
})

function isGated(status: AuthStatusResponse): boolean {
  return (status.local_auth_required && !status.authenticated)
    || (!status.demo_mode && !status.github_connected)
}

const gated = computed(() => authStatus.value !== null && isGated(authStatus.value))
const pendingRepository = computed(() => !!authStatus.value && !isGated(authStatus.value) && !authStatus.value.demo_mode && authStatus.value.repository_mode === 'pending')

const AUTH_ERRORS: Record<string, string> = {
  manifest_failed: 'GitHub App registration failed. Check GitHub settings/apps for an app that may already have been created before trying again.',
  manifest_expired: 'GitHub App registration expired. Start again.',
  manifest_conflict: 'GitHub App registration conflicts with an existing app or connection. Check the current connection and try again.',
  access_denied: 'GitHub authorization was cancelled.',
  oauth_denied: 'GitHub authorization was cancelled.',
  invalid_state: 'The GitHub sign-in request expired. Start it again.',
  state_mismatch: 'The GitHub sign-in request expired. Start it again.',
  session_required: 'Sign in to Horizon first, then connect GitHub again.',
  exchange_failed: 'GitHub did not complete the connection. Try again.',
  not_configured: 'GitHub App sign-in is not configured on the server.',
}

function queryString(key: string): string {
  const value = route.query[key]
  return typeof value === 'string' ? value : ''
}

function readQuery(): void {
  const rawKind = queryString('kind')
  if (rawKind === 'issues' || (rawKind !== 'inbox' && queryString('issue'))) {
    kind.value = 'issues'
    view.value = queryString('view') === 'mine' ? 'mine' : 'maintainer'
    const nextIssue = issueFilters(route.query)
    if (JSON.stringify(nextIssue) !== JSON.stringify(issueFilter.value)) issueFilter.value = nextIssue
    selectedIssueId.value = queryString('issue') || null
    selectedId.value = null
  } else if (rawKind === 'pulls' || (rawKind !== 'inbox' && (queryString('pr') || queryString('view') || queryString('bucket') || queryString('blocker') || queryString('state') || queryString('snoozed')))) {
    kind.value = 'pulls'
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
    selectedIssueId.value = null
  } else {
    kind.value = 'inbox'
    inboxTab.value = queryString('tab') === 'all' ? 'all' : 'unread'
    inboxRepo.value = queryString('repo')
    inboxQ.value = queryString('q')
    selectedId.value = queryString('pr') || null
    selectedIssueId.value = queryString('issue') || null
    inboxPrView.value = queryString('view') === 'mine' ? 'mine' : 'maintainer'
  }
}

function writeQuery(): void {
  // Outside a session the URL is left alone, so a sign-out keeps it empty.
  if (!active) return
  if (kind.value === 'inbox') {
    const query: Record<string, string> = {}
    if (inboxTab.value === 'all' || inboxRepo.value || inboxQ.value || selectedId.value || selectedIssueId.value) {
      query.kind = 'inbox'
      if (inboxTab.value === 'all') query.tab = 'all'
      if (inboxRepo.value) query.repo = inboxRepo.value
      if (inboxQ.value) query.q = inboxQ.value
      if (selectedId.value) query.pr = selectedId.value
      if (selectedId.value) query.view = inboxPrView.value
      if (selectedIssueId.value) query.issue = selectedIssueId.value
    }
    void router.replace({ query })
    return
  }
  const f = filters.value
  const query: Record<string, string> = { view: view.value }
  if (kind.value === 'issues') {
    query.kind = 'issues'
    for (const [key, value] of Object.entries(issueFilter.value)) {
      if (value) query[key] = value
    }
    if (selectedIssueId.value) query.issue = selectedIssueId.value
    void router.replace({ query })
    return
  }
  query.kind = 'pulls'
  query.state = f.state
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
  // PR list fetches are skipped while Inbox or Issues is active; onKind refetches on return.
  if (kind.value !== 'pulls' || !active) return
  listController?.abort()
  const current = new AbortController()
  listController = current
  const wanted = Math.max(keep ? items.value.length : 0, resume.value?.loaded ?? 0)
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
    listError.value = null
    void restorePosition()
  } catch {
    if (!current.signal.aborted) listError.value = 'Could not refresh pull requests'
  } finally {
    if (!current.signal.aborted) loading.value = false
  }
}

async function loadMore(): Promise<void> {
  if (!active || !nextCursor.value || loadingMore.value) return
  const controller = listController
  loadingMore.value = true
  try {
    const page = await api.listPrs({ ...toParams(view.value, filters.value), cursor: nextCursor.value }, controller?.signal)
    if (controller !== listController) return
    items.value = [...items.value, ...page.items]
    nextCursor.value = page.next_cursor
  } catch {
    if (controller === listController) listError.value = 'Could not load more pull requests'
  } finally {
    loadingMore.value = false
  }
}

function roleCount(c: BucketCounts) {
  return { open: c.total_open, needs_attention: c.needs_attention }
}

async function loadHeader(): Promise<void> {
  if (!active) return
  const started = epoch
  try {
    if (kind.value === 'issues') {
      const user = await api.getMe()
      if (started === epoch) me.value = user
      return
    }
    const [user, maintainer, mine] = await Promise.all([
      api.getMe(),
      api.listPrs({ view: 'maintainer', limit: 1 }),
      api.listPrs({ view: 'mine', limit: 1 }),
    ])
    if (started !== epoch) return
    me.value = user
    roleCounts.value = { maintainer: roleCount(maintainer.bucket_counts), mine: roleCount(mine.bucket_counts) }
  } catch {
    if (started === epoch) actionError.value = 'Could not refresh status'
  }
}

async function loadRepos(): Promise<void> {
  if (!active) return
  const started = epoch
  try {
    const scopes = await api.getScopes()
    if (started !== epoch) return
    repos.value = scopes.filter((s) => s.included).map((s) => s.full_name)
  } catch {
    if (started === epoch) actionError.value = 'Could not load repository list'
  }
}

async function loadPreferences(): Promise<void> {
  const started = epoch
  const edits = savedViewEdits
  savedViews.value = loadSavedViews()
  try {
    const payload = await api.getPreferences()
    if (started !== epoch || edits !== savedViewEdits) return
    if (authStatus.value?.demo_mode && !payload.saved_views.length) return
    savedViews.value = storeSavedViews(payload.saved_views) ? loadSavedViews() : payload.saved_views
  } catch {
    // The browser copy loaded above stays in use.
  }
}

async function refreshStatus(): Promise<void> {
  const eventAtStart = syncEvent.value
  const started = epoch
  const auth = authEpoch
  const request = ++statusRequest
  clearTimeout(initialSyncTimer)
  try {
    const status = await api.getAuthStatus()
    if (started === epoch && auth === authEpoch && request === statusRequest) {
      applyStatus(status, eventAtStart === syncEvent.value)
    }
  } catch {
    if (started === epoch && auth === authEpoch && request === statusRequest && (active || pendingRepository.value)) {
      if (initialSyncPending.value) initialSyncError.value = 'Could not check the initial GitHub sync.'
      else statusError.value = pendingRepository.value ? 'Could not check repository discovery.' : 'Could not refresh coverage status. Showing the last available report.'
      initialSyncTimer = setTimeout(refreshStatus, statusRetryDelay)
      statusRetryDelay = Math.min(statusRetryDelay * 2, 60000)
    }
  }
}

let detailController: AbortController | null = null

async function loadDetail(): Promise<void> {
  if (!active) return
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
    const response = await api.getPrDetail(id, kind.value === 'inbox' ? inboxPrView.value : view.value, current.signal)
    if (current.signal.aborted) return
    detail.value = response
  } catch {
    if (!current.signal.aborted) {
      detail.value = null
      detailError.value = 'Could not load this pull request'
    }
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
    if (detail.value === current) detailError.value = 'Could not load more events'
  } finally {
    timelineLoading.value = false
  }
}

function refreshAll(refreshAuth = true): void {
  if (!active) return
  if (kind.value !== 'inbox') inboxUnread.value = null
  revision.value += 1
  if (refreshAuth) void refreshStatus()
  void loadList(true)
  void loadHeader()
  void loadDetail()
}

async function act(run: () => Promise<unknown>): Promise<void> {
  const started = epoch
  actionError.value = null
  try {
    await run()
    if (started === epoch) refreshAll()
  } catch {
    if (started === epoch) actionError.value = 'The action failed. Try again.'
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
  if ((!active && !pendingRepository.value) || syncing.value) return
  const started = epoch
  syncRequested.value = true
  actionError.value = null
  try {
    const event = await api.triggerSync()
    if (started !== epoch) return
    syncEvent.value = event
    if (pendingRepository.value) await refreshStatus()
    else refreshAll()
  } catch (error) {
    if (started !== epoch) return
    actionError.value = errorStatus(error) === 501
      ? 'Live synchronization is not available yet. Nothing was synced.'
      : 'The action failed. Try again.'
  } finally {
    if (started === epoch) syncRequested.value = false
  }
}

function saveView(name: string, issueView?: IssueFilters): void {
  const next: SavedView[] = [
    ...savedViews.value,
    issueView
      ? { id: crypto.randomUUID(), name, params: { view: view.value }, issueFilters: issueView }
      : { id: crypto.randomUUID(), name, params: toParams(view.value, filters.value) },
  ]
  const started = epoch
  const stored = storeSavedViews(next)
  savedViewEdits += 1
  savedViews.value = next
  void api.savePreferences(next).catch(() => {
    if (started !== epoch) return
    actionError.value = stored ? 'The view was saved in this browser only' : 'Could not save the view'
  })
}

function applyView(saved: SavedView): void {
  view.value = saved.params.view
  if (saved.issueFilters) issueFilter.value = issueFilters(saved.issueFilters)
  else filters.value = fromParams(saved.params)
}

function applyAnalyticsFilter(repoFullName: string, blocker: BlockerKind): void {
  filters.value = { ...defaultFilters(), repo: repoFullName, blocker }
  window.scrollTo({ top: 0 })
}

function open(id: string): void {
  cursorId.value = id
  selectedId.value = id
}

function onKind(next: 'inbox' | 'pulls' | 'issues'): void {
  if (kind.value === next) return
  selectedId.value = null
  cursorId.value = null
  detail.value = null
  listError.value = null
  selectedIssueId.value = null
  listController?.abort()
  detailController?.abort()
  issueCounts.value = undefined
  kind.value = next
}

function openFromInbox(id: string, preferredView: PrView): void {
  inboxPrView.value = preferredView
  selectedIssueId.value = null
  cursorId.value = id
  selectedId.value = id
}

function onInboxIssueSelect(id: string | null): void {
  if (id) selectedId.value = null
  selectedIssueId.value = id
}

function onIssueSelect(id: string | null): void {
  selectedIssueId.value = id
}

function onIssueCounts(value: { maintainer?: number; mine?: number }): void {
  issueCounts.value = value
}

function onAnalyticsToggle(): void {
  if (kind.value !== 'pulls') {
    onKind('pulls')
    analyticsOpen.value = true
  } else {
    analyticsOpen.value = !analyticsOpen.value
  }
}

function onCommand(command: 'maintainer' | 'mine' | 'theme' | 'scopes' | 'analytics' | 'sync' | 'kind-inbox' | 'kind-pulls' | 'kind-issues'): void {
  if (command === 'kind-inbox' || command === 'kind-pulls' || command === 'kind-issues') {
    onKind(command === 'kind-inbox' ? 'inbox' : command === 'kind-pulls' ? 'pulls' : 'issues')
  } else if (command === 'maintainer' || command === 'mine') {
    if (kind.value === 'inbox') onKind('pulls')
    view.value = command
  } else if (command === 'theme') toggleTheme()
  else if (command === 'scopes') scopesOpen.value = true
  else if (command === 'analytics') onAnalyticsToggle()
  else void sync()
}

function clearScopeData(): void {
  cancelRestore()
  epoch += 1
  scopeRevision.value += 1
  clearTimeout(filterTimer)
  listController?.abort()
  listController = null
  detailController?.abort()
  detailController = null
  syncRequested.value = false
  loadingMore.value = false
  repos.value = []
  roleCounts.value = {}
  me.value = null
  items.value = []
  counts.value = null
  nextCursor.value = null
  filters.value = { ...filters.value, repo: '' }
  issueFilter.value = issueFilters()
  cursorId.value = null
  detail.value = null
  selectedId.value = null
  selectedIssueId.value = null
  inboxUnread.value = null
  issueCounts.value = undefined
  timelineLoading.value = false
  detailError.value = null
}

let scopeChannel: BroadcastChannel | null = null

function reloadScope(): void {
  if (!active) return
  clearScopeData()
  void loadRepos()
  refreshAll()
}

function onScopesChanged(): void {
  scopeChannel?.postMessage('changed')
  reloadScope()
}

const queue = ref<HTMLElement | null>(null)
const table = ref<InstanceType<typeof PrTableDesktop> | null>(null)
const issuePanel = ref<InstanceType<typeof IssuesPanel> | null>(null)
const filterBar = ref<InstanceType<typeof BucketFilterBar> | null>(null)

function canUpdate(): boolean {
  if (!active || !queue.value || resume.value || hasPendingWrites() || authBusy.value || accountBusy.value
    || issuesBlocked.value || analyticsOpen.value || selectedId.value || selectedIssueId.value
    || syncRequested.value || initialSyncPending.value || queue.value.querySelector('details[open]')) return false
  if (kind.value === 'inbox') return !!inboxPanel.value && !inboxPanel.value.loading
  if (kind.value === 'issues') return !!issuePanel.value && !issuePanel.value.loading && !issuePanel.value.viewName
  return !loading.value && !loadingMore.value && !filterBar.value?.viewName
}

async function savePosition(target: string, stillIdle: () => boolean): Promise<boolean> {
  const status = authStatus.value
  const path = location.href
  if (!status) return false
  const scope = await queueScope(status)
  if (status !== authStatus.value || location.href !== path || !stillIdle() || !queue.value) return false
  const count = kind.value === 'inbox' ? (inboxPanel.value?.loadedCount ?? 0) : kind.value === 'issues' ? (issuePanel.value?.loadedCount ?? 0) : items.value.length
  return saveQueue(captureQueue(queue.value, count, hiddenColumns.value), scope, target)
}

function cancelRestore() {
  restoring?.abort()
  restoring = undefined
  resume.value = null
}

async function prepareRestore(status: AuthStatusResponse) {
  if (!build || !history.state?.prHorizonQueue) return
  const controller = new AbortController()
  restoring = controller
  for (const event of ['pointerdown', 'keydown', 'wheel', 'touchstart', 'popstate']) {
    window.addEventListener(event, cancelRestore, { capture: true, signal: controller.signal })
  }
  try {
    const scope = isGated(status) || status.repository_mode === 'pending' ? '' : await queueScope(status)
    const position = takeQueue(build, scope)
    if (!position || controller.signal.aborted) return cancelRestore()
    hiddenColumns.value = position.hidden
    resume.value = position
  } catch {
    cancelRestore()
  }
}

async function restorePosition() {
  const position = resume.value
  if (!position) return
  await nextTick()
  // Let the virtual table measure its viewport and mount the spacer rows.
  const frame = () => new Promise<void>(resolve => requestAnimationFrame(() => resolve()))
  await frame()
  await frame()
  if (position !== resume.value || !queue.value || !active) return
  restoreQueue(queue.value, position, items.value)
  // The virtual rows for the new scroll offset appear on the next frame.
  if (position.focusRow) {
    await frame()
    if (position !== resume.value || !queue.value || !active) return
    focusQueueRow(queue.value, position)
  }
  cancelRestore()
}

async function focusCursor(id: string, index: number): Promise<void> {
  await nextTick()
  if (selectedId.value || id !== cursorId.value) return
  if (!queue.value?.querySelector('button[aria-current="true"]')) {
    table.value?.scrollToRow(index)
    await nextTick()
  }
  if (selectedId.value || id !== cursorId.value) return
  const row = queue.value?.querySelector<HTMLButtonElement>('button[aria-current="true"]')
  row?.focus({ preventScroll: true })
  row?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
}

function moveCursor(step: number): void {
  if (!items.value.length) return
  const index = items.value.findIndex((pr) => pr.id === cursorId.value)
  const next = index < 0 ? 0 : Math.min(items.value.length - 1, Math.max(0, index + step))
  cursorId.value = items.value[next]?.id ?? null
  if (selectedId.value) selectedId.value = cursorId.value
  else if (cursorId.value) void focusCursor(cursorId.value, next)
  if (next >= items.value.length - 3) void loadMore()
}

function onKey(event: KeyboardEvent): void {
  if (!active || accountOpen.value) return
  if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
    event.preventDefault()
    paletteOpen.value = !paletteOpen.value
    return
  }
  if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey) return
  if (paletteOpen.value || scopesOpen.value) return
  if (event.key === 'Escape') {
    if (kind.value === 'pulls' || kind.value === 'inbox') selectedId.value = null
    if (kind.value === 'inbox') selectedIssueId.value = null
    return
  }
  const element = event.target instanceof HTMLElement ? event.target : null
  if (element?.closest('input, textarea, select, [contenteditable="true"], [role="combobox"], [role="listbox"]')) return
  if (event.key === '?') {
    event.preventDefault()
    paletteOpen.value = true
    return
  }
  // PR cursor/selection shortcuts are inert while Inbox or Issues is shown.
  if (kind.value !== 'pulls') return
  if (event.key === 'j') moveCursor(1)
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

function openEvents(): void {
  disconnected = false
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
  source.addEventListener('error', () => {
    disconnected = true
    // A refused reconnect closes the source for good, usually because the session ended.
    if (source?.readyState === 2) void refreshStatus()
  })
  source.addEventListener('open', () => {
    if (disconnected) {
      void updates?.check()
      syncEvent.value = null
      invalidate()
    }
    disconnected = false
  })
}

function startSession(): void {
  active = true
  loading.value = true
  openEvents()
  void loadPreferences()
  void loadList(false)
  void loadHeader()
  void loadRepos()
  void loadDetail()
}

function stopSession(): void {
  cancelRestore()
  active = false
  epoch += 1
  source?.close()
  source = null
  clearTimeout(liveTimer)
  clearTimeout(initialSyncTimer)
  initialSyncError.value = null
  statusError.value = null
  statusRetryDelay = 6000
  clearTimeout(filterTimer)
  listController?.abort()
  listController = null
  detailController?.abort()
  detailController = null
  items.value = []
  counts.value = null
  nextCursor.value = null
  detail.value = null
  me.value = null
  repos.value = []
  roleCounts.value = {}
  savedViews.value = []
  cursorId.value = null
  syncEvent.value = null
  syncRequested.value = false
  loading.value = true
  loadingMore.value = false
  detailLoading.value = false
  timelineLoading.value = false
  listError.value = null
  actionError.value = null
  detailError.value = null
  accountOpen.value = false
  scopesOpen.value = false
  paletteOpen.value = false
}

function gateStatus(status: AuthStatusResponse): AuthStatusResponse {
  return {
    ...status, github_connected: false, auth_mode: 'unconfigured', login: null,
    csrf_token: status.authenticated ? status.csrf_token : null,
    sync_in_progress: false, last_sync_at: null, sync_error: null, rate_budget: null,
    coverage_complete: false, coverage_issues: [], coverage_omitted: 0,
    github_manifest_available: status.authenticated ? status.github_manifest_available : false,
    github_app_install_url: status.authenticated ? status.github_app_install_url : null,
    github_manifest_registered: status.authenticated ? status.github_manifest_registered : false,
    github_manifest_problem: status.authenticated ? status.github_manifest_problem : null,
    repository_mode: undefined, selection_generation: undefined,
  }
}

// Callers must have checked that the response is still current.
function applyStatus(status: AuthStatusResponse, currentEvent = true): void {
  clearTimeout(initialSyncTimer)
  statusError.value = null
  statusRetryDelay = 6000
  const previousGeneration = authStatus.value?.selection_generation
  const wasPending = initialSyncPending.value
  const wasSyncing = authStatus.value?.sync_in_progress ?? false
  const eventWasSyncing = syncEvent.value !== null && ACTIVE_PHASES.has(syncEvent.value.phase)
  authStatus.value = isGated(status) ? gateStatus(status) : status
  setCsrfToken(authStatus.value.csrf_token ?? null)
  initialSyncError.value = null
  if (isGated(status)) {
    if (active) stopSession()
    return
  }
  if (!status.demo_mode && status.repository_mode === 'pending') {
    if (active) stopSession()
    if (status.sync_in_progress) initialSyncTimer = setTimeout(refreshStatus, 3000)
    else if (currentEvent) syncEvent.value = null
    return
  }
  if (active && previousGeneration !== status.selection_generation) {
    clearScopeData()
    scopesOpen.value = false
    void loadRepos()
    refreshAll(false)
  }
  if (!active) startSession()
  if ((status.sync_in_progress || (!currentEvent && eventWasSyncing)) && !status.demo_mode) {
    initialSyncTimer = setTimeout(refreshStatus, 3000)
  } else if (wasSyncing || eventWasSyncing) {
    syncEvent.value = null
    // A concurrent list request may have started before this pass finished.
    refreshAll(false)
    if (wasPending) void loadRepos()
  }
}

async function loadAuth(): Promise<void> {
  bootError.value = null
  const auth = authEpoch
  try {
    const status = await api.getAuthStatus()
    if (auth !== authEpoch) return
    if (history.state?.prHorizonQueue) await prepareRestore(status)
    if (auth !== authEpoch) return
    applyStatus(status)
    if (oauthError.value && !gated.value) actionError.value = oauthError.value
  } catch {
    if (auth === authEpoch) bootError.value = 'Could not reach the Horizon server'
  }
}

// Locks the UI locally instead of refetching, so a repeating 401 cannot restart the session in a loop.
function handleUnauthorized(): void {
  const status = authStatus.value
  if (!status || (!active && !pendingRepository.value && (!status.local_auth_required || !status.authenticated))) return
  authEpoch += 1
  stopSession()
  if (status.local_auth_required) {
    setCsrfToken(null)
    authStatus.value = gateStatus({ ...status, authenticated: false })
    authError.value = 'Your session expired. Sign in again.'
  } else {
    authStatus.value = gateStatus({ ...status, demo_mode: false })
    authError.value = 'GitHub access was rejected. Connect again.'
  }
}

async function handleLogin(password: string): Promise<void> {
  if (authBusy.value) return
  authBusy.value = true
  authError.value = null
  const auth = ++authEpoch
  try {
    const status = await api.login(password)
    if (auth !== authEpoch) return
    authEpoch += 1
    applyStatus(status)
  } catch (error) {
    if (auth !== authEpoch) return
    const code = errorStatus(error)
    if (code === 401 || code === 403) authError.value = 'Incorrect password.'
    else if (code === 429) authError.value = 'Too many attempts. Wait a moment and try again.'
    else authError.value = 'Sign in failed. Try again.'
  } finally {
    authBusy.value = false
  }
}

async function handleConnectPat(token: string): Promise<void> {
  if (authBusy.value) return
  authBusy.value = true
  authError.value = null
  oauthError.value = null
  const auth = ++authEpoch
  try {
    const status = await api.connectPat(token)
    if (auth !== authEpoch) return
    authEpoch += 1
    applyStatus(status)
  } catch {
    if (auth !== authEpoch) return
    authError.value = 'Could not connect the token. Check its owner and permissions, then try again.'
    await refreshStatus()
  } finally {
    authBusy.value = false
  }
}

function isSafeAuthorizeUrl(value: string): boolean {
  try {
    const url = new URL(value)
    if (url.username || url.password) return false
    return value.startsWith('https://') || (value.startsWith('http://127.0.0.1') && url.hostname === '127.0.0.1')
  } catch {
    return false
  }
}

async function handleConnectApp(): Promise<void> {
  if (authBusy.value) return
  authBusy.value = true
  authError.value = null
  oauthError.value = null
  const auth = authEpoch
  const failure = 'Could not start GitHub sign-in. Try again.'
  try {
    const response = await api.startGithubOAuth()
    if (auth !== authEpoch) return
    if (isSafeAuthorizeUrl(response.authorize_url)) window.location.assign(response.authorize_url)
    else authError.value = failure
  } catch {
    if (auth !== authEpoch) return
    authError.value = failure
    await refreshStatus()
  } finally {
    authBusy.value = false
  }
}

async function handleManifestStart(): Promise<void> {
  const status = authStatus.value
  if (authBusy.value || !status?.authenticated || !status.github_manifest_available || status.github_app_configured || status.github_manifest_registered) return
  authBusy.value = true
  authError.value = null
  oauthError.value = null
  const auth = authEpoch
  const failure = 'Could not start GitHub App registration. Try again.'
  try {
    const response = await api.startGithubManifest()
    if (auth !== authEpoch) return
    if (isManifestRegisterUrl(response.registration_url)) window.location.assign(response.registration_url)
    else authError.value = failure
  } catch {
    if (auth !== authEpoch) return
    authError.value = failure
    await refreshStatus()
  } finally {
    authBusy.value = false
  }
}

async function handleForgetManifest(): Promise<void> {
  const status = authStatus.value
  if (authBusy.value || !status?.local_auth_required || !status.authenticated || status.demo_mode || status.github_connected || !status.github_manifest_registered) return
  authBusy.value = true
  authError.value = null
  oauthError.value = null
  const auth = ++authEpoch
  const request = ++statusRequest
  let forgotten = false
  try {
    await api.forgetGithubManifest()
    forgotten = true
    if (auth !== authEpoch) return
    const updated = await api.getAuthStatus()
    if (auth === authEpoch && request === statusRequest) applyStatus(updated)
  } catch {
    if (auth === authEpoch) authError.value = forgotten
      ? 'The local registration was forgotten, but the status could not be refreshed. Reload the page.'
      : 'Could not forget the local registration. Try again.'
  } finally {
    authBusy.value = false
  }
}

// Filters, selection and the URL belong to the identity that just left.
async function resetWorkspace(): Promise<void> {
  kind.value = 'inbox'
  inboxTab.value = 'unread'
  inboxRepo.value = ''
  inboxQ.value = ''
  inboxUnread.value = null
  inboxPrView.value = 'maintainer'
  selectedIssueId.value = null
  issueCounts.value = undefined
  view.value = 'maintainer'
  issueFilter.value = issueFilters()
  filters.value = defaultFilters()
  selectedId.value = null
  cursorId.value = null
  await router.replace({ query: {} })
}

async function endSession(run: () => Promise<unknown>, failure: string, purge: boolean): Promise<void> {
  if (accountBusy.value) return
  accountBusy.value = true
  accountError.value = null
  authEpoch += 1
  try {
    await run()
    authEpoch += 1
    stopSession()
    if (purge) {
      try {
        localStorage.removeItem(SAVED_VIEWS_KEY)
      } catch {
        // Storage may be unavailable.
      }
    }
    authStatus.value = null
    await resetWorkspace()
    authError.value = null
    oauthError.value = null
    await loadAuth()
  } catch {
    accountError.value = failure
  } finally {
    accountBusy.value = false
  }
}

function handleLogout(): void {
  void endSession(() => api.logout(), 'Could not sign out. Try again.', false)
}

function handleDisconnect(): void {
  void endSession(() => api.disconnectGithub(), 'Could not disconnect GitHub. Try again.', true)
}

function openAccount(): void {
  accountError.value = null
  accountOpen.value = true
  void refreshStatus()
}

function onMedia(): void {
  mobile.value = media?.matches ?? false
}

const listKey = computed(() => JSON.stringify(toParams(view.value, filters.value)))

watch(listKey, () => {
  if (kind.value !== 'pulls') return
  cursorId.value = null
  clearTimeout(filterTimer)
  filterTimer = setTimeout(() => { void loadList(false) }, 250)
})
watch(kind, (next) => {
  if (!active) return
  if (next === 'pulls') {
    void loadList(false)
    void loadHeader()
  } else if (next === 'inbox') {
    void loadHeader()
  }
})
watch([kind, view, filters, issueFilter, inboxTab, inboxRepo, inboxQ, selectedId, selectedIssueId, inboxPrView], writeQuery)
watch([kind, view, filters, issueFilter, inboxTab, inboxRepo, inboxQ], cancelRestore)
watch(() => route.query, () => {
  if (route.path !== '/') return
  readQuery()
})
watch(selectedId, (id, previous) => {
  if (id || !previous || cursorId.value !== previous || kind.value !== 'pulls') return
  const index = items.value.findIndex(pr => pr.id === previous)
  if (index < 0) return
  const key = listKey.value
  const session = epoch
  // The drawer first returns focus to its opener, which can be several rows away.
  requestAnimationFrame(() => {
    if (session !== epoch || selectedId.value || kind.value !== 'pulls' || listKey.value !== key) return
    if (accountOpen.value || paletteOpen.value || scopesOpen.value || items.value[index]?.id !== previous) return
    cursorId.value = previous
    void focusCursor(previous, index)
  })
})
watch([selectedId, view, inboxPrView], () => { if (kind.value === 'pulls' || kind.value === 'inbox') void loadDetail() })

onMounted(() => {
  if (build) updates = watchDashboardBuild(build, canUpdate, savePosition)
  media = window.matchMedia('(max-width: 767px)')
  onMedia()
  media.addEventListener('change', onMedia)
  if ('BroadcastChannel' in window) {
    scopeChannel = new BroadcastChannel('pr-horizon-scopes')
    scopeChannel.onmessage = reloadScope
  }
  window.addEventListener('keydown', onKey)
  setUnauthorizedHandler(handleUnauthorized)

  const code = queryString('auth_error')
  if (code) {
    oauthError.value = AUTH_ERRORS[code] ?? 'GitHub sign-in failed. Try again.'
    const query = { ...route.query }
    delete query.auth_error
    void router.replace({ query })
  }

  void loadAuth()
})

onBeforeUnmount(() => {
  updates?.dispose()
  scopeChannel?.close()
  setUnauthorizedHandler(null)
  stopSession()
  media?.removeEventListener('change', onMedia)
  window.removeEventListener('keydown', onKey)
})
</script>

<template>
  <div :class="{ workspace: kind === 'pulls' && !mobile && !analyticsOpen && !!authStatus && !gated && !pendingRepository }" :data-view="view">
    <div v-if="!authStatus" class="pad">
      <div v-if="bootError" class="banner" role="alert">
        ✕ {{ bootError }}.
        <WlButton size="sm" @click="loadAuth">Retry</WlButton>
      </div>
      <div v-else class="pad" aria-busy="true" aria-label="Loading">
        <WlSkeleton v-for="n in 4" :key="n" height="32px" />
      </div>
    </div>

    <AuthGate
      v-else-if="gated"
      :status="authStatus"
      :busy="authBusy"
      :error="authError ?? oauthError"
      :dark="isDark"
      @login="handleLogin"
      @connect-pat="handleConnectPat"
      @connect-app="handleConnectApp"
      @manifest-start="handleManifestStart"
      @forget-manifest="handleForgetManifest"
      @logout="handleLogout"
      @theme="toggleTheme"
    />

    <RepositoryOnboarding
      v-else-if="pendingRepository"
      :status="authStatus"
      :syncing="syncing"
      :busy="accountBusy || syncRequested"
      :error="accountError ?? actionError"
      :status-error="statusError ?? initialSyncError"
      @retry="sync"
      @refresh="refreshStatus"
      @saved="refreshStatus"
      @conflict="refreshStatus"
      @logout="handleLogout"
      @disconnect="handleDisconnect"
    />

    <template v-else>
      <AppHeader
        :kind="kind"
        :view="view"
        :counts="roleCounts"
        :issue-counts="issueCounts"
        :inbox-unread="inboxUnread"
        :me="me"
        :syncing="syncing"
        :sync-phase="syncEvent?.phase ?? null"
        :auth-status="authStatus"
        :analytics-open="analyticsOpen"
        :dark="isDark"
        @update:kind="(value: 'inbox' | 'pulls' | 'issues') => onKind(value)"
        @update:view="(value: PrView) => (view = value)"
        @sync="sync"
        @scopes="scopesOpen = true"
        @analytics="onAnalyticsToggle"
        @palette="paletteOpen = true"
        @theme="toggleTheme"
        @account="openAccount"
      />
      <main ref="queue">
        <BucketFilterBar
          v-if="kind === 'pulls'"
          ref="filterBar"
          v-model:filters="filters"
          v-model:hidden-columns="hiddenColumns"
          :counts="counts"
          :repos="repos"
          :saved-views="savedViews.filter(entry => !entry.issueFilters)"
          @apply-view="applyView"
          @save-view="saveView"
        />

        <div v-if="kind === 'pulls' && listError" class="banner" role="alert">
          ✕ {{ listError }}.
          <span v-if="items.length">Showing previously loaded data.</span>
          <WlButton size="sm" @click="loadList(true)">Retry</WlButton>
        </div>
        <div v-if="actionError" class="banner" role="alert">✕ {{ actionError }}</div>
        <div v-if="statusError" class="banner" role="alert">
          {{ statusError }}
          <WlButton size="sm" @click="refreshStatus()">Retry</WlButton>
        </div>
        <div v-if="initialSyncError" class="banner" role="alert">
          {{ initialSyncError }}
          <WlButton size="sm" @click="refreshStatus()">Retry</WlButton>
        </div>
        <div v-else-if="initialSyncPending" class="banner" role="status" aria-busy="true">
          Syncing {{ kind === 'issues' ? 'issues' : 'pull requests' }} from GitHub…
        </div>
        <div v-if="authStatus.sync_error && authStatus.sync_error !== 'some GitHub data could not be read'" class="banner" role="alert">
          Last sync: {{ authStatus.sync_error }}
        </div>
        <CoverageDiagnostics
          v-if="!initialSyncPending && !authStatus.coverage_complete && (authStatus.last_sync_at || authStatus.coverage_issues?.length || authStatus.coverage_omitted)"
          :issues="authStatus.coverage_issues ?? []"
          :omitted="authStatus.coverage_omitted ?? 0"
        />

        <InboxPanel
          v-if="kind === 'inbox'"
          :key="scopeRevision"
          ref="inboxPanel"
          v-model:tab="inboxTab"
          v-model:repo="inboxRepo"
          v-model:q="inboxQ"
          :me="me"
          :dark="isDark"
          :revision="revision"
          :coverage-complete="authStatus.coverage_complete"
          :syncing="syncing"
          :blocked="issuesBlocked || selectedId !== null || selectedIssueId !== null"
          :repos="repos"
          :selected-pr-id="selectedId"
          :selected-issue-id="selectedIssueId"
          :restore-count="resume?.loaded"
          @select-pr="openFromInbox"
          @select-issue="onInboxIssueSelect"
          @unread-count="inboxUnread = $event"
          @changed="refreshAll(false)"
          @loaded="restorePosition"
        />
        <div v-else-if="kind === 'issues'" class="issues-pane">
          <IssuesPanel
            :key="scopeRevision"
            ref="issuePanel"
            :restore-count="resume?.loaded"
            @loaded="restorePosition"
            :view="view"
            :revision="revision"
            :analytics-open="analyticsOpen"
            :blocked="issuesBlocked"
            :issue-id="selectedIssueId"
            v-model:filters="issueFilter"
            :saved-views="savedViews.filter(entry => entry.issueFilters)"
            @save-view="saveView"
            @apply-view="applyView"
            @select="onIssueSelect"
            @counts="onIssueCounts"
          />
        </div>
        <div v-else-if="loading || (initialSyncPending && !items.length)" class="pad" aria-busy="true" aria-label="Loading pull requests">
          <WlSkeleton v-for="n in 8" :key="n" height="32px" />
        </div>
        <PrCardListMobile v-else-if="mobile" :items="items" :cursor-id="cursorId" @cursor="cursorId = $event" @select="open" />
        <PrTableDesktop
          v-else
          ref="table"
          v-model:hidden-columns="hiddenColumns"
          :items="items"
          :cursor-id="cursorId"
          :loading="false"
          @cursor="cursorId = $event"
          @select="open"
        />
        <div v-if="kind === 'pulls' && nextCursor" class="pad">
          <WlButton size="sm" :loading="loadingMore" @click="loadMore">Load more</WlButton>
        </div>

        <AnalyticsPanel v-show="analyticsOpen" :key="scopeRevision" v-if="kind === 'pulls'" v-model:expanded="analyticsOpen" :theme="theme" :revision="revision" :view="view" @select-cell="applyAnalyticsFilter" />
      </main>

      <PrDetailDrawer
        :visible="(kind === 'pulls' || kind === 'inbox') && selectedId !== null"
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
      <IssueDrawer v-if="kind === 'inbox'" :id="selectedIssueId" :revision="revision" @select="onInboxIssueSelect" @changed="refreshAll(false)" />
      <ScopesDialog v-model:visible="scopesOpen" :selected-mode="!authStatus.demo_mode && authStatus.repository_mode === 'selected'" :generation="authStatus.demo_mode ? undefined : authStatus.selection_generation" @changed="onScopesChanged" @conflict="refreshStatus" />
      <HorizonCommandPalette v-model:visible="paletteOpen" :kind="kind" :items="items" @command="onCommand" @jump="open" />
      <AccountDialog
        v-model:visible="accountOpen"
        :status="authStatus"
        :me="me"
        :busy="accountBusy"
        :syncing="syncing"
        :error="accountError"
        @logout="handleLogout"
        @disconnect="handleDisconnect"
        @sync="sync"
      />
    </template>
  </div>
</template>

<style scoped>
[data-view="maintainer"] { --queue-color: var(--prh-incoming); }
[data-view="mine"] { --queue-color: var(--prh-outgoing); }
.workspace { display: flex; flex-direction: column; height: calc(100dvh - var(--prh-top, 0px) - var(--prh-bottom, 0px)); }
.workspace > :not(main), .workspace > main > :not(.pr-shell) { flex-shrink: 0; }
.workspace > main { display: flex; flex-direction: column; flex: 1; min-height: 0; }
.workspace > main > .pr-shell { flex: 1 0 0px; min-height: 320px; height: auto; }
.banner { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; margin: 4px 16px; padding: 8px 12px; border: 1px solid color-mix(in srgb, currentColor 35%, transparent); border-radius: 8px; }
.pad { display: grid; gap: 8px; padding: 8px 16px; justify-items: stretch; }
.issues-pane { padding: var(--wl-space-8) var(--wl-space-12); min-width: 0; }
@media (max-width: 767px) {
  main { padding-bottom: calc(4.25rem + env(safe-area-inset-bottom, 0px)); }
}
</style>
