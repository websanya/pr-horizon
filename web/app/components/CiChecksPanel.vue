<script setup lang="ts">
import { computed, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import type {
  CheckRunItem, ChecksResponse, CiJobBaselineView, CiJobTimingView, CiRevisionScope,
  CiWaitBasis, CiWaitReason, CiWorkflowAttemptView,
} from '../types/api'
import {
  checkMeta, checkRunState, formatDuration, formatRelativeTime, safeExternalUrl, shortSha,
  type UiMeta,
} from '../composables/useFormat'
import { usePrApi } from '../composables/usePrApi'
import StatusChip from './StatusChip.vue'
import ExternalLink from './ExternalLink.vue'

const props = defineProps<{
  prId: string
  headSha: string | null
  fallbackChecks: CheckRunItem[]
  active: boolean
}>()

const api = usePrApi()
const response = shallowRef<ChecksResponse | null>(null)
const loading = ref(false)
const error = ref<string | null>(null)
// True while the loaded response predates the check runs passed in by the parent.
const checksDirty = ref(false)
// True after a failed reload of a dirty snapshot, until a load succeeds or the PR or head changes.
const staleSnapshot = ref(false)
let controller: AbortController | null = null
let sequence = 0
// A forced refresh that has not finished yet; reloads that supersede it inherit it.
let pendingRefresh = false

const fallbackFingerprint = computed(() =>
  props.fallbackChecks
    .map((check) => `${check.id}:${check.head_sha}:${check.status}:${check.conclusion ?? ''}:${check.attempt}`)
    .join('|'),
)

function cancel(): void {
  sequence++
  controller?.abort()
  controller = null
  loading.value = false
}

async function load(refresh = false): Promise<void> {
  if (!props.active || !props.prId) return
  const force = refresh || pendingRefresh
  pendingRefresh = force
  cancel()
  const request = new AbortController()
  const current = sequence
  controller = request
  loading.value = true
  error.value = null
  try {
    const result = await api.getChecks(props.prId, request.signal, force)
    if (current !== sequence || request.signal.aborted) return
    response.value = result
    checksDirty.value = false
    staleSnapshot.value = false
  } catch (cause) {
    if (current !== sequence || request.signal.aborted) return
    if (cause instanceof Error && cause.name === 'AbortError') return
    staleSnapshot.value = checksDirty.value && response.value !== null
    error.value = response.value
      ? 'Could not refresh step timings. Showing the last loaded data.'
      : 'Could not load step timings. Showing the check runs loaded with this pull request.'
  } finally {
    if (current === sequence) {
      loading.value = false
      pendingRefresh = false
    }
  }
}

// A new head commit invalidates the snapshot the same way a new PR does.
// Newer check runs on the same head keep the snapshot but trigger a reload.
watch(
  [() => props.prId, () => props.headSha, () => props.active, fallbackFingerprint],
  ([id, sha, active, fingerprint], [oldId, oldSha, , oldFingerprint]) => {
    if (id !== oldId || sha !== oldSha) {
      pendingRefresh = false
      cancel()
      response.value = null
      error.value = null
      checksDirty.value = false
      staleSnapshot.value = false
    } else if (fingerprint !== oldFingerprint) {
      checksDirty.value = true
    }
    if (active && id) void load(false)
    else cancel()
  },
  { immediate: true },
)
onBeforeUnmount(cancel)

const details = computed(() => response.value?.ci_details ?? null)
const currentSha = computed(() => response.value?.head_sha ?? props.headSha)
const checks = computed(() => {
  if (checksDirty.value || !response.value) return props.fallbackChecks
  return response.value.items
})
const headChecks = computed(() => checks.value.filter((check) => check.on_current_head))
const oldChecks = computed(() => checks.value.filter((check) => !check.on_current_head))

function workflowsIn(scope: CiRevisionScope): CiWorkflowAttemptView[] {
  return details.value?.workflows.filter((workflow) => workflow.revision_scope === scope) ?? []
}

const currentHeadWorkflows = computed(() => workflowsIn('current_head'))
const priorAttempts = computed(() => workflowsIn('prior_attempt'))
const mergeQueueWorkflows = computed(() => workflowsIn('merge_queue'))
const olderCommitWorkflows = computed(() => workflowsIn('older_commit'))

interface Section {
  key: 'current' | 'runs' | 'prior' | 'merge' | 'older'
  title: string
  collapsible: boolean
  note: string | null
  workflows: CiWorkflowAttemptView[]
  checks: CheckRunItem[]
}

const sections = computed<Section[]>(() => {
  const list: Section[] = []
  const hasCurrent = currentHeadWorkflows.value.length > 0
  const stale = checksDirty.value && staleSnapshot.value
  if (hasCurrent) {
    list.push({
      key: 'current',
      title: stale ? 'Actions workflows (stale snapshot)' : 'Actions workflows',
      collapsible: stale,
      note: null,
      workflows: currentHeadWorkflows.value,
      checks: [],
    })
  }
  if (!hasCurrent || stale || headChecks.value.length) {
    const runs: Section = {
      key: 'runs',
      title: stale ? 'Check runs (current)' : hasCurrent ? `Raw check runs (${headChecks.value.length})` : 'Check runs',
      collapsible: hasCurrent && !stale,
      note: null,
      workflows: [],
      checks: headChecks.value,
    }
    if (stale) list.unshift(runs)
    else list.push(runs)
  }
  if (priorAttempts.value.length) {
    list.push({
      key: 'prior',
      title: `Prior attempts (${priorAttempts.value.length})`,
      collapsible: true,
      note: 'Earlier attempts on the same run ID do not replace the current attempt result.',
      workflows: priorAttempts.value,
      checks: [],
    })
  }
  if (mergeQueueWorkflows.value.length) {
    list.push({
      key: 'merge',
      title: `Merge queue (${mergeQueueWorkflows.value.length})`,
      collapsible: true,
      note: 'Merge queue runs are reported separately from the current HEAD.',
      workflows: mergeQueueWorkflows.value,
      checks: [],
    })
  }
  const olderCount = olderCommitWorkflows.value.length + oldChecks.value.length
  if (olderCount) {
    list.push({
      key: 'older',
      title: `Older commits (${olderCount})`,
      collapsible: true,
      note: 'These results are never carried over to the current HEAD.',
      workflows: olderCommitWorkflows.value,
      checks: oldChecks.value,
    })
  }
  return list
})

// `cached` marks transient failures where earlier timings remain on screen.
const REASONS: Record<string, { text: string; cached: boolean }> = {
  forbidden: { text: 'GitHub denied access to Actions data (check Actions read permission).', cached: false },
  rate_limited: { text: 'GitHub rate limit reached.', cached: true },
  low_budget: { text: 'GitHub REST budget reserve reached.', cached: true },
  not_found: { text: 'GitHub could not find the workflow run.', cached: false },
  timeout: { text: 'Request timed out.', cached: true },
  busy: { text: 'Sync is busy.', cached: true },
  credentials: { text: 'Credentials could not be read.', cached: true },
  partial: { text: 'Some workflow runs or job pages could not be loaded completely.', cached: false },
  no_actions_runs: { text: 'No GitHub Actions workflow runs are linked to the checks on this commit.', cached: false },
  truncated_runs: { text: 'This pull request links more Actions runs than the per-request limit, so some runs were omitted.', cached: false },
  request_failed: { text: 'The GitHub Actions request failed.', cached: true },
  internal: { text: 'CI details could not be stored.', cached: false },
}

function reasonText(reason: string | null, hasCache: boolean): string | null {
  if (!reason) return null
  const known = Object.hasOwn(REASONS, reason) ? REASONS[reason] : undefined
  if (!known) return 'GitHub Actions data could not be refreshed.'
  return known.cached && hasCache ? `${known.text} Showing cached timings.` : known.text
}

const banner = computed(() => {
  const value = details.value
  if (!value) return null
  const reason = reasonText(value.reason, value.workflows.length > 0)
  if (value.fetch_state === 'fresh') return reason ? { title: reason, reason: null } : null
  const fetched = `Last fetched ${formatRelativeTime(value.last_fetched_at)}.`
  if (value.fetch_state === 'stale') {
    return { title: `Showing the last known snapshot. ${fetched}`, reason }
  }
  if (value.fetch_state === 'partial') {
    if (value.reason === 'truncated_runs') {
      return { title: `Some Actions runs are not shown. ${fetched}`, reason }
    }
    return {
      title: `Some workflow runs or job pages could not be loaded completely. ${fetched}`,
      reason: value.reason === 'partial' ? null : reason,
    }
  }
  return {
    title: 'Actions step timings are unavailable.',
    reason: reason ?? (value.fetch_state === 'unknown'
      ? 'They have not been collected for this pull request yet.'
      : 'GitHub did not provide Actions data for this pull request.'),
  }
})

const QUEUED: UiMeta = { label: 'Queued', icon: 'lucide:clock', tone: 'neutral' }
const WAITING: UiMeta = { label: 'Waiting', icon: 'lucide:hourglass', tone: 'neutral' }
const RUNNING: UiMeta = { label: 'Running', icon: 'lucide:refresh-cw', tone: 'neutral' }
const LONGER: UiMeta = { label: 'Longer than usual', icon: 'lucide:hourglass', tone: 'warning' }
const INCOMPLETE: UiMeta = { label: 'Incomplete job list', icon: 'lucide:alert-triangle', tone: 'warning' }

function jobMeta(job: CiJobTimingView): UiMeta {
  if (job.phase === 'queued') return QUEUED
  if (job.phase === 'waiting') return WAITING
  if (job.phase === 'running') return RUNNING
  return checkMeta(checkRunState(job))
}

function requiredMeta(required: boolean | null): UiMeta {
  if (required === true) return { label: 'Required', icon: 'lucide:circle-alert', tone: 'warning' }
  if (required === false) return { label: 'Optional', icon: 'lucide:circle-minus', tone: 'neutral' }
  return { label: 'Requirement unknown', icon: 'lucide:circle-help', tone: 'neutral' }
}

const WAIT_BASIS: Record<Exclude<CiWaitBasis, 'unavailable'>, string> = {
  exact_queued: 'queued',
  approx_job_created: 'from job creation, approx.',
  approx_run_started: 'from run start, approx.',
  approx_first_observed: 'since observed, approx.',
}

const WAIT_REASONS: Record<Exclude<CiWaitReason, 'unknown'>, string> = {
  approval_or_protection: 'Waiting for approval or protection rule',
  dependencies: 'Waiting on dependencies',
  runner: 'Waiting for runner',
}

function waitText(job: CiJobTimingView): string {
  if (job.wait_seconds === null || job.wait_basis === 'unavailable') return 'Wait unavailable'
  return `Wait ${formatDuration(job.wait_seconds)} (${WAIT_BASIS[job.wait_basis]})`
}

function runText(job: CiJobTimingView): string {
  if (job.phase === 'queued' || job.phase === 'waiting') return 'Run not started'
  if (job.phase === 'skipped') return 'Skipped'
  if (job.run_seconds === null) return 'Run unavailable'
  return `Run ${formatDuration(job.run_seconds)}`
}

function hasMedian(baseline: CiJobBaselineView): boolean {
  return baseline.deviation !== 'insufficient_history' && baseline.median_run_seconds !== null
}

function baselineText(baseline: CiJobBaselineView): string {
  if (!hasMedian(baseline)) {
    return `No ${baseline.window_days}d baseline yet (${baseline.sample_size}/3 successful)`
  }
  const median = `${baseline.window_days}d median ${formatDuration(baseline.median_run_seconds)} (n=${baseline.sample_size} successful)`
  const outcomes = [
    baseline.failed_count > 0 ? `${baseline.failed_count} failed` : '',
    baseline.cancelled_count > 0 ? `${baseline.cancelled_count} cancelled` : '',
    baseline.skipped_count > 0 ? `${baseline.skipped_count} skipped` : '',
  ].filter(Boolean).join(', ')
  return outcomes ? `${median} · ${outcomes}` : median
}

function attemptLabel(workflow: CiWorkflowAttemptView): string {
  return workflow.latest_attempt > 1
    ? `attempt ${workflow.attempt} of ${workflow.latest_attempt}`
    : `attempt ${workflow.attempt}`
}
</script>

<template>
  <div class="panel" :aria-busy="loading">
    <div class="row">
      <h3>Current HEAD {{ shortSha(currentSha) }}</h3>
      <span v-if="details?.fetch_state === 'fresh'" class="muted">Updated {{ formatRelativeTime(details.last_fetched_at) }}</span>
      <WlButton size="sm" :loading="loading" @click="load(true)">Refresh timings</WlButton>
    </div>

    <p v-if="error" role="alert" class="banner">{{ error }}</p>
    <div v-if="banner" class="banner" role="status">
      <p>{{ banner.title }}</p>
      <p v-if="banner.reason" class="muted">{{ banner.reason }}</p>
    </div>
    <div v-if="loading && !response"><WlSkeleton :lines="4" /></div>

    <component
      :is="section.collapsible ? 'details' : 'section'"
      v-for="section in sections"
      :key="section.key"
      :data-section="section.key"
      :class="['section', { disclosure: section.collapsible }]"
    >
      <component :is="section.collapsible ? 'summary' : 'h3'">{{ section.title }}</component>
      <p v-if="section.note" class="muted">{{ section.note }}</p>

      <article
        v-for="workflow in section.workflows"
        :key="`${workflow.run_id}:${workflow.attempt}`"
        class="workflow"
      >
        <div class="row">
          <h4>{{ workflow.workflow_name }}</h4>
          <StatusChip :meta="checkMeta(checkRunState(workflow))" />
          <ExternalLink :url="safeExternalUrl(workflow.html_url)" label="Open run" />
          <span class="muted">{{ workflow.event }}, {{ attemptLabel(workflow) }}</span>
          <code v-if="section.key !== 'current'">{{ shortSha(workflow.head_sha) }}</code>
        </div>
        <div class="row">
          <span>Execution (active union): {{ formatDuration(workflow.execution_wall_seconds) }}</span>
          <span>Total wall-clock: {{ formatDuration(workflow.total_wall_seconds) }}</span>
          <StatusChip v-if="!workflow.jobs_complete" :meta="INCOMPLETE" />
        </div>

        <ul>
          <li v-for="job in workflow.jobs" :key="job.job_id" class="job" :data-job="job.job_id">
            <div class="row">
              <StatusChip :meta="jobMeta(job)" />
              <ExternalLink :url="safeExternalUrl(job.html_url)" :label="job.name" />
              <StatusChip :meta="requiredMeta(job.is_required)" />
              <code v-if="job.runner_profile">{{ job.runner_profile }}</code>
            </div>
            <div class="row">
              <span>{{ waitText(job) }}</span>
              <span>{{ runText(job) }}</span>
              <span v-if="job.wait_reason !== 'unknown'" class="muted">{{ WAIT_REASONS[job.wait_reason] }}</span>
            </div>
            <p v-if="job.active_step">
              Current step {{ job.active_step.number }}: {{ job.active_step.name }} ({{ formatDuration(job.active_step.duration_seconds) }})
            </p>
            <div class="row">
              <span class="muted">{{ baselineText(job.baseline) }}</span>
              <StatusChip v-if="hasMedian(job.baseline) && job.baseline.deviation === 'longer_than_usual'" :meta="LONGER" />
            </div>
            <details class="disclosure">
              <summary>Steps ({{ job.steps.length }})</summary>
              <ul v-if="job.steps.length">
                <li v-for="step in job.steps" :key="step.number" class="row" :data-step="step.number">
                  <span class="muted">{{ step.number }}.</span>
                  <StatusChip :meta="checkMeta(checkRunState(step))" />
                  <span>{{ step.name }}</span>
                  <span class="muted step-time">{{ checkRunState(step) === 'skipped' ? 'skipped' : formatDuration(step.duration_seconds) }}</span>
                </li>
              </ul>
              <p v-else class="muted">Step timings unavailable</p>
            </details>
          </li>
        </ul>
        <p v-if="!workflow.jobs.length" class="muted">No jobs recorded</p>
      </article>

      <ul v-if="section.checks.length">
        <li v-for="check in section.checks" :key="check.id" class="row">
          <code v-if="section.key === 'older'">{{ shortSha(check.head_sha) }}</code>
          <StatusChip :meta="checkMeta(checkRunState(check))" />
          <ExternalLink :url="safeExternalUrl(check.details_url)" :label="check.name" />
          <StatusChip :meta="requiredMeta(check.is_required)" />
          <span class="muted">{{ check.provider }}, attempt {{ check.attempt }}</span>
        </li>
      </ul>
      <p v-else-if="section.key === 'runs' && !(loading && !response)">No checks reported for this commit</p>
    </component>

    <p class="muted">Deployment status may be missing if the token lacks the deployments read permission.</p>
  </div>
</template>

<style scoped>
.panel, .section, .workflow, .job { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--wl-space-8); min-width: 0; overflow-wrap: anywhere; }
.row { display: flex; flex-wrap: wrap; align-items: center; gap: var(--wl-space-8); }
h3, h4, p { margin: 0; }
h3, h4 { font-weight: 600; }
h3 { font-size: 14px; }
h4 { font-size: 13px; }
ul { list-style: none; padding: 0; margin: 0; display: grid; gap: var(--wl-space-8); }
.workflow, .banner { border: 1px solid var(--prh-border); border-radius: var(--wl-radius, 8px); padding: var(--wl-space-8); }
.job + .job { border-top: 1px solid var(--prh-border); padding-top: var(--wl-space-8); }
.disclosure { display: block; }
.disclosure > * + * { margin-top: var(--wl-space-8); }
summary { display: flex; align-items: center; gap: var(--wl-space-4); list-style: none; cursor: pointer; }
summary::-webkit-details-marker { display: none; }
summary::before { content: '\203A'; display: inline-block; }
details[open] > summary::before { transform: rotate(90deg); }
.muted { color: var(--prh-muted); font-size: 12px; }
</style>
