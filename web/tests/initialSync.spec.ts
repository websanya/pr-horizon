// @vitest-environment happy-dom
import { mount } from '@vue/test-utils'
import { nextTick } from 'vue'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import AuthGate from '../app/components/AuthGate.vue'
import PrDetailDrawer from '../app/components/PrDetailDrawer.vue'
import AnalyticsPanel from '../app/components/AnalyticsPanel.vue'
import IssuesPanel from '../app/components/IssuesPanel.vue'
import AppHeader from '../app/components/AppHeader.vue'
import CoverageDiagnostics from '../app/components/CoverageDiagnostics.vue'
import RepositoryOnboarding from '../app/components/RepositoryOnboarding.vue'
import Index from '../app/pages/index.vue'
import type { AuthStatusResponse, SyncStatusEvent } from '../app/types/api'

const api = vi.hoisted(() => ({
  unauthorized: null as null | (() => void),
  getAuthStatus: vi.fn(),
  listPrs: vi.fn(),
  getPrDetail: vi.fn(),
  getMe: vi.fn(),
  getScopes: vi.fn(),
  getPreferences: vi.fn(),
  triggerSync: vi.fn(),
  startGithubManifest: vi.fn(),
  forgetGithubManifest: vi.fn(),
  logout: vi.fn(),
}))

vi.mock('../app/composables/usePrApi', () => ({
  errorStatus: () => 500,
  setCsrfToken: vi.fn(),
  setUnauthorizedHandler: (fn: (() => void) | null) => { api.unauthorized = fn },
  usePrApi: () => api,
}))
vi.mock('../app/composables/useTheme', () => ({
  useTheme: () => ({
    theme: 'horizon-cloud',
    appearance: 'system',
    isDark: false,
    setAppearance: vi.fn(),
    setTheme: vi.fn(),
    toggleTheme: vi.fn(),
  }),
}))

class FakeEventSource {
  static instances: FakeEventSource[] = []
  readyState = 1
  onmessage: ((event: MessageEvent<string>) => void) | null = null

  constructor(_url: string) { FakeEventSource.instances.push(this) }
  addEventListener(): void {}
  close(): void { this.readyState = 2 }
}

function status(patch: Partial<AuthStatusResponse> = {}): AuthStatusResponse {
  return {
    demo_mode: false, local_auth_required: true, authenticated: true, github_connected: true,
    github_app_configured: true, master_key_configured: true, auth_mode: 'pat', login: 'octo',
    csrf_token: 'csrf-token-value', coverage_complete: true, last_sync_at: null,
    sync_in_progress: true, rate_budget: null, sync_error: null, ...patch,
  }
}

function syncEvent(phase = 'syncing'): SyncStatusEvent {
  return { phase, processed: 1, total: 4, coverage_complete: false, message: null, at: '2026-12-27T00:00:00Z' }
}

async function settle(rounds = 8): Promise<void> {
  for (let i = 0; i < rounds; i += 1) await nextTick()
}

function render() {
  return mount(Index, { shallow: true, global: { stubs: { WlButton: { template: '<button><slot /></button>' }, WlSkeleton: true } } })
}

beforeEach(() => {
  FakeEventSource.instances = []
  vi.useFakeTimers()
  vi.stubGlobal('EventSource', FakeEventSource)
  vi.stubGlobal('useRoute', () => ({ path: '/', query: {} }))
  vi.stubGlobal('useRouter', () => ({ replace: vi.fn(async () => {}) }))
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }))
  vi.stubGlobal('scrollTo', vi.fn())
  api.unauthorized = null
  api.getAuthStatus.mockResolvedValue(status())
  api.listPrs.mockResolvedValue({ items: [], bucket_counts: { total_open: 0, needs_attention: 0 }, next_cursor: null, coverage_complete: false })
  api.getMe.mockResolvedValue({ login: 'octo' })
  api.getScopes.mockResolvedValue([])
  api.getPreferences.mockResolvedValue({ saved_views: [] })
  api.triggerSync.mockResolvedValue(syncEvent())
})

afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
  vi.resetAllMocks()
})

describe('scope and kind changes', () => {
  it('clears open details and analytics when another tab narrows coverage', async () => {
    vi.stubGlobal('useRoute', () => ({ path: '/', query: { pr: 'old' } }))
    api.getAuthStatus
      .mockResolvedValueOnce(status({ sync_in_progress: false, repository_mode: 'automatic', selection_generation: 1 }))
      .mockResolvedValue(status({ sync_in_progress: false, repository_mode: 'selected', selection_generation: 2 }))
    let finish!: (data: unknown) => void
    api.getPrDetail.mockImplementation(() => new Promise(resolve => { finish = resolve }))
    const wrapper = render()
    await settle()
    const analytics = wrapper.findComponent(AnalyticsPanel).vm
    expect(wrapper.findComponent(PrDetailDrawer).props('visible')).toBe(true)
    wrapper.findComponent(AppHeader).vm.$emit('account')
    await settle()
    finish({ pr: { id: 'old' } })
    await settle()
    expect(wrapper.findComponent(PrDetailDrawer).props('visible')).toBe(false)
    expect(wrapper.findComponent(PrDetailDrawer).props('detail')).toBeNull()
    expect(wrapper.findComponent(AnalyticsPanel).vm).not.toBe(analytics)
    wrapper.unmount()
  })

  it('opens a saved issue URL without loading the pull request queues', async () => {
    vi.stubGlobal('useRoute', () => ({ path: '/', query: { kind: 'issues', issue: 'one', view: 'mine', state: 'closed', label: 'bug' } }))
    api.getAuthStatus.mockResolvedValue(status({ sync_in_progress: false }))
    const wrapper = render()
    await settle()
    const panel = wrapper.findComponent(IssuesPanel)
    expect(panel.props('issueId')).toBe('one')
    expect(panel.props('view')).toBe('mine')
    expect(panel.props('filters')).toMatchObject({ state: 'closed', label: 'bug' })
    expect(api.listPrs).not.toHaveBeenCalled()
    wrapper.findComponent(AppHeader).vm.$emit('update:kind', 'pulls')
    await settle()
    expect(api.listPrs).toHaveBeenCalled()
    expect(wrapper.findComponent(IssuesPanel).exists()).toBe(false)
    wrapper.unmount()
  })
})

describe('initial GitHub sync', () => {
  it('waits for repository discovery before starting the dashboard', async () => {
    api.getAuthStatus
      .mockResolvedValueOnce(status({ repository_mode: 'pending', selection_generation: 1, sync_in_progress: true }))
      .mockResolvedValue(status({ repository_mode: 'pending', selection_generation: 1, sync_in_progress: false }))
    const wrapper = render()
    await settle()
    expect(wrapper.findComponent(RepositoryOnboarding).exists()).toBe(true)
    expect(wrapper.findComponent(AppHeader).exists()).toBe(false)
    expect(api.listPrs).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(3000)
    await settle()
    expect(wrapper.findComponent(RepositoryOnboarding).props('syncing')).toBe(false)
    wrapper.unmount()
  })

  it('returns to login when the session expires during repository discovery', async () => {
    api.getAuthStatus.mockResolvedValue(status({ repository_mode: 'pending', selection_generation: 1, sync_in_progress: true }))
    const wrapper = render()
    await settle()
    expect(wrapper.findComponent(RepositoryOnboarding).exists()).toBe(true)
    api.unauthorized?.()
    await settle()
    expect(wrapper.findComponent(RepositoryOnboarding).exists()).toBe(false)
    expect(wrapper.findComponent(AuthGate).props('status').authenticated).toBe(false)
    const calls = api.getAuthStatus.mock.calls.length
    await vi.advanceTimersByTimeAsync(30000)
    expect(api.getAuthStatus.mock.calls.length).toBe(calls)
    wrapper.unmount()
  })

  it('starts the dashboard only after a repository choice is reflected in status', async () => {
    api.getAuthStatus
      .mockResolvedValueOnce(status({ repository_mode: 'pending', selection_generation: 2, sync_in_progress: false }))
      .mockResolvedValue(status({ repository_mode: 'selected', selection_generation: 3, sync_in_progress: true }))
    const wrapper = render()
    await settle()
    wrapper.findComponent(RepositoryOnboarding).vm.$emit('saved')
    await settle()
    expect(wrapper.findComponent(RepositoryOnboarding).exists()).toBe(false)
    expect(wrapper.findComponent(AppHeader).exists()).toBe(true)
    expect(api.listPrs).toHaveBeenCalled()
    wrapper.unmount()
  })

  it('retries failed discovery through the sync endpoint', async () => {
    api.getAuthStatus.mockResolvedValue(status({ repository_mode: 'pending', selection_generation: 1, sync_in_progress: false, sync_error: 'Discovery failed' }))
    const wrapper = render()
    await settle()
    wrapper.findComponent(RepositoryOnboarding).vm.$emit('retry')
    await settle()
    expect(api.triggerSync).toHaveBeenCalledTimes(1)
    expect(api.listPrs).not.toHaveBeenCalled()
    wrapper.unmount()
  })

  it('shows the automatic sync without any SSE event and never posts one', async () => {
    const wrapper = render()
    await settle()
    expect(FakeEventSource.instances).toHaveLength(1)
    expect(api.triggerSync).not.toHaveBeenCalled()
    const header = wrapper.findComponent(AppHeader)
    expect(header.props('syncing')).toBe(true)
    expect(header.props('syncPhase')).toBeNull()
    expect(wrapper.text()).toContain('Syncing pull requests from GitHub')
    expect(wrapper.find('[role="status"][aria-busy="true"]').exists()).toBe(true)
    expect(wrapper.text()).not.toContain('Coverage is partial')
    expect(wrapper.html()).not.toContain('csrf-token-value')
    wrapper.unmount()
  })

  it('polls only while the first sync is pending, then refreshes and stops', async () => {
    api.getAuthStatus
      .mockResolvedValueOnce(status())
      .mockResolvedValueOnce(status())
      .mockResolvedValue(status({ sync_in_progress: false, last_sync_at: '2026-12-27T00:00:00Z' }))
    const wrapper = render()
    await settle()
    await vi.advanceTimersByTimeAsync(3000)
    await settle()
    await vi.advanceTimersByTimeAsync(3000)
    await settle()
    expect(api.getAuthStatus).toHaveBeenCalledTimes(3)
    expect(api.listPrs.mock.calls.length).toBeGreaterThan(3)
    expect(api.getScopes).toHaveBeenCalledTimes(2)
    expect(api.triggerSync).not.toHaveBeenCalled()
    const afterFinish = api.getAuthStatus.mock.calls.length
    await vi.advanceTimersByTimeAsync(30_000)
    expect(api.getAuthStatus).toHaveBeenCalledTimes(afterFinish)
    expect(wrapper.text()).not.toContain('Syncing pull requests from GitHub')
    wrapper.unmount()
  })

  it('never overlaps status polls', async () => {
    let release: (() => void) | undefined
    api.getAuthStatus
      .mockResolvedValueOnce(status())
      .mockImplementation(() => new Promise<AuthStatusResponse>((resolve) => { release = () => resolve(status()) }))
    const wrapper = render()
    await settle()
    await vi.advanceTimersByTimeAsync(3000)
    await vi.advanceTimersByTimeAsync(6000)
    expect(api.getAuthStatus).toHaveBeenCalledTimes(2)
    release?.()
    await settle()
    expect(api.getAuthStatus).toHaveBeenCalledTimes(2)
    wrapper.unmount()
  })

  it('stops polling when the session ends', async () => {
    const wrapper = render()
    await settle()
    await vi.advanceTimersByTimeAsync(3000)
    await settle()
    const calls = api.getAuthStatus.mock.calls.length
    api.unauthorized?.()
    await settle()
    await vi.advanceTimersByTimeAsync(30_000)
    expect(api.getAuthStatus.mock.calls.length).toBe(calls)
    expect(wrapper.text()).not.toContain('Syncing pull requests from GitHub')
    wrapper.unmount()
  })

  it('recovers automatically after a failed poll', async () => {
    api.getAuthStatus
      .mockResolvedValueOnce(status())
      .mockRejectedValueOnce(new Error('boom'))
      .mockResolvedValue(status({ sync_in_progress: false, last_sync_at: '2026-12-27T00:00:00Z' }))
    const wrapper = render()
    await settle()
    await vi.advanceTimersByTimeAsync(3000)
    await settle()
    expect(wrapper.find('[role="alert"]').text()).toContain('Could not check the initial GitHub sync')
    const calls = api.getAuthStatus.mock.calls.length
    await vi.advanceTimersByTimeAsync(6000)
    await settle()
    expect(api.getAuthStatus.mock.calls.length).toBeGreaterThanOrEqual(calls + 1)
    expect(wrapper.text()).not.toContain('Could not check the initial GitHub sync')
    const resumed = api.getAuthStatus.mock.calls.length
    await vi.advanceTimersByTimeAsync(30_000)
    expect(api.getAuthStatus.mock.calls.length).toBe(resumed)
    wrapper.unmount()
  })

  it('keeps the manual sync path once the first sync is done', async () => {
    api.getAuthStatus.mockResolvedValue(status({ sync_in_progress: false, last_sync_at: '2026-12-27T00:00:00Z' }))
    const wrapper = render()
    await settle()
    expect(wrapper.text()).not.toContain('Syncing pull requests from GitHub')
    expect(wrapper.findComponent(AppHeader).props('syncing')).toBe(false)
    wrapper.findComponent(AppHeader).vm.$emit('sync')
    await settle()
    expect(api.triggerSync).toHaveBeenCalledTimes(1)
    wrapper.unmount()
  })

  it('refreshes coverage after a later sync even without an SSE completion event', async () => {
    const issue = { stage: 'Maintainer · Closed', repository: 'octo/widgets', pr_number: 12, field: 'checks', reason: 'Incomplete checks.', count: 1 }
    api.getAuthStatus
      .mockResolvedValueOnce(status({ sync_in_progress: true, last_sync_at: '2026-12-27T00:00:00Z' }))
      .mockResolvedValue(status({ sync_in_progress: false, last_sync_at: '2026-12-27T01:00:00Z', coverage_complete: false, coverage_issues: [issue], coverage_omitted: 2 }))
    const wrapper = render()
    await settle()
    await vi.advanceTimersByTimeAsync(3000)
    await settle()
    expect(wrapper.findComponent(CoverageDiagnostics).props('issues')).toEqual([issue])
    expect(wrapper.findComponent(CoverageDiagnostics).props('omitted')).toBe(2)
    wrapper.unmount()
  })

  it('retries a failed status refresh and discards the old report after session expiry', async () => {
    const issue = { stage: 'Repository discovery', repository: null, pr_number: null, field: null, reason: 'Access denied.', count: 1 }
    api.getAuthStatus
      .mockResolvedValueOnce(status({ sync_in_progress: false, last_sync_at: '2026-12-27T00:00:00Z', coverage_complete: false, coverage_issues: [issue] }))
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValue(status({ sync_in_progress: false, last_sync_at: '2026-12-27T00:00:00Z', coverage_complete: false }))
    const wrapper = render()
    await settle()
    wrapper.findComponent(AppHeader).vm.$emit('account')
    await settle()
    expect(wrapper.text()).toContain('Could not refresh coverage status')
    await vi.advanceTimersByTimeAsync(6000)
    await settle()
    expect(wrapper.text()).not.toContain('Could not refresh coverage status')
    expect(wrapper.findComponent(CoverageDiagnostics).props('issues')).toEqual([])
    api.unauthorized?.()
    await settle()
    expect(wrapper.findComponent(CoverageDiagnostics).exists()).toBe(false)
    wrapper.unmount()
  })

  it('shows the reason after a failed first pass', async () => {
    api.getAuthStatus.mockResolvedValue(status({ sync_in_progress: false, last_sync_at: null, coverage_complete: false, sync_error: 'GitHub rejected the token.' }))
    const wrapper = render()
    await settle()
    expect(wrapper.text()).toContain('GitHub rejected the token.')
    expect(wrapper.findComponent(CoverageDiagnostics).exists()).toBe(false)
    wrapper.unmount()
  })

  it('shows the reason for backoff after an earlier sync', async () => {
    api.getAuthStatus.mockResolvedValue(status({ sync_in_progress: false, last_sync_at: '2026-12-27T00:00:00Z', coverage_complete: false, sync_error: 'GitHub rate limit reached; retrying in 60s' }))
    const wrapper = render()
    await settle()
    expect(wrapper.text()).toContain('GitHub rate limit reached; retrying in 60s')
    expect(wrapper.findComponent(CoverageDiagnostics).exists()).toBe(true)
    wrapper.unmount()
  })

  it('removes partial coverage after a full sync even if list refresh is delayed', async () => {
    api.getAuthStatus
      .mockResolvedValueOnce(status({ sync_in_progress: true, last_sync_at: '2026-12-27T00:00:00Z', coverage_complete: false }))
      .mockResolvedValue(status({ sync_in_progress: false, last_sync_at: '2026-12-27T01:00:00Z', coverage_complete: true }))
    const wrapper = render()
    await settle()
    expect(wrapper.findComponent(CoverageDiagnostics).exists()).toBe(true)
    await vi.advanceTimersByTimeAsync(3000)
    await settle()
    expect(wrapper.findComponent(CoverageDiagnostics).exists()).toBe(false)
    expect(wrapper.findComponent(AppHeader).props('authStatus').coverage_complete).toBe(true)
    wrapper.unmount()
  })

  it('clears private sync details from the login screen on a 401', async () => {
    api.getAuthStatus.mockResolvedValue(status({
      sync_in_progress: false, last_sync_at: '2026-12-27T00:00:00Z', coverage_complete: false,
      sync_error: 'private error', coverage_omitted: 2,
      coverage_issues: [{ stage: 'Maintainer', repository: 'octo/private', pr_number: 4, field: null, reason: 'Unreadable', count: 1 }],
    }))
    const wrapper = render()
    await settle()
    expect(wrapper.findComponent(CoverageDiagnostics).exists()).toBe(true)
    api.unauthorized?.()
    await settle()
    expect(wrapper.findComponent(AuthGate).props('status')).toMatchObject({
      login: null, csrf_token: null, last_sync_at: null,
      coverage_issues: [], coverage_omitted: 0, sync_error: null,
    })
    wrapper.unmount()
  })

  it('retains manifest setup for an authenticated account without GitHub', async () => {
    api.getAuthStatus.mockResolvedValue(status({ github_connected: false, github_app_configured: false, github_manifest_available: true, github_app_install_url: 'https://github.com/apps/pr-horizon/installations/new' }))
    const wrapper = render()
    await settle()
    expect(wrapper.findComponent(AuthGate).props('status')).toMatchObject({ github_manifest_available: true, github_app_install_url: 'https://github.com/apps/pr-horizon/installations/new' })
    wrapper.unmount()
  })

  it('clears manifest details before login', async () => {
    api.getAuthStatus.mockResolvedValue(status({ authenticated: false, github_connected: false, github_manifest_available: true, github_app_install_url: 'https://github.com/apps/private-app/installations/new', github_manifest_registered: true, github_manifest_problem: 'invalid_key' }))
    const wrapper = render()
    await settle()
    expect(wrapper.findComponent(AuthGate).props('status')).toMatchObject({ github_manifest_available: false, github_app_install_url: null, github_manifest_registered: false, github_manifest_problem: null })
    wrapper.unmount()
  })

  it('forgets a saved registration and refreshes the status', async () => {
    api.getAuthStatus
      .mockResolvedValueOnce(status({ github_connected: false, github_app_configured: false, github_manifest_registered: true, github_manifest_problem: 'invalid_key' }))
      .mockResolvedValue(status({ github_connected: false, github_app_configured: false, github_manifest_registered: false, github_manifest_available: true }))
    api.forgetGithubManifest.mockResolvedValue(undefined)
    const wrapper = render()
    await settle()
    wrapper.findComponent(AuthGate).vm.$emit('forget-manifest')
    await settle()
    expect(api.forgetGithubManifest).toHaveBeenCalledTimes(1)
    expect(wrapper.findComponent(AuthGate).props('status')).toMatchObject({ github_manifest_registered: false, github_manifest_available: true })
    wrapper.unmount()
  })

  it('reports a failed forget and retains the registration', async () => {
    api.getAuthStatus.mockResolvedValue(status({ github_connected: false, github_manifest_registered: true, github_manifest_problem: 'invalid_key' }))
    api.forgetGithubManifest.mockRejectedValue(new Error('offline'))
    const wrapper = render()
    await settle()
    wrapper.findComponent(AuthGate).vm.$emit('forget-manifest')
    await settle()
    expect(wrapper.findComponent(AuthGate).props('error')).toContain('Could not forget')
    expect(wrapper.findComponent(AuthGate).props('status').github_manifest_registered).toBe(true)
    wrapper.unmount()
  })

  it('reports when forgetting succeeded but status refresh failed', async () => {
    api.getAuthStatus
      .mockResolvedValueOnce(status({ github_connected: false, github_manifest_registered: true, github_manifest_problem: 'invalid_key' }))
      .mockRejectedValueOnce(new Error('offline'))
    api.forgetGithubManifest.mockResolvedValue(undefined)
    const wrapper = render()
    await settle()
    wrapper.findComponent(AuthGate).vm.$emit('forget-manifest')
    await settle()
    expect(wrapper.findComponent(AuthGate).props('error')).toContain('was forgotten, but the status could not be refreshed')
    wrapper.unmount()
  })

  it('ignores a forget response after sign-out and blocks duplicate requests', async () => {
    api.getAuthStatus
      .mockResolvedValueOnce(status({ github_connected: false, github_manifest_registered: true, github_manifest_problem: 'invalid_key' }))
      .mockResolvedValue(status({ authenticated: false, github_connected: false }))
    api.logout.mockResolvedValue({ ok: true })
    let finish!: () => void
    api.forgetGithubManifest.mockReturnValue(new Promise<void>((resolve) => { finish = resolve }))
    const wrapper = render()
    await settle()
    const gate = wrapper.findComponent(AuthGate)
    gate.vm.$emit('forget-manifest')
    gate.vm.$emit('forget-manifest')
    expect(api.forgetGithubManifest).toHaveBeenCalledTimes(1)
    gate.vm.$emit('logout')
    await settle()
    finish()
    await settle()
    expect(wrapper.findComponent(AuthGate).props('status')).toMatchObject({ authenticated: false, github_manifest_registered: false, github_manifest_problem: null })
    wrapper.unmount()
  })

  it('clears registration details on 401 while onboarding', async () => {
    api.getAuthStatus.mockResolvedValue(status({ github_connected: false, github_manifest_registered: true, github_manifest_problem: 'invalid_key' }))
    const wrapper = render()
    await settle()
    api.unauthorized?.()
    await settle()
    expect(wrapper.findComponent(AuthGate).props('status')).toMatchObject({ authenticated: false, github_manifest_registered: false, github_manifest_problem: null })
    wrapper.unmount()
  })

  it('rejects unsafe registration addresses and prevents duplicate starts', async () => {
    api.getAuthStatus.mockResolvedValue(status({ github_connected: false, github_app_configured: false, github_manifest_available: true }))
    let finish!: (value: { registration_url: string }) => void
    api.startGithubManifest.mockReturnValue(new Promise((resolve) => { finish = resolve }))
    const wrapper = render()
    await settle()
    const gate = wrapper.findComponent(AuthGate)
    gate.vm.$emit('manifest-start')
    gate.vm.$emit('manifest-start')
    expect(api.startGithubManifest).toHaveBeenCalledTimes(1)
    finish({ registration_url: '//evil.example/?state=abc' })
    await settle()
    expect(gate.props('error')).toContain('Could not start GitHub App registration')
    wrapper.unmount()
  })

  it('discards an outstanding registration response after sign-out', async () => {
    api.getAuthStatus
      .mockResolvedValueOnce(status({ github_connected: false, github_app_configured: false, github_manifest_available: true }))
      .mockResolvedValue(status({ authenticated: false, github_connected: false }))
    api.logout.mockResolvedValue({ ok: true })
    let finish!: (value: { registration_url: string }) => void
    api.startGithubManifest.mockReturnValue(new Promise((resolve) => { finish = resolve }))
    const wrapper = render()
    await settle()
    wrapper.findComponent(AuthGate).vm.$emit('manifest-start')
    wrapper.findComponent(AuthGate).vm.$emit('logout')
    await settle()
    finish({ registration_url: '//evil.example/?state=abc' })
    await settle()
    expect(wrapper.findComponent(AuthGate).props('status').authenticated).toBe(false)
    expect(wrapper.findComponent(AuthGate).props('error')).toBeNull()
    wrapper.unmount()
  })

  it.each([
    ['manifest_failed', 'registration failed'],
    ['manifest_expired', 'registration expired'],
    ['manifest_conflict', 'existing app or connection'],
  ])('explains callback error %s', async (code, message) => {
    vi.stubGlobal('useRoute', () => ({ path: '/', query: { auth_error: code } }))
    api.getAuthStatus.mockResolvedValue(status({ github_connected: false }))
    const wrapper = render()
    await settle()
    expect(wrapper.findComponent(AuthGate).props('error')).toContain(message)
    wrapper.unmount()
  })

  it('keeps an active event that arrived during a status request', async () => {
    const idle = status({ sync_in_progress: false, last_sync_at: '2026-12-27T00:00:00Z' })
    let finish!: (value: AuthStatusResponse) => void
    api.getAuthStatus.mockResolvedValueOnce(idle).mockReturnValueOnce(
      new Promise<AuthStatusResponse>((resolve) => { finish = resolve }),
    )
    const wrapper = render()
    await settle()
    wrapper.findComponent(AppHeader).vm.$emit('account')
    await settle()
    FakeEventSource.instances[0]!.onmessage?.(new MessageEvent('message', { data: JSON.stringify(syncEvent()) }))
    finish(idle)
    await settle()
    expect(wrapper.findComponent(AppHeader).props('syncing')).toBe(true)
    wrapper.unmount()
  })

  it('hides the report until a sync has run', async () => {
    api.getAuthStatus.mockResolvedValue(status({ sync_in_progress: false, coverage_complete: false }))
    const wrapper = render()
    await settle()
    expect(wrapper.findComponent(CoverageDiagnostics).exists()).toBe(false)
    wrapper.unmount()
  })

  it('does not expose sync errors or reports before login or GitHub connection', async () => {
    for (const patch of [{ authenticated: false }, { authenticated: true, github_connected: false }]) {
      api.getAuthStatus.mockResolvedValue(status({ ...patch, sync_in_progress: false, coverage_complete: false, sync_error: 'private error', coverage_issues: [{ stage: 'private stage', repository: null, pr_number: null, field: null, reason: 'private reason', count: 1 }] }))
      const wrapper = render()
      await settle()
      expect(wrapper.findComponent(CoverageDiagnostics).exists()).toBe(false)
      expect(wrapper.text()).not.toContain('private error')
      expect(wrapper.text()).not.toContain('private reason')
      wrapper.unmount()
    }
  })
})
