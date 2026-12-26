import type { BlockerKind, PrQueryParams, PrState, PrView, ViewQueryParams } from '../types/api'

export type BucketKey =
  | 'attention'
  | 'review'
  | 'ci'
  | 'ready'
  | 'stale'
  | 'drafts'
  | 'pinned'
  | 'unread'

export interface PrFilters {
  bucket: BucketKey | null
  q: string
  repo: string
  state: PrState
  blocker: BlockerKind | null
  snoozed: boolean
}

export const BUCKET_KEYS: readonly BucketKey[] = [
  'attention', 'review', 'ci', 'ready', 'stale', 'drafts', 'pinned', 'unread',
]

export const BLOCKER_KINDS: readonly BlockerKind[] = [
  'draft', 'merge_conflict', 'ci_failed', 'changes_requested', 'unresolved_threads', 'ci_pending',
  'review_required', 'merge_queue', 'ready_candidate', 'no_checks', 'stale', 'unknown',
  'closed', 'merged',
]

export const TABLE_COLUMNS: readonly { key: string; label: string; width: number }[] = [
  { key: 'repo_pr', label: 'Repository / PR', width: 440 },
  { key: 'size', label: 'Size', width: 135 },
  { key: 'review', label: 'Review', width: 215 },
  { key: 'ci', label: 'CI', width: 130 },
  { key: 'evidence', label: 'Evidence', width: 165 },
  { key: 'issue', label: 'Issues', width: 115 },
  { key: 'dependency', label: 'Dependency', width: 155 },
  { key: 'activity', label: 'Activity', width: 190 },
  { key: 'next', label: 'Next step', width: 230 },
]

const BUCKET_BLOCKER: Partial<Record<BucketKey, BlockerKind>> = {
  review: 'review_required',
  ci: 'ci_failed',
  ready: 'ready_candidate',
  stale: 'stale',
}

export function defaultFilters(): PrFilters {
  return { bucket: null, q: '', repo: '', state: 'open', blocker: null, snoozed: false }
}

export function toParams(view: PrView, filters: PrFilters): ViewQueryParams {
  const params: ViewQueryParams = { view, state: filters.state }
  const blocker = (filters.bucket ? BUCKET_BLOCKER[filters.bucket] : undefined) ?? filters.blocker
  if (filters.q.trim()) params.q = filters.q.trim()
  if (filters.repo) params.repo = filters.repo
  if (blocker) params.blocker = blocker
  if (filters.snoozed) params.snoozed = true
  if (filters.bucket === 'attention') params.attention = 'needs_my_attention'
  if (filters.bucket === 'drafts') params.draft = true
  if (filters.bucket === 'pinned') params.pinned = true
  if (filters.bucket === 'unread') params.unread = true
  return params
}

export function fromParams(params: PrQueryParams): PrFilters {
  const blocker = BLOCKER_KINDS.find((kind) => kind === params.blocker) ?? null
  let bucket: BucketKey | null = null
  if (params.attention === 'needs_my_attention') bucket = 'attention'
  else if (params.draft) bucket = 'drafts'
  else if (params.pinned) bucket = 'pinned'
  else if (params.unread) bucket = 'unread'
  else if (blocker) bucket = BUCKET_KEYS.find((key) => BUCKET_BLOCKER[key] === blocker) ?? null
  return {
    bucket,
    q: typeof params.q === 'string' ? params.q : '',
    repo: typeof params.repo === 'string' ? params.repo : '',
    state: params.state ?? 'open',
    blocker: bucket && BUCKET_BLOCKER[bucket] ? null : blocker,
    snoozed: params.snoozed ?? false,
  }
}
