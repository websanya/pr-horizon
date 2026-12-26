<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type {
  ArtifactVersionItem, CheckRunItem, DependencyEdgeItem, DependencyKind, IssueLinkKind,
  PrDetailResponse, ReviewItem, TimelineEventItem,
} from '../types/api'
import {
  artifactMeta, attentionMeta, blockerMeta, checkMeta, checkRunState, formatRelativeTime,
  safeExternalUrl, shortSha, type UiMeta,
} from '../composables/useFormat'
import StatusChip from './StatusChip.vue'
import ExternalLink from './ExternalLink.vue'

const props = defineProps<{
  visible: boolean
  detail: PrDetailResponse | null
  loading: boolean
  error: string | null
  timelineLoading: boolean
}>()

const emit = defineEmits<{
  'update:visible': [visible: boolean]
  'mark-seen': []
  pin: [pinned: boolean]
  snooze: [until: string | null]
  'load-timeline': []
  'open-pr': [id: string]
}>()

const tabs: { key: string; label: string }[] = [
  { key: 'summary', label: 'Summary' },
  { key: 'reviews', label: 'Reviews' },
  { key: 'checks', label: 'Checks' },
  { key: 'timeline', label: 'Timeline' },
  { key: 'evidence', label: 'Evidence' },
]
const tab = ref<string>('summary')
watch(() => props.detail?.pr.id, () => { tab.value = 'summary' })

const pr = computed(() => props.detail?.pr ?? null)

function subPage(suffix: 'files' | 'commits'): string | null {
  const url = safeExternalUrl(pr.value?.url)
  return url ? safeExternalUrl(`${url}/${suffix}`) : null
}

const latestReviews = computed<ReviewItem[]>(() => {
  const latest = new Map<string, ReviewItem>()
  for (const review of props.detail?.reviews ?? []) {
    const known = latest.get(review.reviewer_login)
    if (!known || review.submitted_at >= known.submitted_at) latest.set(review.reviewer_login, review)
  }
  return [...latest.values()]
})

const headChecks = computed<CheckRunItem[]>(() => props.detail?.checks.filter((c) => c.on_current_head) ?? [])
const oldChecks = computed<CheckRunItem[]>(() => props.detail?.checks.filter((c) => !c.on_current_head) ?? [])

const artifacts = computed<ArtifactVersionItem[]>(() =>
  [...(props.detail?.artifacts ?? [])].sort((a, b) => a.artifact_id.localeCompare(b.artifact_id) || b.number - a.number),
)

const looseComments = computed(() => {
  const threadIds = new Set(props.detail?.threads.map((t) => t.id) ?? [])
  return props.detail?.comments.filter((c) => c.thread_id === null || !threadIds.has(c.thread_id)) ?? []
})

function threadComments(threadId: string) {
  return props.detail?.comments.filter((c) => c.thread_id === threadId) ?? []
}

const timelineItems = computed(() =>
  (props.detail?.timeline.items ?? []).map((event) => ({
    id: event.id, key: event.id, title: event.summary, label: event.summary,
  })),
)

function eventFor(item: object): TimelineEventItem | null {
  const id = 'id' in item ? item.id : null
  return props.detail?.timeline.items.find((event) => event.id === id) ?? null
}

const REVIEW_STATES: Record<string, UiMeta> = {
  approved: { label: 'Approved', icon: 'lucide:circle-check', tone: 'success' },
  changes_requested: { label: 'Changes requested', icon: 'lucide:message-square-warning', tone: 'danger' },
  commented: { label: 'Commented', icon: 'lucide:message-square', tone: 'neutral' },
  dismissed: { label: 'Dismissed', icon: 'lucide:circle-minus', tone: 'neutral' },
  pending: { label: 'Pending', icon: 'lucide:clock', tone: 'warning' },
}

function reviewStateMeta(state: string): UiMeta {
  return REVIEW_STATES[state.toLowerCase()] ?? { label: 'Unknown review state', icon: 'lucide:circle-help', tone: 'neutral' }
}

const OUTDATED: UiMeta = { label: 'Outdated commit', icon: 'lucide:file-clock', tone: 'warning' }
const RESOLVED: UiMeta = { label: 'Resolved', icon: 'lucide:circle-check', tone: 'success' }
const UNRESOLVED: UiMeta = { label: 'Unresolved', icon: 'lucide:message-square', tone: 'warning' }
const OUTDATED_THREAD: UiMeta = { label: 'Outdated', icon: 'lucide:file-clock', tone: 'neutral' }
const CURRENT_THREAD: UiMeta = { label: 'On current diff', icon: 'lucide:file-check', tone: 'neutral' }
const CONFLICT = blockerMeta('merge_conflict')
const DRAFT = blockerMeta('draft')

const ISSUE_GROUPS: { kind: IssueLinkKind; title: string }[] = [
  { kind: 'closing', title: 'Closing issues' },
  { kind: 'mention', title: 'Mentioned issues' },
  { kind: 'cross_reference', title: 'Cross references' },
]

const DEPENDENCY_KINDS: Record<DependencyKind, UiMeta> = {
  verified: { label: 'Verified', icon: 'lucide:circle-check', tone: 'success' },
  branch_heuristic: { label: 'Branch heuristic', icon: 'lucide:circle-help', tone: 'warning' },
  cycle: { label: 'Cycle', icon: 'lucide:circle-alert', tone: 'danger' },
  deleted_branch: { label: 'Deleted or missing branch', icon: 'lucide:circle-x', tone: 'danger' },
  invisible_parent: { label: 'Invisible parent', icon: 'lucide:circle-help', tone: 'neutral' },
}

function isChild(edge: DependencyEdgeItem): boolean {
  return edge.pr_id === pr.value?.id
}

function relatedId(edge: DependencyEdgeItem): string | null {
  return isChild(edge) ? edge.parent_pr_id : edge.pr_id
}

function roleMeta(role: string): UiMeta {
  return { label: role === 'maintainer' ? 'Maintainer' : 'Author', icon: 'lucide:users', tone: 'accent' }
}

function requiredMeta(required: boolean | null): UiMeta {
  if (required === true) return { label: 'Required', icon: 'lucide:circle-alert', tone: 'warning' }
  if (required === false) return { label: 'Optional', icon: 'lucide:circle-minus', tone: 'neutral' }
  return { label: 'Requirement unknown', icon: 'lucide:circle-help', tone: 'neutral' }
}

function versionMeta(version: ArtifactVersionItem): UiMeta {
  if (version.commit_oid === null) return { label: 'No target commit', icon: 'lucide:file-question', tone: 'neutral' }
  if (version.commit_oid === pr.value?.head_sha) return { label: 'Matches HEAD', icon: 'lucide:file-check', tone: 'success' }
  const match = artifacts.value.find((a) => a.artifact_id === version.artifact_id && a.commit_oid === pr.value?.head_sha)
  const newer = match !== undefined && version.number > match.number
  return { label: newer ? 'Newer version, other commit' : 'Targets another commit', icon: 'lucide:file-clock', tone: 'warning' }
}

function initials(name: string): string {
  return name.replace(/[^a-z0-9]/gi, '').slice(0, 2).toUpperCase() || '?'
}

function snoozeFor(hours: number): void {
  emit('snooze', new Date(Date.now() + hours * 3_600_000).toISOString())
}
</script>

<template>
  <WlDrawer
    :visible="visible"
    position="right"
    size="lg"
    width="min(760px, 100vw)"
    :header="pr ? `${pr.repo_full_name} #${pr.number}` : 'Pull request'"
    @update:visible="(value: boolean) => emit('update:visible', value)"
  >
    <div v-if="loading && !detail" aria-busy="true"><WlSkeleton :lines="8" /></div>
    <p v-if="error" role="alert">✕ {{ error }}</p>

    <div v-if="detail && pr" class="body">
      <h2>{{ pr.title }}</h2>
      <div class="row">
        <ExternalLink :url="safeExternalUrl(pr.url)" label="Open PR" />
        <ExternalLink :url="subPage('files')" label="Files" />
        <ExternalLink :url="subPage('commits')" label="Commits" />
        <code>{{ shortSha(pr.head_sha) }}</code>
        <template v-if="pr.head_sha">
          <WlCopyButton :text="shortSha(pr.head_sha)" label="Copy short SHA" size="sm" />
          <WlCopyButton :text="pr.head_sha" label="Copy full SHA" size="sm" />
        </template>
      </div>
      <div class="row">
        <StatusChip v-for="role in pr.roles" :key="role" :meta="roleMeta(role)" />
        <StatusChip v-if="pr.is_draft" :meta="DRAFT" />
        <StatusChip v-if="pr.mergeability === 'conflicting'" :meta="CONFLICT" />
        <span v-else>{{ pr.mergeability === 'mergeable' ? '✓ No conflicts' : '? Conflict state unknown' }}</span>
        <span v-if="detail.changed_since_seen">● Changed since last seen</span>
      </div>

      <section class="banner" aria-label="Leading blocker">
        <div class="row">
          <StatusChip :meta="blockerMeta(pr.triage.primary_blocker)" />
          <StatusChip :meta="attentionMeta(pr.triage.attention_side)" />
        </div>
        <p>{{ pr.triage.reason_text }}</p>
        <p class="muted">
          Evidence source: {{ pr.triage.evidence_source }}.
          Observed {{ formatRelativeTime(pr.triage.evidence_at) }}.
        </p>
        <ExternalLink
          v-if="pr.triage.action_url"
          :url="safeExternalUrl(pr.triage.action_url)"
          :label="pr.triage.action_label || 'Open next step'"
        />
        <p v-else>{{ pr.triage.action_label }}</p>
      </section>

      <div class="row" aria-label="Local actions">
        <WlButton size="sm" :disabled="!pr.unread && !detail.changed_since_seen" @click="emit('mark-seen')">Mark seen</WlButton>
        <WlButton size="sm" :aria-pressed="pr.pinned" @click="emit('pin', !pr.pinned)">{{ pr.pinned ? 'Unpin' : 'Pin' }}</WlButton>
        <WlButton size="sm" @click="snoozeFor(24)">Snooze 24h</WlButton>
        <WlButton size="sm" @click="snoozeFor(168)">Snooze 7d</WlButton>
        <WlButton size="sm" :disabled="!pr.snoozed" @click="emit('snooze', null)">Clear snooze</WlButton>
        <span v-if="pr.snoozed" class="muted">Snoozed</span>
      </div>

      <WlTabs v-model="tab" :items="tabs">
        <template #panel="{ item }">
          <div v-if="item.key === 'summary'">
            <p>+{{ pr.additions }} / -{{ pr.deletions }} in {{ pr.changed_files }} files, {{ pr.commits }} commits</p>
            <p>
              Base <code>{{ pr.repo_full_name }}:{{ pr.base_ref }}</code> at <code>{{ shortSha(detail.base_sha) }}</code><br>
              Head <code>{{ pr.head_repo_full_name ?? 'repository unavailable' }}:{{ pr.head_ref }}</code>
            </p>
            <h3>All signals</h3>
            <ul>
              <li v-for="(signal, index) in pr.triage.all_signals" :key="index">
                <StatusChip :meta="blockerMeta(signal.kind)" />
                <StatusChip :meta="attentionMeta(signal.attention_side)" />
                <span>{{ signal.reason_text }}</span>
                <span class="muted">{{ signal.evidence_source }}, {{ formatRelativeTime(signal.evidence_at) }}</span>
                <ExternalLink v-if="signal.action_url" :url="safeExternalUrl(signal.action_url)" :label="signal.action_label || 'Source'" />
              </li>
              <li v-if="!pr.triage.all_signals.length">No signals reported</li>
            </ul>
            <template v-for="group in ISSUE_GROUPS" :key="group.kind">
              <h3>{{ group.title }}</h3>
              <ul>
                <li v-for="issue in detail.issues.filter((i) => i.link_kind === group.kind)" :key="issue.id">
                  <ExternalLink
                    :url="issue.visible ? safeExternalUrl(issue.url) : null"
                    :label="`${issue.issue_repo}#${issue.issue_number}`"
                  />
                  <span v-if="issue.visible">{{ issue.title ?? 'Title unavailable' }} ({{ issue.state ?? 'unknown' }})</span>
                  <span v-else class="muted">Not visible to you</span>
                </li>
                <li v-if="!detail.issues.some((i) => i.link_kind === group.kind)" class="muted">None</li>
              </ul>
            </template>
            <h3>Stacked PR dependencies</h3>
            <ul>
              <li v-for="edge in detail.dependencies" :key="edge.id">
                <span>{{ isChild(edge) ? `Depends on ${edge.parent_label}` : 'Blocks another pull request' }}</span>
                <StatusChip :meta="DEPENDENCY_KINDS[edge.kind]" />
                <span class="muted">{{ edge.evidence }}</span>
                <WlButton v-if="relatedId(edge)" size="sm" @click="emit('open-pr', relatedId(edge) ?? '')">View here</WlButton>
              </li>
              <li v-if="!detail.dependencies.length" class="muted">None found</li>
            </ul>
          </div>

          <div v-else-if="item.key === 'reviews'">
            <h3>Latest review per reviewer</h3>
            <ul>
              <li v-for="review in latestReviews" :key="review.id">
                <span class="initials" aria-hidden="true">{{ initials(review.reviewer_login) }}</span>
                <strong>{{ review.reviewer_login }}{{ review.reviewer_is_bot ? ' (bot)' : '' }}</strong>
                <StatusChip :meta="reviewStateMeta(review.state)" />
                <StatusChip v-if="!review.on_current_head" :meta="OUTDATED" :label="`Outdated at ${shortSha(review.commit_sha)}`" />
                <span class="muted">{{ formatRelativeTime(review.submitted_at) }}</span>
                <p v-if="review.body_excerpt" class="excerpt">{{ review.body_excerpt }}</p>
              </li>
              <li v-if="!latestReviews.length">No reviews</li>
            </ul>
            <h3>Review threads</h3>
            <ul>
              <li v-for="thread in detail.threads" :key="thread.id">
                <code>{{ thread.path ?? 'General' }}{{ thread.line === null ? '' : `:${thread.line}` }}</code>
                <StatusChip :meta="thread.is_resolved ? RESOLVED : UNRESOLVED" />
                <StatusChip :meta="thread.is_outdated ? OUTDATED_THREAD : CURRENT_THREAD" />
                <span class="muted">{{ formatRelativeTime(thread.updated_at) }}</span>
                <p v-for="comment in threadComments(thread.id)" :key="comment.id" class="excerpt">
                  <strong>{{ comment.author_login }}{{ comment.author_is_bot ? ' (bot)' : '' }}:</strong> {{ comment.body_excerpt ?? 'No excerpt' }}
                </p>
              </li>
              <li v-if="!detail.threads.length">No review threads</li>
            </ul>
            <h3>Comments</h3>
            <ul>
              <li v-for="comment in looseComments" :key="comment.id">
                <strong>{{ comment.author_login }}{{ comment.author_is_bot ? ' (bot)' : '' }}</strong>
                <span class="muted">{{ comment.kind }}, {{ formatRelativeTime(comment.created_at) }}</span>
                <p class="excerpt">{{ comment.body_excerpt ?? 'No excerpt' }}</p>
              </li>
              <li v-if="!looseComments.length">No comments</li>
            </ul>
          </div>

          <div v-else-if="item.key === 'checks'">
            <h3>Current HEAD {{ shortSha(pr.head_sha) }}</h3>
            <ul>
              <li v-for="check in headChecks" :key="check.id">
                <StatusChip :meta="checkMeta(checkRunState(check))" />
                <ExternalLink :url="safeExternalUrl(check.details_url)" :label="check.name" />
                <StatusChip :meta="requiredMeta(check.is_required)" />
                <span class="muted">{{ check.provider }}, attempt {{ check.attempt }}</span>
              </li>
              <li v-if="!headChecks.length">No checks reported for this commit</li>
            </ul>
            <template v-if="oldChecks.length">
              <h3>Older commits</h3>
              <p class="muted">These results are never carried over to the current HEAD.</p>
              <ul>
                <li v-for="check in oldChecks" :key="check.id">
                  <code>{{ shortSha(check.head_sha) }}</code>
                  <StatusChip :meta="checkMeta(checkRunState(check))" />
                  <ExternalLink :url="safeExternalUrl(check.details_url)" :label="check.name" />
                </li>
              </ul>
            </template>
            <p class="muted">Deployment status may be missing if the token lacks the deployments read permission.</p>
          </div>

          <div v-else-if="item.key === 'timeline'">
            <WlTimeline :items="timelineItems">
              <template #content="{ item: entry }">
                <div v-if="eventFor(entry)">
                  <strong>{{ eventFor(entry)?.summary }}</strong>
                  <p class="muted">
                    {{ eventFor(entry)?.actor_login ?? 'unknown actor' }}{{ eventFor(entry)?.actor_is_bot ? ' (bot)' : '' }} · {{ eventFor(entry)?.event_type }}<br>
                    Source time: {{ formatRelativeTime(eventFor(entry)?.source_at) }}.
                    Observed: {{ formatRelativeTime(eventFor(entry)?.observed_at) }}.
                  </p>
                  <ExternalLink v-if="eventFor(entry)?.url" :url="safeExternalUrl(eventFor(entry)?.url)" label="Event" />
                </div>
              </template>
              <template #empty>No events recorded</template>
            </WlTimeline>
            <WlButton v-if="detail.timeline.next_cursor" size="sm" :loading="timelineLoading" @click="emit('load-timeline')">Load more events</WlButton>
          </div>

          <div v-else>
            <p><strong>Metadata only; body is never fetched, stored, or rendered</strong></p>
            <StatusChip :meta="artifactMeta(pr.artifact_freshness)" />
            <ul>
              <li v-for="version in artifacts" :key="version.version_id">
                <span>{{ version.name }} v{{ version.number }}</span>
                <span>{{ version.artifact_type }}</span>
                <code>{{ shortSha(version.commit_oid) }}</code>
                <StatusChip :meta="versionMeta(version)" />
                <StatusChip :meta="artifactMeta(version.freshness)" />
                <span class="muted">{{ version.actor_login ?? 'unknown author' }}, {{ formatRelativeTime(version.updated_at) }}</span>
              </li>
            </ul>
          </div>
        </template>
      </WlTabs>
    </div>
  </WlDrawer>
</template>

<style scoped>
.body { display: grid; gap: 12px; }
h2 { margin: 0; font-size: 18px; overflow-wrap: anywhere; }
h3 { font-size: 14px; margin: 14px 0 6px; }
.row, li { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
ul { list-style: none; padding: 0; margin: 0; display: grid; gap: 8px; }
.banner { border: 1px solid color-mix(in srgb, currentColor 30%, transparent); border-radius: 8px; padding: 10px; }
.muted { opacity: 0.72; font-size: 12px; }
.excerpt { flex-basis: 100%; margin: 2px 0; white-space: pre-wrap; overflow-wrap: anywhere; }
.initials { display: inline-grid; place-items: center; width: 24px; height: 24px; border: 1px solid currentColor; border-radius: 50%; font-size: 10px; }
:deep(.wl-tabs__list) { flex-wrap: nowrap; overflow-x: auto; -webkit-overflow-scrolling: touch; scrollbar-width: thin; }
:deep(.wl-tab) { flex: 0 0 auto; white-space: nowrap; }
</style>
