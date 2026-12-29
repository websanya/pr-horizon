import type { PrView } from './api'

export interface IssueComment {
  id: string
  author: string | null
  text: string
  created_at: string
}

export interface IssueRecord {
  id: string
  number: number
  title: string
  state: 'open' | 'closed'
  reason: string | null
  author: string | null
  authored: boolean
  labels: string[]
  assignees: string[]
  milestone: string | null
  created_at: string
  updated_at: string
  closed_at: string | null
  comments_count: number
  description: string
  comments: IssueComment[]
  locked: boolean
}

export interface IssueItem extends IssueRecord {
  repo_id: string
  repo_full_name: string
  maintainer: boolean
  version: number
  unread: boolean
  pinned: boolean
  snoozed_until: string | null
  stale: boolean
  assigned: boolean
  needs_attention: boolean
  linked_prs: { id: string; repo: string; number: number; title: string; state: string; view: PrView }[]
}

export const ISSUE_BUCKETS = ['attention', 'unread', 'assigned', 'unassigned', 'stale', 'pinned', 'snoozed'] as const
export type IssueBucket = typeof ISSUE_BUCKETS[number]
export interface IssueFilters {
  state: 'open' | 'closed' | 'all'
  bucket: IssueBucket | ''
  label: string
  q: string
  repo: string
}

export function issueFilters(values?: Partial<Record<keyof IssueFilters, unknown>>): IssueFilters {
  return {
    state: values?.state === 'closed' || values?.state === 'all' ? values.state : 'open',
    bucket: ISSUE_BUCKETS.find(b => b === values?.bucket) ?? '',
    label: typeof values?.label === 'string' ? values.label : '',
    q: typeof values?.q === 'string' ? values.q : '',
    repo: typeof values?.repo === 'string' ? values.repo : '',
  }
}

export interface IssueQuery {
  view?: PrView
  state?: 'open' | 'closed' | 'all'
  q?: string
  repo?: string
  bucket?: IssueBucket
  label?: string
  limit?: number
  cursor?: number
}

export interface IssueCounts {
  open: number
  closed: number
  attention: number
  assigned: number
  unassigned: number
  stale: number
  unread: number
  pinned: number
  snoozed: number
}

export interface IssuePage {
  complete: boolean
  items: IssueItem[]
  next_cursor: number | null
  total: number
  repos: string[]
  labels: string[]
  counts: IssueCounts
  maintainer_open: number
  mine_open: number
}

export type IssueActionKind = 'seen' | 'pin' | 'unpin' | 'day' | 'week' | 'unsnooze'

export interface IssueAction {
  version: number
  action: IssueActionKind
}
