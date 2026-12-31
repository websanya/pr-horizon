// @vitest-environment happy-dom
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import CiChecksPanel from '../app/components/CiChecksPanel.vue'
import PrDetailDrawer from '../app/components/PrDetailDrawer.vue'
import type {
  CheckRunItem, ChecksResponse, CiDetailsView, CiJobBaselineView, CiJobTimingView,
  CiWorkflowAttemptView, PrDetailResponse,
} from '../app/types/api'

const mountOptions = {
  components: {
    WlButton: { props: ['disabled', 'loading'], template: '<button type="button" :disabled="disabled"><slot /></button>' },
    WlSkeleton: { template: '<div class="skeleton" />' },
    WlDrawer: { props: ['visible'], template: '<div v-if="visible"><slot /></div>' },
    WlTabs: {
      props: ['modelValue', 'items'],
      emits: ['update:modelValue'],
      template: `<div>
        <button v-for="entry in items" :key="entry.key" type="button" :data-tab="entry.key" @click="$emit('update:modelValue', entry.key)">{{ entry.label }}</button>
        <slot name="panel" :item="items.find((entry) => entry.key === modelValue)" />
      </div>`,
    },
    WlCopyButton: { template: '<span />' },
    WlTimeline: { template: '<div />' },
  },
  stubs: {
    StatusChip: { props: ['meta', 'label'], template: '<span class="chip" :data-tone="meta.tone">{{ label ?? meta.label }}</span>' },
    ExternalLink: { props: ['url', 'label'], template: '<a :href="url ?? undefined">{{ label }}</a>' },
    DependencyGraph: { template: '<div />' },
  },
}

const REFRESH_FAILED = 'Could not refresh step timings. Showing the last loaded data.'
const LOAD_FAILED = 'Could not load step timings. Showing the check runs loaded with this pull request.'

function check(over: Partial<CheckRunItem> = {}): CheckRunItem {
  return {
    id: 'check-1', head_sha: 'headsha1234', name: 'external status', provider: 'ci', status: 'queued',
    conclusion: null, is_required: null, attempt: 1, details_url: null, started_at: null,
    completed_at: null, on_current_head: true, ...over,
  }
}

function baseline(over: Partial<CiJobBaselineView> = {}): CiJobBaselineView {
  return {
    window_days: 30, sample_size: 0, failed_count: 0, cancelled_count: 0, skipped_count: 0,
    median_run_seconds: null, deviation: 'insufficient_history', ...over,
  }
}

function job(over: Partial<CiJobTimingView> = {}): CiJobTimingView {
  return {
    job_id: 1, name: 'test', status: 'completed', conclusion: 'success', phase: 'completed',
    is_required: true, runner_profile: 'ubuntu-24.04', html_url: null, created_at: null, queued_at: null,
    first_observed_at: '2026-01-01T10:00:00Z', started_at: null, completed_at: null, wait_seconds: 12,
    wait_basis: 'exact_queued', wait_reason: 'unknown', run_seconds: 65, active_step: null, steps: [],
    baseline: baseline(), ...over,
  }
}

function workflow(over: Partial<CiWorkflowAttemptView> = {}): CiWorkflowAttemptView {
  return {
    run_id: 10, attempt: 1, latest_attempt: 1, workflow_id: 1, workflow_name: 'CI', head_sha: 'headsha1234',
    event: 'pull_request', revision_scope: 'current_head', status: 'completed', conclusion: 'success',
    html_url: null, created_at: null, run_started_at: null, updated_at: null,
    fetched_at: '2026-01-01T10:00:00Z', execution_wall_seconds: 65, total_wall_seconds: 77,
    jobs_complete: true, jobs: [job()], ...over,
  }
}

function checksResponse(
  workflows: CiWorkflowAttemptView[],
  over: Partial<CiDetailsView> = {},
  items: CheckRunItem[] = [],
): ChecksResponse {
  return {
    head_sha: 'headsha1234',
    state: 'pending',
    items,
    ci_details: { fetch_state: 'fresh', reason: null, last_fetched_at: '2026-01-01T10:00:00Z', workflows, ...over },
  }
}

const detail: PrDetailResponse = {
  pr: {
    id: 'pr-1', repo_id: 'repo-1', repo_full_name: 'octo/widgets', number: 12, title: 'Add widgets',
    url: 'https://github.com/octo/widgets/pull/12', author_login: 'octocat', author_is_bot: false,
    state: 'open', is_draft: false, base_ref: 'main', head_ref: 'feature', head_repo_full_name: 'octo/widgets',
    head_sha: 'headsha1234', labels: [], additions: 1, deletions: 0, changed_files: 1, commits: 1,
    roles: ['maintainer'], review_decision: null, approvals: 0, changes_requested: 0, unresolved_threads: 0,
    outdated_threads: 0, check_state: 'pending', checks_failed: 0, checks_pending: 1, checks_total: 1,
    mergeability: 'unknown', artifact_freshness: 'unknown', issue_count: 0, dependency_count: 0,
    created_at: '2026-01-01T09:00:00Z', updated_at: '2026-01-01T10:00:00Z', last_human_activity_at: null,
    last_activity_at: null, unread: false, pinned: false, snoozed: false, version: 1,
    triage: {
      primary_blocker: 'ci_pending', attention_side: 'waiting_on_other', reason_text: 'CI is running.',
      evidence_source: 'checks', evidence_at: null, action_label: 'Wait', action_url: null, all_signals: [],
    },
  },
  base_sha: null, changed_since_seen: false, reviews: [], threads: [], comments: [], checks: [check()],
  artifacts: [], issues: [], dependencies: [], timeline: { items: [], next_cursor: null },
}

function disclosure(wrapper: VueWrapper, label: string) {
  const found = wrapper.findAll('details').find((entry) => entry.get('summary').text().startsWith(label))
  if (!found) throw new Error(`Missing disclosure ${label}`)
  return found
}

function refreshButton(wrapper: VueWrapper) {
  const found = wrapper.findAll('button').find((entry) => entry.text() === 'Refresh timings')
  if (!found) throw new Error('Missing refresh button')
  return found
}

describe('CI checks panel', () => {
  let fetchMock: ReturnType<typeof vi.fn>
  beforeEach(() => {
    fetchMock = vi.fn()
    vi.stubGlobal('$fetch', fetchMock)
  })

  function mountRaw(fallbackChecks: CheckRunItem[] = []) {
    return mount(CiChecksPanel, {
      props: { prId: 'pr-1', headSha: 'headsha1234', fallbackChecks, active: true },
      global: mountOptions,
    })
  }

  async function mountPanel(response: ChecksResponse, fallbackChecks: CheckRunItem[] = []) {
    fetchMock.mockResolvedValue(response)
    const wrapper = mountRaw(fallbackChecks)
    await flushPromises()
    return wrapper
  }

  it('loads checks only after the Checks tab opens', async () => {
    fetchMock.mockResolvedValue(checksResponse([workflow()]))
    const wrapper = mount(PrDetailDrawer, {
      props: { visible: true, detail, loading: false, error: null, timelineLoading: false },
      global: mountOptions,
    })
    await flushPromises()
    const calls = () => fetchMock.mock.calls.filter(([url]) => String(url).endsWith('/checks'))
    expect(calls()).toHaveLength(0)

    await wrapper.get('[data-tab="checks"]').trigger('click')
    await flushPromises()
    expect(calls()).toHaveLength(1)
    expect(calls()[0]?.[0]).toBe('/api/v1/prs/pr-1/checks')
    expect(calls()[0]?.[1]?.query).toBeUndefined()
  })

  it('bypasses the cache only on manual refresh', async () => {
    const wrapper = await mountPanel(checksResponse([workflow()]))
    expect(fetchMock).toHaveBeenCalledTimes(1)
    expect(fetchMock.mock.calls[0]?.[1]?.query).toBeUndefined()

    await refreshButton(wrapper).trigger('click')
    await flushPromises()
    expect(fetchMock).toHaveBeenCalledTimes(2)
    expect(fetchMock.mock.calls[1]?.[0]).toBe('/api/v1/prs/pr-1/checks')
    expect(fetchMock.mock.calls[1]?.[1]).toMatchObject({ query: { refresh: true } })
  })

  it('keeps loaded workflows when a manual refresh fails', async () => {
    const wrapper = await mountPanel(checksResponse([workflow({ workflow_name: 'CI loaded' })]))
    fetchMock.mockRejectedValueOnce(new Error('boom'))

    await refreshButton(wrapper).trigger('click')
    await flushPromises()

    expect(wrapper.get('[role="alert"]').text()).toBe(REFRESH_FAILED)
    expect(wrapper.get('[data-section="current"]').text()).toContain('CI loaded')
    expect(wrapper.text()).not.toContain(LOAD_FAILED)
  })

  it('falls back to the pull request check runs when the first load fails', async () => {
    fetchMock.mockRejectedValue(new Error('boom'))
    const wrapper = mountRaw([check()])
    await flushPromises()

    expect(wrapper.get('[role="alert"]').text()).toBe(LOAD_FAILED)
    expect(wrapper.get('[data-section="runs"]').text()).toContain('external status')
  })

  it('reloads and shows newer check runs when the fallback checks change', async () => {
    const wrapper = await mountPanel(checksResponse([], {}, [check()]), [check()])

    await wrapper.setProps({ fallbackChecks: [check()] })
    expect(fetchMock).toHaveBeenCalledTimes(1)

    let resolve: (value: ChecksResponse) => void = () => {}
    fetchMock.mockImplementationOnce(() => new Promise<ChecksResponse>((done) => { resolve = done }))
    const newer = check({ name: 'external status rerun', status: 'completed', conclusion: 'failure', attempt: 2 })
    await wrapper.setProps({ fallbackChecks: [newer] })

    expect(fetchMock).toHaveBeenCalledTimes(2)
    expect(fetchMock.mock.calls[1]?.[1]?.query).toBeUndefined()
    expect(wrapper.get('[data-section="runs"]').text()).toContain('external status rerun')

    resolve(checksResponse([], {}, [newer, check({ id: 'check-2', name: 'server only' })]))
    await flushPromises()
    expect(wrapper.get('[data-section="runs"]').text()).toContain('server only')
  })

  it('keeps refresh=true when the fallback checks change during a manual refresh', async () => {
    const wrapper = await mountPanel(checksResponse([workflow()], {}, [check()]), [check()])

    let resolve: (value: ChecksResponse) => void = () => {}
    fetchMock.mockImplementationOnce(() => new Promise<ChecksResponse>((done) => { resolve = done }))
    await refreshButton(wrapper).trigger('click')

    const newer = check({ name: 'external status rerun', attempt: 2 })
    await wrapper.setProps({ fallbackChecks: [newer] })
    resolve(checksResponse([workflow()], {}, [newer]))
    await flushPromises()

    expect(fetchMock).toHaveBeenCalledTimes(3)
    expect(fetchMock.mock.calls[2]?.[1]).toMatchObject({ query: { refresh: true } })
  })

  it('puts current check runs before the stale workflows when the reload fails', async () => {
    const wrapper = await mountPanel(
      checksResponse([workflow({ workflow_name: 'CI loaded' })], {}, [check()]),
      [check()],
    )
    fetchMock.mockRejectedValueOnce(new Error('boom'))

    await wrapper.setProps({ fallbackChecks: [check({ name: 'external status rerun', attempt: 2 })] })
    await flushPromises()

    expect(wrapper.get('[role="alert"]').text()).toBe(REFRESH_FAILED)
    const text = wrapper.text()
    expect(text).toContain('external status rerun')
    expect(text).toContain('Check runs (current)')
    expect(text.indexOf('Check runs (current)')).toBeLessThan(text.indexOf('Actions workflows (stale snapshot)'))
    expect(disclosure(wrapper, 'Actions workflows (stale snapshot)').text()).toContain('CI loaded')
  })

  it('separates wait from run and never invents zero durations', async () => {
    const step = {
      name: 'Run tests', number: 3, status: 'in_progress', conclusion: null,
      started_at: '2026-01-01T10:00:00Z', completed_at: null, duration_seconds: 42,
    }
    const wrapper = await mountPanel(checksResponse([workflow({
      status: 'in_progress', conclusion: null, execution_wall_seconds: null, total_wall_seconds: null,
      jobs: [
        job({
          job_id: 1, status: 'in_progress', conclusion: null, phase: 'running', wait_seconds: 105,
          wait_basis: 'approx_job_created', active_step: step, steps: [step, { ...step, number: 4, name: 'Upload', duration_seconds: null }],
        }),
        job({
          job_id: 2, status: 'waiting', conclusion: null, phase: 'waiting', wait_seconds: null,
          wait_basis: 'unavailable', wait_reason: 'approval_or_protection', run_seconds: null,
        }),
        job({ job_id: 3, run_seconds: null }),
      ],
    })]))

    const running = wrapper.get('[data-job="1"]')
    expect(running.text()).toContain('Wait 1m 45s (from job creation, approx.)')
    expect(running.text()).toContain('Current step 3: Run tests (42s)')
    expect(running.text()).toContain('unavailable')

    const waiting = wrapper.get('[data-job="2"]')
    expect(waiting.text()).toContain('Wait unavailable')
    expect(waiting.text()).toContain('Run not started')
    expect(waiting.text()).toContain('Waiting for approval or protection rule')
    expect(waiting.text()).toContain('Step timings unavailable')

    expect(wrapper.get('[data-job="3"]').text()).toContain('Run unavailable')
    expect(wrapper.text()).toContain('Execution (active union): unavailable')
    expect(wrapper.text()).toContain('Total wall-clock: unavailable')
    expect(wrapper.text()).not.toMatch(/\b0s\b/)

    const steps = disclosure(wrapper, 'Steps (2)')
    expect(steps.attributes('open')).toBeUndefined()
    expect(steps.attributes('name')).toBeUndefined()
    for (const summary of wrapper.findAll('summary')) {
      expect(summary.find('h1, h2, h3, h4, h5, h6').exists()).toBe(false)
    }
  })

  it('labels skipped steps instead of showing a duration', async () => {
    const skipped = {
      name: 'Publish', number: 1, status: 'completed', conclusion: 'skipped',
      started_at: null, completed_at: null, duration_seconds: 0,
    }
    const wrapper = await mountPanel(checksResponse([workflow({
      jobs: [job({ steps: [skipped, { ...skipped, number: 2, name: 'Notify', duration_seconds: null }] })],
    })]))

    expect(wrapper.get('[data-step="1"] .step-time').text()).toBe('skipped')
    expect(wrapper.get('[data-step="2"] .step-time').text()).toBe('skipped')
    expect(wrapper.text()).not.toMatch(/\b0s\b/)
  })

  it('compares against the baseline only with enough history', async () => {
    const wrapper = await mountPanel(checksResponse([workflow({
      jobs: [
        job({
          job_id: 1, run_seconds: 300,
          baseline: baseline({
            sample_size: 5, failed_count: 1, cancelled_count: 1, median_run_seconds: 100,
            deviation: 'longer_than_usual',
          }),
        }),
        job({ job_id: 2, baseline: baseline({ sample_size: 1 }) }),
      ],
    })]))

    const slow = wrapper.get('[data-job="1"]')
    expect(slow.text()).toContain('30d median 1m 40s (n=5 successful) · 1 failed, 1 cancelled')
    expect(slow.text()).toContain('Longer than usual')

    const fresh = wrapper.get('[data-job="2"]')
    expect(fresh.text()).toContain('No 30d baseline yet (1/3 successful)')
    expect(fresh.text()).not.toContain('median')
    expect(fresh.text()).not.toContain('Longer than usual')
    expect(wrapper.text()).not.toMatch(/\bETA\b/)
  })

  it('keeps revisions separate from the current HEAD', async () => {
    const wrapper = await mountPanel(checksResponse(
      [
        workflow({ workflow_name: 'CI current', attempt: 2, latest_attempt: 2 }),
        workflow({ workflow_name: 'CI prior', attempt: 1, latest_attempt: 2, revision_scope: 'prior_attempt' }),
        workflow({ run_id: 11, workflow_name: 'CI merge', event: 'merge_group', revision_scope: 'merge_queue' }),
        workflow({ run_id: 12, workflow_name: 'CI older', head_sha: 'oldsha12345', revision_scope: 'older_commit' }),
      ],
      {},
      [check(), check({ id: 'check-old', name: 'old status', head_sha: 'oldsha12345', on_current_head: false })],
    ))

    const current = wrapper.get('[data-section="current"]')
    expect(current.text()).toContain('CI current')
    expect(current.text()).toContain('attempt 2 of 2')
    expect(current.text()).not.toContain('CI prior')
    expect(current.text()).not.toContain('CI older')

    for (const label of ['Raw check runs (1)', 'Prior attempts (1)', 'Merge queue (1)', 'Older commits (2)']) {
      const entry = disclosure(wrapper, label)
      expect(entry.attributes('open')).toBeUndefined()
      expect(entry.attributes('name')).toBeUndefined()
    }
    expect(disclosure(wrapper, 'Prior attempts').text()).toContain('CI prior')
    expect(disclosure(wrapper, 'Merge queue').text()).toContain('CI merge')
    const older = disclosure(wrapper, 'Older commits')
    expect(older.text()).toContain('CI older')
    expect(older.text()).toContain('old status')
    expect(older.text()).toContain('never carried over to the current HEAD')
  })

  it('keeps cached workflows visible when data is stale', async () => {
    const wrapper = await mountPanel(checksResponse([workflow()], { fetch_state: 'stale', reason: 'rate_limited' }))
    expect(wrapper.text()).toContain('Showing the last known snapshot. Last fetched')
    expect(wrapper.text()).toContain('GitHub rate limit reached. Showing cached timings.')
    expect(wrapper.get('[data-section="current"]').text()).toContain('CI')
  })

  it.each<[NonNullable<CiDetailsView['reason']>, string]>([
    ['forbidden', 'GitHub denied access to Actions data (check Actions read permission).'],
    ['rate_limited', 'GitHub rate limit reached. Showing cached timings.'],
    ['low_budget', 'GitHub REST budget reserve reached. Showing cached timings.'],
    ['not_found', 'GitHub could not find the workflow run.'],
    ['timeout', 'Request timed out. Showing cached timings.'],
    ['busy', 'Sync is busy. Showing cached timings.'],
    ['credentials', 'Credentials could not be read. Showing cached timings.'],
    ['partial', 'Some workflow runs or job pages could not be loaded completely.'],
    ['no_actions_runs', 'No GitHub Actions workflow runs are linked to the checks on this commit.'],
    ['truncated_runs', 'This pull request links more Actions runs than the per-request limit, so some runs were omitted.'],
    ['request_failed', 'The GitHub Actions request failed. Showing cached timings.'],
    ['internal', 'CI details could not be stored.'],
  ])('explains the %s reason code', async (reason, expected) => {
    const wrapper = await mountPanel(checksResponse([workflow()], { fetch_state: 'stale', reason }))
    expect(wrapper.get('[role="status"] .muted').text()).toBe(expected)
  })

  it('does not describe omitted runs as a loading failure', async () => {
    const wrapper = await mountPanel(checksResponse([workflow()], { fetch_state: 'partial', reason: 'truncated_runs' }))
    const banner = wrapper.get('[role="status"]')
    expect(banner.text()).toContain('Some Actions runs are not shown.')
    expect(banner.text()).toContain('some runs were omitted')
    expect(banner.text()).not.toContain('could not be loaded')
  })

  it('explains a commit without Actions runs', async () => {
    const wrapper = await mountPanel(checksResponse(
      [],
      { fetch_state: 'unavailable', reason: 'no_actions_runs', last_fetched_at: null },
      [check()],
    ))
    expect(wrapper.get('[role="status"]').text()).toContain('No GitHub Actions workflow runs are linked to the checks on this commit.')
    expect(wrapper.text()).not.toContain('Showing cached timings.')
    expect(wrapper.get('[data-section="runs"]').text()).toContain('external status')
  })

  it('explains a workflow run that cannot be found', async () => {
    const wrapper = await mountPanel(checksResponse(
      [],
      { fetch_state: 'unavailable', reason: 'not_found', last_fetched_at: null },
    ))
    expect(wrapper.get('[role="status"]').text()).toContain('GitHub could not find the workflow run.')
  })

  it('explains missing Actions access and falls back to check runs', async () => {
    const fallback = [check()]
    const wrapper = await mountPanel(
      checksResponse([], { fetch_state: 'unavailable', reason: 'forbidden', last_fetched_at: null }, fallback),
      fallback,
    )
    expect(wrapper.text()).toContain('Actions step timings are unavailable.')
    expect(wrapper.text()).toContain('check Actions read permission')
    expect(wrapper.get('[data-section="runs"]').text()).toContain('external status')
    expect(wrapper.text()).not.toContain('Passed')
    expect(wrapper.text()).not.toMatch(/\b0s\b/)
  })
})
