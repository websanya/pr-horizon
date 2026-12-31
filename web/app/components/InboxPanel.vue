<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import HorizonScene from './HorizonScene.vue'
import type { MeResponse, PrListItem, PrQueryParams, PrView } from '../types/api'
import type { IssueItem } from '../types/issues'
import { usePrApi } from '../composables/usePrApi'
import { blockerMeta, formatRelativeTime } from '../composables/useFormat'

type InboxTab = 'unread' | 'all'
type ReasonTone = 'danger' | 'warn' | 'pass' | 'neutral'

interface InboxEntry {
  key: string
  kind: 'pr' | 'issue'
  title: string
  repo: string
  number: number
  author: string
  authorLabel: string
  activityAt: string
  reasonTone: ReasonTone
  reasonIcon: string
  reasonText: string
  unread: boolean
  preferredView: PrView
  pr: PrListItem | null
  issue: IssueItem | null
}

const props = defineProps<{
  me: MeResponse | null
  dark: boolean
  revision: number
  coverageComplete: boolean
  syncing: boolean
  blocked: boolean
  repos: readonly string[]
  selectedPrId: string | null
  selectedIssueId: string | null
  restoreCount?: number
}>()

const emit = defineEmits<{
  selectPr: [id: string, preferredView: PrView]
  selectIssue: [id: string]
  unreadCount: [count: number | null]
  changed: []
  loaded: []
}>()

const tab = defineModel<'unread' | 'all'>('tab', { default: 'unread' })
const repo = defineModel<string>('repo', { default: '' })
const q = defineModel<string>('q', { default: '' })

const api = usePrApi()

const rootEl = ref<HTMLElement | null>(null)
const entries = ref<InboxEntry[]>([])
const loading = ref(false)
const error = ref('')
const actionError = ref('')
const hasLoaded = ref(false)
const loadedKey = ref('')
const issuesUnavailable = ref(false)
const truncated = ref(false)
const busyKey = ref<string | null>(null)
const filtersOpen = ref(false)

let seq = 0
// Bumped on tab or repo change so that older actions leave the new view alone.
let navEpoch = 0
let controller: AbortController | null = null
let debounceTimer: ReturnType<typeof setTimeout> | null = null

const displayName = computed(() => props.me?.name?.trim() || props.me?.login || '')

const activeRepoCount = computed(() => new Set(entries.value.map((entry) => entry.repo)).size)

const currentKey = computed(() => `${tab.value}|${repo.value.trim()}|${q.value.trim()}`)

const unreadDisplay = computed(() => {
  if (error.value || (!hasLoaded.value && !loading.value)) return props.restoreCount ?? entries.value.length
  return entries.value.length
})

const coverageSuffix = computed(() => {
  if (!props.coverageComplete || issuesUnavailable.value) return ' Coverage is partial.'
  if (truncated.value) return ' Showing the first page of updates.'
  return ''
})

const subtitle = computed(() => {
  if (loading.value && (!hasLoaded.value || loadedKey.value !== currentKey.value)) return 'Loading updates\u2026'
  if (error.value) return 'Unable to load updates.'
  if (tab.value === 'unread') {
    const count = unreadDisplay.value
    const repos = activeRepoCount.value > 0
      ? ` across ${activeRepoCount.value} ${activeRepoCount.value === 1 ? 'repository' : 'repositories'}`
      : ''
    return `${count} unread ${count === 1 ? 'update' : 'updates'}${repos}.${coverageSuffix.value}`
  }
  return `Recent pull requests and issues across your repositories.${coverageSuffix.value}`
})

const repoOptions = computed(() => {
  const options: Array<{ value: string; label: string }> = []
  const seen = new Set<string>()
  for (const value of props.repos) {
    if (!value || seen.has(value)) continue
    seen.add(value)
    options.push({ value, label: value })
  }
  const current = repo.value.trim()
  if (current && !seen.has(current)) options.push({ value: current, label: current })
  return options
})

const filterCount = computed(() => {
  let count = 0
  if (repo.value.trim()) count++
  if (q.value.trim()) count++
  return count
})

const canClearFilters = computed(() => Boolean(repo.value.trim() || q.value.trim()))

const filtersVisible = computed(() => filtersOpen.value)

function initials(author: string, isBot = false): string {
  if (isBot) return 'BOT'
  const letters = author.toUpperCase().replace(/[^A-Z]/g, '')
  if (letters.length >= 2) return letters.slice(0, 2)
  if (letters.length === 1) return `${letters}X`
  return 'PR'
}

function avatarClass(author: string): string {
  let hash = 0
  for (const char of author) hash = ((hash * 31) + char.charCodeAt(0)) >>> 0
  return `av-${hash % 6}`
}

function reasonForPr(pr: PrListItem): Pick<InboxEntry, 'reasonTone' | 'reasonIcon' | 'reasonText'> {
  const meta = blockerMeta(pr.triage.primary_blocker)
  const blocker = pr.triage.primary_blocker
  let tone: ReasonTone = 'neutral'
  let icon = '\u2022'
  if (blocker === 'ci_failed' || blocker === 'merge_conflict' || blocker === 'changes_requested') {
    tone = 'danger'
    icon = '\u2715'
  } else if (blocker === 'ci_pending' || blocker === 'stale' || blocker === 'unresolved_threads') {
    tone = 'warn'
    icon = '!'
  } else if (blocker === 'ready_candidate' || blocker === 'merged') {
    tone = 'pass'
    icon = '\u2713'
  }
  return { reasonTone: tone, reasonIcon: icon, reasonText: pr.triage.reason_text || meta.label }
}

function reasonForIssue(issue: IssueItem): Pick<InboxEntry, 'reasonTone' | 'reasonIcon' | 'reasonText'> {
  if (issue.state === 'closed') return { reasonTone: 'neutral', reasonIcon: '\u2713', reasonText: 'Closed' }
  if (issue.assigned) return { reasonTone: 'neutral', reasonIcon: '\u25CF', reasonText: 'Assigned to you' }
  if (issue.needs_attention) return { reasonTone: 'warn', reasonIcon: '!', reasonText: 'Needs attention' }
  return { reasonTone: 'neutral', reasonIcon: '\u25CB', reasonText: 'Open' }
}

function prEntry(pr: PrListItem, preferredView: PrView): InboxEntry {
  return {
    key: `pr:${pr.id}`,
    kind: 'pr',
    title: pr.title,
    repo: pr.repo_full_name,
    number: pr.number,
    author: pr.author_login,
    authorLabel: pr.author_is_bot ? `${pr.author_login} (bot)` : pr.author_login,
    activityAt: pr.last_activity_at ?? pr.updated_at,
    unread: pr.unread,
    preferredView,
    pr,
    issue: null,
    ...reasonForPr(pr),
  }
}

function issueEntry(issue: IssueItem): InboxEntry {
  return {
    key: `issue:${issue.id}`,
    kind: 'issue',
    title: issue.title,
    repo: issue.repo_full_name,
    number: issue.number,
    author: issue.author ?? '',
    authorLabel: issue.author ?? 'Unknown author',
    activityAt: issue.updated_at,
    unread: issue.unread,
    preferredView: issue.maintainer ? 'maintainer' : 'mine',
    pr: null,
    issue,
    ...reasonForIssue(issue),
  }
}

function compareEntries(a: InboxEntry, b: InboxEntry): number {
  const at = Date.parse(a.activityAt)
  const bt = Date.parse(b.activityAt)
  if (Number.isFinite(at) && Number.isFinite(bt) && at !== bt) return bt - at
  if (Number.isFinite(at) !== Number.isFinite(bt)) return Number.isFinite(at) ? -1 : 1
  return a.key.localeCompare(b.key)
}

function mergePrs(current: Map<string, InboxEntry>, pr: PrListItem): void {
  const existing = current.get(pr.id)
  if (!existing) {
    current.set(pr.id, prEntry(pr, pr.roles.includes('maintainer') ? 'maintainer' : 'mine'))
    return
  }
  const mergedRoles = [...new Set([...(existing.pr?.roles ?? []), ...pr.roles])]
  const merged: PrListItem = {
    ...pr,
    roles: mergedRoles,
    unread: existing.pr?.unread || pr.unread,
    last_activity_at: pr.last_activity_at ?? pr.updated_at,
  }
  current.set(pr.id, prEntry(merged, mergedRoles.includes('maintainer') ? 'maintainer' : 'mine'))
}

async function fetchInbox(keepActionError = false): Promise<void> {
  controller?.abort()
  const next = new AbortController()
  controller = next
  const currentSeq = ++seq
  loading.value = true
  error.value = ''

  const unread = tab.value === 'unread'
  const repoValue = repo.value.trim()
  const qValue = q.value.trim()
  const prBase: PrQueryParams = {
    state: 'open',
    limit: 100,
    unread: unread ? true : undefined,
    repo: repoValue || undefined,
    q: qValue || undefined,
  }
  const mergedBase: PrQueryParams = {
    view: 'mine',
    state: 'merged',
    limit: 30,
    unread: unread ? true : undefined,
    repo: repoValue || undefined,
    q: qValue || undefined,
  }

  try {
    const [maintainer, mine, merged] = await Promise.all([
      api.listPrs({ ...prBase, view: 'maintainer' }, next.signal),
      api.listPrs({ ...prBase, view: 'mine' }, next.signal),
      api.listPrs(mergedBase, next.signal),
    ])
    if (currentSeq !== seq) return

    const prs = new Map<string, InboxEntry>()
    for (const pr of maintainer.items) mergePrs(prs, pr)
    for (const pr of mine.items) mergePrs(prs, pr)
    for (const pr of merged.items) mergePrs(prs, pr)

    let issueItems: IssueItem[] = []
    issuesUnavailable.value = false
    truncated.value = Boolean(maintainer.next_cursor || mine.next_cursor || merged.next_cursor)

    if (typeof api.listIssues === 'function') {
      try {
        const issueBase = {
          state: 'all' as const,
          bucket: unread ? ('unread' as const) : undefined,
          repo: repoValue || undefined,
          q: qValue || undefined,
          limit: 50,
        }
        const [maintainerIssues, mineIssues] = await Promise.all([
          api.listIssues({ ...issueBase, view: 'maintainer' }, next.signal),
          api.listIssues({ ...issueBase, view: 'mine' }, next.signal),
        ])
        if (currentSeq !== seq) return

        const issueMap = new Map<string, IssueItem>()
        for (const issue of [...maintainerIssues.items, ...mineIssues.items]) issueMap.set(issue.id, issue)
        issueItems = [...issueMap.values()]
        truncated.value = truncated.value ||
          maintainerIssues.next_cursor !== null ||
          mineIssues.next_cursor !== null ||
          !maintainerIssues.complete ||
          !mineIssues.complete
      } catch {
        if (next.signal.aborted) return
        if (currentSeq !== seq) return
        issuesUnavailable.value = true
        issueItems = []
      }
    }

    const issueMap = new Map<string, IssueItem>()
    for (const issue of issueItems) issueMap.set(issue.id, issue)
    const combined = [...prs.values(), ...[...issueMap.values()].map(issueEntry)]
    combined.sort(compareEntries)
    entries.value = combined

    if (tab.value === 'unread' && !repoValue && !qValue) {
      emit('unreadCount', !error.value && !issuesUnavailable.value && !truncated.value ? combined.length : null)
    }

    loadedKey.value = `${tab.value}|${repoValue}|${qValue}`
    hasLoaded.value = true
    if (!keepActionError) actionError.value = ''
    emit('loaded')
  } catch {
    if (next.signal.aborted) return
    if (currentSeq !== seq) return
    error.value = 'Could not load inbox updates.'
    entries.value = []
    if (tab.value === 'unread' && !repoValue && !qValue) emit('unreadCount', null)
  } finally {
    if (currentSeq === seq) loading.value = false
  }
}

function scheduleFetch(): void {
  if (debounceTimer) clearTimeout(debounceTimer)
  debounceTimer = setTimeout(() => void fetchInbox(), 250)
}

async function markEntryRead(entry: InboxEntry): Promise<void> {
  if (busyKey.value) return
  const startEpoch = navEpoch
  busyKey.value = entry.key
  actionError.value = ''
  const oldIndex = entries.value.findIndex((item) => item.key === entry.key)
  try {
    if (entry.kind === 'pr' && entry.pr) {
      await api.markSeen(entry.pr.id, entry.pr.version)
    } else if (entry.kind === 'issue' && entry.issue) {
      await api.actOnIssue(entry.issue.id, { version: entry.issue.version, action: 'seen' })
    } else {
      return
    }
    emit('changed')
    await fetchInbox()
  } catch {
    // After navigation the watcher has already refetched, so the error is obsolete.
    if (startEpoch === navEpoch) {
      actionError.value = 'Could not mark item as read. Refreshing list.'
      await fetchInbox(true)
    }
  } finally {
    await nextTick()
    if (startEpoch === navEpoch) restoreFocusAfterMark(oldIndex)
    busyKey.value = null
  }
}

function restoreFocusAfterMark(oldIndex: number): void {
  const rows = [...(rootEl.value?.querySelectorAll<HTMLElement>('.inbox-row') ?? [])]
  const active = document.activeElement
  const focusInsideRow = active instanceof HTMLElement && rows.some((row) => row === active || row.contains(active))
  if (focusInsideRow || (active !== null && active !== document.body)) return
  if (rows.length === 0) {
    rootEl.value?.querySelector<HTMLElement>('.done-view h2')?.focus()
    return
  }
  focusRow(Math.min(Math.max(oldIndex, 0), rows.length - 1))
}

function openEntry(entry: InboxEntry): void {
  if (entry.kind === 'pr' && entry.pr) emit('selectPr', entry.pr.id, entry.preferredView)
  else if (entry.kind === 'issue' && entry.issue) emit('selectIssue', entry.issue.id)
}

function clearFilters(): void {
  repo.value = ''
  q.value = ''
}

function toggleFilters(): void {
  filtersOpen.value = !filtersOpen.value
}

function isSelected(entry: InboxEntry): boolean {
  return (entry.kind === 'pr' && entry.pr?.id === props.selectedPrId) ||
    (entry.kind === 'issue' && entry.issue?.id === props.selectedIssueId)
}

function focusRow(index: number): void {
  const rows = rootEl.value?.querySelectorAll<HTMLButtonElement>('.inbox-row') ?? []
  const row = rows[index]
  if (!row) return
  row.focus()
  row.scrollIntoView({ block: 'nearest' })
}

function onKeydown(event: KeyboardEvent): void {
  if (props.blocked || props.selectedPrId || props.selectedIssueId) return
  if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return
  const target = event.target
  if (target instanceof HTMLElement) {
    if (target.matches('input, textarea, select, [contenteditable="true"], [role="combobox"], [role="listbox"]')) return
    if (target.closest('input, textarea, select, [contenteditable="true"], [role="combobox"], [role="listbox"]')) return
  }

  const items = [...(rootEl.value?.querySelectorAll<HTMLElement>('.inbox-item') ?? [])]
  if (items.length === 0) return
  const active = document.activeElement
  const activeItem = active instanceof HTMLElement ? active.closest('.inbox-item') : null
  const currentIndex = activeItem instanceof HTMLElement ? items.indexOf(activeItem) : -1

  if (event.key === 'j') {
    event.preventDefault()
    focusRow(currentIndex < 0 ? 0 : Math.min(currentIndex + 1, items.length - 1))
    return
  }
  if (event.key === 'k') {
    event.preventDefault()
    focusRow(currentIndex < 0 ? items.length - 1 : Math.max(currentIndex - 1, 0))
    return
  }
  if (event.key === 'm' && currentIndex >= 0) {
    event.preventDefault()
    const item = items[currentIndex]
    const row = item?.querySelector<HTMLButtonElement>('.inbox-row')
    if (!row) return
    const entry = entries.value.find((candidate) => candidate.key === row.dataset.rowId)
    if (entry?.unread && busyKey.value !== entry.key) void markEntryRead(entry)
  }
}

watch(tab, () => {
  navEpoch++
  actionError.value = ''
  void fetchInbox()
})
watch(repo, () => {
  navEpoch++
  void fetchInbox()
})
watch(q, scheduleFetch)
watch(() => props.revision, () => void fetchInbox())

onMounted(() => {
  if (filterCount.value > 0) filtersOpen.value = true
  window.addEventListener('keydown', onKeydown)
  void fetchInbox()
})

onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKeydown)
  controller?.abort()
  if (debounceTimer) clearTimeout(debounceTimer)
})

defineExpose({
  loadedCount: computed(() => entries.value.length),
  loading,
})
</script>

<template>
  <section ref="rootEl" class="inbox-panel" :class="{ 'is-dark': dark }" aria-label="Inbox">
    <header class="inbox-hero">
      <div class="hero-copy">
        <h1>Welcome back{{ displayName ? `, ${displayName}` : '' }}</h1>
        <p class="hero-subtitle" aria-live="polite">{{ subtitle }}</p>
      </div>
      <div class="hero-scene" aria-hidden="true">
        <HorizonScene variant="hero" :dark="dark" />
      </div>
    </header>

    <div v-if="error" class="error-banner" role="alert">
      <span aria-hidden="true">!</span>
      <span>{{ error }}</span>
    </div>

    <div v-if="actionError" class="error-banner" role="alert">
      <span aria-hidden="true">!</span>
      <span>{{ actionError }}</span>
    </div>

    <div class="inbox-subbar">
      <div class="tab-group" role="group" aria-label="Inbox views">
        <button
          type="button"
          class="tab-button"
          :class="{ active: tab === 'unread' }"
          :aria-pressed="tab === 'unread'"
          @click="tab = 'unread'"
        >
          Unread
        </button>
        <button
          type="button"
          class="tab-button"
          :class="{ active: tab === 'all' }"
          :aria-pressed="tab === 'all'"
          @click="tab = 'all'"
        >
          All activity
        </button>
      </div>

      <button
        type="button"
        class="filter-toggle"
        :aria-expanded="filtersVisible"
        @click="toggleFilters"
      >
        <span>Filter</span>
        <span v-if="filterCount" class="filter-count" :aria-label="`${filterCount} active ${filterCount === 1 ? 'filter' : 'filters'}`">{{ filterCount }}</span>
      </button>
    </div>

    <div v-if="filtersVisible" class="filter-bar">
      <WlInput
        v-model="q"
        aria-label="Search inbox"
        placeholder="Search titles and text"
      />
      <WlSelect
        clearable
        filter
        placeholder="All repositories"
        aria-label="Repository"
        :options="repoOptions"
        option-label="label"
        option-value="value"
        :model-value="repo || null"
        @update:model-value="(value: unknown) => { repo = typeof value === 'string' ? value : '' }"
      />
      <WlButton v-if="canClearFilters" size="sm" @click="clearFilters">
        Clear filters
      </WlButton>
    </div>

    <ul v-if="entries.length" class="inbox-list" aria-label="Inbox updates">
      <li v-for="entry in entries" :key="entry.key" class="inbox-item">
        <button
          type="button"
          class="inbox-row"
          :data-row-id="entry.key"
          :aria-current="isSelected(entry) ? 'true' : undefined"
          @click="openEntry(entry)"
        >
          <span class="avatar" :class="avatarClass(entry.author)" aria-hidden="true">
            {{ initials(entry.author, entry.pr?.author_is_bot ?? false) }}
          </span>
          <span class="inbox-main">
            <span class="inbox-title">{{ entry.title }}</span>
            <span class="inbox-meta">
              <span class="type-badge">{{ entry.kind === 'pr' ? 'PR' : 'Issue' }}</span>
              {{ entry.repo }} #{{ entry.number }} &middot; {{ entry.authorLabel }}
            </span>
            <span class="inbox-reason" :class="entry.reasonTone">
              <span aria-hidden="true">{{ entry.reasonIcon }}</span>
              {{ entry.reasonText }}
            </span>
          </span>
          <span class="inbox-side">
            <span class="inbox-action">{{ entry.kind === 'pr' ? 'Open PR' : 'Read issue' }}</span>
            <time class="inbox-age" :datetime="entry.activityAt" :title="entry.activityAt">
              {{ formatRelativeTime(entry.activityAt) }}
            </time>
          </span>
        </button>
        <WlButton
          v-if="entry.unread"
          size="sm"
          :disabled="busyKey !== null"
          :aria-label="`Mark read: ${entry.repo} #${entry.number}`"
          @click="markEntryRead(entry)"
        >
          Mark read
        </WlButton>
      </li>
    </ul>

    <div v-else-if="!loading && !error && loadedKey === currentKey" class="done-view">
      <template v-if="hasLoaded && !truncated && tab === 'unread' && !repo.trim() && !q.trim() && coverageComplete && !syncing && !issuesUnavailable">
        <HorizonScene variant="clear" :dark="dark" />
        <h2 tabindex="-1">You're all caught up</h2>
        <p>No unread updates in your inbox.</p>
        <WlButton size="sm" @click="tab = 'all'">View all activity</WlButton>
      </template>
      <template v-else-if="tab === 'unread' && !repo.trim() && !q.trim()">
        <h2 tabindex="-1">No unread updates in the available data</h2>
        <p>{{ syncing ? 'Sync is still in progress.' : truncated ? 'Only part of the queue was loaded, so additional updates may be missing.' : 'Coverage is partial, so additional updates may be missing.' }}</p>
        <WlButton size="sm" @click="tab = 'all'">View all activity</WlButton>
      </template>
      <template v-else>
        <h2 tabindex="-1">No matching activity</h2>
        <p>{{ (repo || q) ? 'Try clearing the repository or search filter.' : 'No pull requests or issues were found.' }}</p>
        <WlButton v-if="repo || q" size="sm" @click="clearFilters">Clear filters</WlButton>
      </template>
    </div>
  </section>
</template>

<style scoped>
.inbox-panel {
  max-width: 960px;
  margin: 0 auto;
  padding: 32px 24px 48px;
  box-sizing: border-box;
  color: var(--prh-text);
  background: transparent;
}

.inbox-hero {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 32px;
  padding: 8px 0 28px;
}

.hero-copy {
  min-width: 0;
}

.hero-copy h1 {
  margin: 0;
  font-size: clamp(28px, 4vw, 42px);
  font-weight: 700;
  line-height: 1.1;
  letter-spacing: -0.03em;
}

.hero-subtitle {
  margin: 10px 0 0;
  color: var(--prh-muted);
  font-size: 15px;
  line-height: 1.5;
}

.hero-scene {
  flex: 0 0 min(380px, 42%);
}

.error-banner {
  display: flex;
  gap: 10px;
  align-items: flex-start;
  margin: 0 0 18px;
  padding: 12px 14px;
  border: 1px solid var(--prh-fail);
  border-radius: 10px;
  color: var(--prh-fail);
  background: color-mix(in srgb, var(--prh-fail) 10%, var(--prh-surface));
}

.inbox-subbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  border-bottom: 1px solid var(--prh-border);
}

.tab-group {
  display: flex;
  gap: 20px;
}

.tab-button {
  position: relative;
  border: 0;
  background: transparent;
  color: var(--prh-muted);
  padding: 12px 0 14px;
  font: inherit;
  font-weight: 600;
  cursor: pointer;
}

.tab-button.active {
  color: var(--prh-incoming);
  font-weight: 700;
}

.tab-button.active::after {
  content: '';
  position: absolute;
  right: 0;
  bottom: -1px;
  left: 0;
  height: 3px;
  border-radius: 3px 3px 0 0;
  background: var(--prh-incoming);
}

.filter-toggle {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  border: 1px solid var(--prh-border-control);
  border-radius: 999px;
  background: var(--prh-surface);
  color: inherit;
  padding: 8px 12px;
  font: inherit;
  cursor: pointer;
}

.filter-toggle:hover {
  background: var(--wl-bg-hover);
}

.filter-count {
  display: inline-grid;
  place-items: center;
  min-width: 20px;
  height: 20px;
  padding: 0 5px;
  border-radius: 999px;
  background: var(--h-accent-fill);
  color: var(--h-accent-ink);
  font-size: 12px;
  font-weight: 700;
}

.filter-bar {
  display: grid;
  grid-template-columns: minmax(0, 1fr) minmax(180px, 280px) auto;
  gap: 12px;
  align-items: center;
  padding: 18px 0;
}

.inbox-list {
  display: flex;
  flex-direction: column;
  list-style: none;
  margin: 18px 0 0;
  padding: 0;
  background: var(--prh-surface);
  border: 1px solid var(--prh-border);
  border-radius: 12px;
  overflow: hidden;
}

.inbox-item {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  gap: 10px;
  align-items: center;
  border-bottom: 1px solid var(--prh-border);
  padding: 6px;
}

.inbox-item:last-child {
  border-bottom: 0;
}

.inbox-row {
  display: grid;
  grid-template-columns: auto minmax(0, 1fr) auto;
  gap: 14px;
  align-items: center;
  width: 100%;
  min-width: 0;
  border: 0;
  border-radius: 10px;
  background: transparent;
  color: inherit;
  padding: 10px 12px;
  text-align: left;
  font: inherit;
  cursor: pointer;
}

.inbox-row:hover,
.inbox-row:focus-visible {
  background: var(--wl-bg-hover);
}

.inbox-row:focus-visible {
  outline: 2px solid var(--prh-incoming);
  outline-offset: 2px;
}

.avatar {
  display: grid;
  place-items: center;
  width: 40px;
  height: 40px;
  border-radius: 999px;
  color: #ffffff;
  font-size: 13px;
  font-weight: 700;
  letter-spacing: 0.04em;
}

.av-0 { background: #1e636b; }
.av-1 { background: #2d4f6e; }
.av-2 { background: #3c6654; }
.av-3 { background: #6a4f63; }
.av-4 { background: #7a5543; }
.av-5 { background: #3b5968; }

.inbox-main {
  display: flex;
  min-width: 0;
  flex-direction: column;
  gap: 5px;
}

.inbox-title {
  overflow: hidden;
  color: var(--prh-text);
  font-weight: 700;
  line-height: 1.35;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.inbox-meta {
  overflow: hidden;
  color: var(--prh-muted);
  font-size: 13px;
  line-height: 1.4;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.type-badge {
  display: inline-block;
  margin-right: 5px;
  padding: 1px 5px;
  border: 1px solid var(--prh-border);
  border-radius: 5px;
  background: var(--wl-bg-soft);
  color: var(--prh-muted);
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.03em;
}

.inbox-reason {
  display: flex;
  gap: 6px;
  align-items: center;
  font-size: 13px;
  font-weight: 600;
}

.inbox-reason.danger { color: var(--prh-fail); }
.inbox-reason.warn { color: var(--prh-warn); }
.inbox-reason.pass { color: var(--prh-pass); }
.inbox-reason.neutral { color: var(--prh-muted); }

.inbox-side {
  display: flex;
  min-width: 112px;
  flex-direction: column;
  align-items: flex-end;
  gap: 8px;
}

.inbox-action {
  color: var(--prh-incoming);
  font-size: 13px;
  font-weight: 700;
}

.inbox-row:hover .inbox-action,
.inbox-row:focus-visible .inbox-action {
  text-decoration: underline;
}

.inbox-age {
  color: var(--prh-muted);
  font-size: 12px;
  white-space: nowrap;
}

.done-view {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 12px;
  margin: 42px auto;
  padding: 32px 20px;
  border: 1px solid var(--prh-border);
  border-radius: 16px;
  background: var(--prh-surface);
  text-align: center;
}

.done-view h2 {
  margin: 0;
  font-size: 22px;
}

.done-view p {
  max-width: 520px;
  margin: 0;
  color: var(--prh-muted);
  line-height: 1.5;
}

@media (max-width: 767px) {
  .inbox-panel {
    padding: 14px 14px 36px;
  }

  .inbox-hero {
    flex-direction: row;
    align-items: center;
    gap: 12px;
    padding: 4px 0 14px;
  }

  .hero-copy h1 {
    font-size: clamp(22px, 5.5vw, 28px);
  }

  .hero-subtitle {
    margin-top: 6px;
    font-size: 13px;
  }

  .hero-scene {
    flex: 0 0 min(124px, 34%);
    width: auto;
    align-self: center;
  }

  .inbox-subbar {
    flex-direction: row;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }

  .filter-toggle {
    margin-bottom: 0;
    align-self: center;
  }

  .filter-bar {
    grid-template-columns: minmax(0, 1fr);
  }

  .inbox-item {
    grid-template-columns: minmax(0, 1fr);
  }

  .inbox-row {
    grid-template-columns: auto minmax(0, 1fr);
  }

  .inbox-side {
    grid-column: 2;
    align-items: flex-start;
    flex-direction: row;
    justify-content: space-between;
    min-width: 0;
  }

  .inbox-action {
    opacity: 1;
  }
}

@media (max-width: 480px) {
  .inbox-row {
    gap: 10px;
    padding: 8px;
  }

  .avatar {
    width: 36px;
    height: 36px;
  }
}

@media (forced-colors: active) {
  .tab-button.active {
    color: Highlight;
  }

  .tab-button.active::after {
    background: Highlight;
  }
}
</style>
