// @vitest-environment happy-dom
import { mount } from '@vue/test-utils'
import { nextTick } from 'vue'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import AppHeader from '../app/components/AppHeader.vue'
import Index from '../app/pages/index.vue'
import type { AuthStatusResponse, SyncStatusEvent } from '../app/types/api'

const api = vi.hoisted(() => ({
  unauthorized: null as null | (() => void),
  getAuthStatus: vi.fn(),
  listPrs: vi.fn(),
  getMe: vi.fn(),
  getScopes: vi.fn(),
  getPreferences: vi.fn(),
  triggerSync: vi.fn(),
}))

vi.mock('../app/composables/usePrApi', () => ({
  errorStatus: () => 500,
  setCsrfToken: vi.fn(),
  setUnauthorizedHandler: (fn: (() => void) | null) => { api.unauthorized = fn },
  usePrApi: () => api,
}))
vi.mock('../app/composables/useTheme', () => ({ useTheme: () => ({ theme: 'legato', toggleTheme: vi.fn() }) }))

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

describe('initial GitHub sync', () => {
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
})
