<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { usePrApi } from '../composables/usePrApi'
import { formatRelativeTime, safeExternalUrl } from '../composables/useFormat'
import SafeMarkdown from './SafeMarkdown.vue'
import type { IssueAction, IssueItem } from '../types/issues'

const props = defineProps<{ id: string | null; revision: number }>()
const emit = defineEmits<{ changed: []; select: [id: string | null] }>()

const api = usePrApi()
const item = ref<IssueItem | null>(null)
const loading = ref(false)
const busy = ref(false)
const error = ref('')

const visible = computed(() => props.id !== null)
const url = computed(() => (item.value ? safeExternalUrl(`https://github.com/${item.value.repo_full_name}/issues/${item.value.number}`) : null))
const recent = computed(() => (item.value ? item.value.comments : []))

let ctrl: AbortController | null = null
let seq = 0

async function fetchDetail(): Promise<void> {
  const id = props.id
  ctrl?.abort()
  const mine = ++seq
  if (item.value?.id !== id) item.value = null
  if (!id) return
  const ac = new AbortController()
  ctrl = ac
  loading.value = true
  error.value = ''
  try {
    const detail = await api.getIssue(id, ac.signal)
    if (mine === seq) item.value = detail
  } catch (e) {
    if (mine !== seq || (e instanceof DOMException && e.name === 'AbortError')) return
    item.value = null
    error.value = 'Could not load this issue.'
  } finally {
    if (mine === seq) loading.value = false
  }
}

async function act(action: IssueAction['action']): Promise<void> {
  const current = item.value
  if (!current || busy.value) return
  busy.value = true
  error.value = ''
  try {
    const body: IssueAction = { version: current.version, action }
    await api.actOnIssue(current.id, body)
    emit('changed')
    if (props.id === current.id) await fetchDetail()
  } catch {
    if (props.id !== current.id) return
    await fetchDetail()
    if (props.id === current.id) error.value = 'Could not save your change. Review the current issue and try again.'
  } finally {
    busy.value = false
  }
}

onBeforeUnmount(() => { seq++; ctrl?.abort() })
watch([() => props.id, () => props.revision], () => { void fetchDetail() }, { immediate: true })
</script>

<template>
  <WlDrawer
    :visible="visible"
    position="right"
    size="lg"
    width="min(720px, 100vw)"
    :header="item ? `${item.repo_full_name} #${item.number}` : 'Issue'"
    @update:visible="(value: boolean) => { if (!value) emit('select', null) }"
  >
    <div v-if="loading && !item" aria-busy="true"><WlSkeleton :lines="6" /></div>
    <p v-if="error" class="alert" role="alert">✕ {{ error }}</p>

    <div v-if="item" class="body">
      <h2>{{ item.title }}</h2>

      <div class="row">
        <span class="chip" :class="item.state">{{ item.state }}</span>
        <span v-if="item.reason">{{ item.reason.replaceAll('_', ' ') }}</span>
        <span v-if="item.pinned">Pinned</span>
        <span v-if="item.snoozed_until">Snoozed until {{ formatRelativeTime(item.snoozed_until!) }}</span>
        <span v-if="item.locked">Locked</span>
        <span>{{ item.comments_count }} {{ item.comments_count === 1 ? 'comment' : 'comments' }}</span>
        <span v-if="item.milestone">Milestone: {{ item.milestone }}</span>
        <a v-if="url" :href="url" target="_blank" rel="noopener noreferrer">Open on GitHub</a>
        <span v-else>Link unavailable</span>
      </div>

      <div class="row" aria-label="Local actions">
        <WlButton size="sm" :disabled="busy || !item.unread" @click="act('seen')">Mark seen</WlButton>
        <WlButton size="sm" :aria-pressed="item.pinned" :disabled="busy" @click="act(item.pinned ? 'unpin' : 'pin')">{{ item.pinned ? 'Unpin' : 'Pin' }}</WlButton>
        <WlButton size="sm" :disabled="busy" @click="act('day')">Snooze 1 day</WlButton>
        <WlButton size="sm" :disabled="busy" @click="act('week')">Snooze 1 week</WlButton>
        <WlButton size="sm" :disabled="busy || !item.snoozed_until" @click="act('unsnooze')">Unsnooze</WlButton>
      </div>

      <section class="block">
        <h3>Description</h3>
        <SafeMarkdown v-if="item.description" :source="item.description" :external-url="url" />
        <p v-else class="desc muted">No description provided</p>
      </section>

      <section v-if="item.linked_prs.length" class="block">
        <h3>Linked pull requests</h3>
        <a v-for="pr in item.linked_prs" :key="pr.id" :href="'/?view=' + pr.view + '&amp;pr=' + encodeURIComponent(pr.id)">
          {{ pr.repo }} #{{ pr.number }} · {{ pr.title }} ({{ pr.state }})
        </a>
      </section>
      <section class="block">
        <h3>Comments</h3>
        <p v-if="recent.length < item.comments_count" class="muted">Showing the latest {{ recent.length }} of {{ item.comments_count }} comments.</p>
        <ul v-if="recent.length" class="comments">
          <li v-for="comment in recent" :key="comment.id">
            <span class="muted">{{ comment.author ?? 'unknown' }} · {{ formatRelativeTime(comment.created_at) }}</span>
            <SafeMarkdown :source="comment.text" :external-url="url" />
          </li>
        </ul>
        <p v-else class="muted">No comments</p>
      </section>

      <section class="block">
        <h3>Details</h3>
        <dl class="meta">
          <div><dt>Author</dt><dd>{{ item.author ?? 'unknown' }}</dd></div>
          <div><dt>Assignees</dt><dd>{{ item.assignees.length ? item.assignees.join(', ') : 'None' }}</dd></div>
          <div><dt>Labels</dt><dd>{{ item.labels.length ? item.labels.join(', ') : 'None' }}</dd></div>
          <div><dt>Created</dt><dd>{{ formatRelativeTime(item.created_at) }}</dd></div>
          <div><dt>Updated</dt><dd>{{ formatRelativeTime(item.updated_at) }}</dd></div>
          <div v-if="item.closed_at"><dt>Closed</dt><dd>{{ formatRelativeTime(item.closed_at!) }}</dd></div>
        </dl>
      </section>
    </div>
  </WlDrawer>
</template>

<style scoped>
h2 { font-size: var(--wl-text-lg, 1.125rem); font-weight: 650; }
h3 { font-weight: 600; }
.body { overflow-wrap: anywhere; display: flex; flex-direction: column; gap: 12px; min-width: 0; color: var(--prh-text); }
.row { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 10px; font-size: 13px; }
.chip { padding: 1px 8px; border: 1px solid var(--prh-border); border-radius: 999px; font-size: 12px; }
.chip.open { color: var(--prh-pass); border-color: var(--prh-pass); }
.chip.closed { color: var(--prh-outgoing); border-color: var(--prh-outgoing); }
.alert { margin: 0; font-size: 13px; color: var(--prh-fail); }
.block { display: flex; flex-direction: column; gap: 6px; }
.desc { margin: 0; white-space: pre-wrap; overflow-wrap: anywhere; font-size: 13px; line-height: 1.5; }
.comments { display: flex; flex-direction: column; gap: 8px; margin: 0; padding: 0; list-style: none; }
.comments li { padding: 8px; background: var(--prh-surface); border: 1px solid var(--prh-border); border-radius: 8px; }
.meta { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: 6px 12px; margin: 0; font-size: 12px; }
.meta div { display: flex; flex-direction: column; min-width: 0; }
.meta dt { color: var(--prh-muted); }
.meta dd { margin: 0; overflow-wrap: anywhere; }
.muted { color: var(--prh-muted); }
a { color: inherit; text-underline-offset: 2px; }
</style>
