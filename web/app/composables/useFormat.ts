import type { BundledIcon } from '~/constants/icons'
import type {
  ArtifactFreshness,
  AttentionSide,
  BlockerKind,
  CheckRunItem,
  CheckSummaryState,
} from '~/types/api'

// Verify that these values are all members of the Legato WlTone union.
export type UiTone = 'neutral' | 'accent' | 'success' | 'warning' | 'danger'

export interface UiMeta {
  label: string
  icon: BundledIcon
  tone: UiTone
}

const relative = new Intl.RelativeTimeFormat('en', { numeric: 'auto', style: 'short' })

export function formatRelativeTime(value: string | null | undefined, now: number = Date.now()): string {
  if (!value) return 'unknown'
  const time = Date.parse(value)
  if (Number.isNaN(time)) return 'unknown'
  const seconds = Math.round((time - now) / 1000)
  const abs = Math.abs(seconds)
  if (abs < 60) return relative.format(seconds, 'second')
  if (abs < 3600) return relative.format(Math.trunc(seconds / 60), 'minute')
  if (abs < 86400) return relative.format(Math.trunc(seconds / 3600), 'hour')
  if (abs < 2592000) return relative.format(Math.trunc(seconds / 86400), 'day')
  if (abs < 31536000) return relative.format(Math.trunc(seconds / 2592000), 'month')
  return relative.format(Math.trunc(seconds / 31536000), 'year')
}

/** Missing or invalid input is reported as unavailable, never as zero. */
export function formatDuration(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined || !Number.isFinite(seconds) || seconds < 0) return 'unavailable'
  const total = Math.round(seconds)
  if (total < 60) return `${total}s`
  const pad = (value: number) => String(value).padStart(2, '0')
  if (total < 3600) return `${Math.floor(total / 60)}m ${pad(total % 60)}s`
  return `${Math.floor(total / 3600)}h ${pad(Math.floor((total % 3600) / 60))}m`
}

const AGE_LABELS: Record<string, string> = {
  lt_24h: '<24h',
  d1_3: '1-3d',
  d3_7: '3-7d',
  d7_14: '7-14d',
  gt_14d: '>14d',
}

export function formatAgeBucket(bucket: string): string {
  return AGE_LABELS[bucket] ?? bucket.replaceAll('_', ' ')
}

const BLOCKERS: Record<BlockerKind, UiMeta> = {
  draft: { label: 'Draft', icon: 'lucide:git-pull-request-draft', tone: 'neutral' },
  merge_conflict: { label: 'Merge conflict', icon: 'lucide:git-merge', tone: 'danger' },
  ci_failed: { label: 'CI failed', icon: 'lucide:circle-x', tone: 'danger' },
  changes_requested: { label: 'Changes requested', icon: 'lucide:message-square-warning', tone: 'danger' },
  unresolved_threads: { label: 'Unresolved threads', icon: 'lucide:message-square', tone: 'warning' },
  ci_pending: { label: 'CI pending', icon: 'lucide:clock', tone: 'warning' },
  review_required: { label: 'Review required', icon: 'lucide:eye', tone: 'warning' },
  merge_queue: { label: 'In merge queue', icon: 'lucide:list-ordered', tone: 'accent' },
  ready_candidate: { label: 'Ready candidate', icon: 'lucide:circle-check', tone: 'success' },
  no_checks: { label: 'No checks', icon: 'lucide:circle-minus', tone: 'neutral' },
  stale: { label: 'Stale', icon: 'lucide:archive', tone: 'warning' },
  unknown: { label: 'Next step unknown', icon: 'lucide:circle-help', tone: 'neutral' },
  closed: { label: 'Closed', icon: 'lucide:circle-x', tone: 'neutral' },
  merged: { label: 'Merged', icon: 'lucide:git-merge', tone: 'accent' },
}

export function blockerMeta(kind: BlockerKind): UiMeta {
  return BLOCKERS[kind] ?? BLOCKERS.unknown
}

const ARTIFACTS: Record<ArtifactFreshness, UiMeta> = {
  current: { label: 'Current HEAD', icon: 'lucide:file-check', tone: 'success' },
  stale: { label: 'Older commit', icon: 'lucide:file-clock', tone: 'warning' },
  unbound: { label: 'Not bound to a commit', icon: 'lucide:file-question', tone: 'neutral' },
  unknown: { label: 'Freshness unknown', icon: 'lucide:circle-help', tone: 'neutral' },
  empty: { label: 'No artifacts', icon: 'lucide:file-x', tone: 'neutral' },
}

export function artifactMeta(freshness: ArtifactFreshness): UiMeta {
  return ARTIFACTS[freshness] ?? ARTIFACTS.unknown
}

export type CheckState = CheckSummaryState | 'skipped' | 'cancelled'

const CHECKS: Record<CheckState, UiMeta> = {
  success: { label: 'Passed', icon: 'lucide:circle-check', tone: 'success' },
  failure: { label: 'Failed', icon: 'lucide:circle-x', tone: 'danger' },
  pending: { label: 'Pending', icon: 'lucide:clock', tone: 'warning' },
  neutral: { label: 'Neutral', icon: 'lucide:circle', tone: 'neutral' },
  skipped: { label: 'Skipped', icon: 'lucide:circle-minus', tone: 'neutral' },
  cancelled: { label: 'Cancelled', icon: 'lucide:circle-minus', tone: 'warning' },
  none: { label: 'No checks', icon: 'lucide:circle-dashed', tone: 'neutral' },
  unknown: { label: 'Unknown', icon: 'lucide:circle-help', tone: 'neutral' },
}

export function checkMeta(state: CheckState): UiMeta {
  return CHECKS[state] ?? CHECKS.unknown
}

const RUN_WORDS: Record<string, CheckState> = {
  success: 'success',
  failure: 'failure',
  error: 'failure',
  timed_out: 'failure',
  startup_failure: 'failure',
  action_required: 'failure',
  queued: 'pending',
  in_progress: 'pending',
  waiting: 'pending',
  requested: 'pending',
  pending: 'pending',
  neutral: 'neutral',
  skipped: 'skipped',
  cancelled: 'cancelled',
}

/** The backend sends free-form status strings, so unrecognized words stay unknown. */
export function checkRunState(run: Pick<CheckRunItem, 'status' | 'conclusion'>): CheckState {
  return RUN_WORDS[(run.conclusion ?? run.status).toLowerCase()] ?? 'unknown'
}

const ATTENTION: Record<AttentionSide, UiMeta> = {
  needs_my_attention: { label: 'Needs my attention', icon: 'lucide:circle-alert', tone: 'warning' },
  waiting_on_other: { label: 'Waiting on others', icon: 'lucide:users', tone: 'neutral' },
  none: { label: 'No attention needed', icon: 'lucide:circle-minus', tone: 'neutral' },
}

export function attentionMeta(side: AttentionSide): UiMeta {
  return ATTENTION[side] ?? ATTENTION.none
}

export interface ReviewMetaInput {
  changes_requested: number
  approvals: number
}

export function reviewMeta(pr: ReviewMetaInput): UiMeta {
  if (pr.changes_requested > 0) return blockerMeta('changes_requested')
  if (pr.approvals > 0) return { label: `${pr.approvals} approved`, icon: 'lucide:circle-check', tone: 'success' }
  return { label: 'No decision', icon: 'lucide:eye', tone: 'neutral' }
}

/** Returns a normalized URL only for absolute http(s) links without credentials. */
export function safeExternalUrl(value: string | null | undefined): string | null {
  if (!value || !/^https?:\/\//i.test(value)) return null
  try {
    const url = new URL(value)
    if (url.protocol !== 'https:' && url.protocol !== 'http:') return null
    if (url.username || url.password) return null
    return url.href
  } catch {
    return null
  }
}

export function shortSha(sha: string | null | undefined): string {
  return sha ? sha.slice(0, 7) : 'unknown'
}

export function useFormat() {
  return {
    formatRelativeTime,
    formatDuration,
    formatAgeBucket,
    blockerMeta,
    artifactMeta,
    checkMeta,
    checkRunState,
    attentionMeta,
    reviewMeta,
    safeExternalUrl,
    shortSha,
  }
}
