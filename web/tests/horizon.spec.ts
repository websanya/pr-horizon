// @vitest-environment happy-dom
import { readdirSync, readFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import lucideIcons from '@iconify-json/lucide/icons.json'
import { addCollection, Icon as OfflineIcon } from '@iconify/vue/dist/offline'
import { mount } from '@vue/test-utils'
import { WlConfig, WlTag, wlLocaleEn } from 'legato-ui'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { defineComponent, h } from 'vue'
import AccountDialog from '../app/components/AccountDialog.vue'
import AnalyticsPanel from '../app/components/AnalyticsPanel.vue'
import AuthGate from '../app/components/AuthGate.vue'
import BucketFilterBar from '../app/components/BucketFilterBar.vue'
import DependencyGraph from '../app/components/DependencyGraph.vue'
import StatusChip from '../app/components/StatusChip.vue'
import { BUNDLED_ICONS } from '../app/constants/icons'
import { createLegatoIcons } from '../app/utils/legatoIcons'
import { artifactMeta, blockerMeta, checkRunState, safeExternalUrl } from '../app/composables/useFormat'
import { hasPendingWrites, setCsrfToken, setUnauthorizedHandler, usePrApi } from '../app/composables/usePrApi'
import type { AnalyticsResponse, ArtifactFreshness, AuthStatusResponse, BucketCounts, DependencyEdgeItem, DependencyKind, PrView } from '../app/types/api'
import { BLOCKER_KINDS, defaultFilters, fromParams, toParams, type PrFilters } from '../app/utils/filters'
import { loadSavedViews, SAVED_VIEWS_KEY, storeSavedViews } from '../app/utils/savedViews'
import { parseSyncEvent } from '../app/utils/sync'
import { isManifestRegisterUrl, safeInstallUrl } from '../app/utils/githubManifest'

const testDir = dirname(fileURLToPath(import.meta.url))
const appDir = resolve(testDir, '../app')

const apiMock = vi.hoisted(() => ({ getAnalytics: null as null | ((...args: unknown[]) => unknown) }))
vi.mock('../app/composables/usePrApi', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../app/composables/usePrApi')>()
  return {
    ...actual,
    usePrApi: () => {
      const real = actual.usePrApi()
      return apiMock.getAnalytics ? { ...real, getAnalytics: apiMock.getAnalytics } : real
    },
  }
})
vi.mock('echarts/core', () => ({
  use: () => {},
  init: () => ({ setOption: () => {}, on: () => {}, resize: () => {}, dispose: () => {} }),
}))
vi.mock('echarts/charts', () => ({ BarChart: {}, LineChart: {}, HeatmapChart: {} }))
vi.mock('echarts/components', () => ({
  GridComponent: {}, TooltipComponent: {}, LegendComponent: {}, VisualMapComponent: {},
}))
vi.mock('echarts/renderers', () => ({ CanvasRenderer: {} }))

describe('useFormat', () => {
  it('rejects unsafe or schemeless URLs', () => {
    for (const value of [
      'javascript:alert(1)',
      'data:text/html,hi',
      'github.com/a/b',
      '//github.com/a/b',
      ['https', '://', 'user', ':', 'pass', '@', 'github.com/a/b'].join(''),
      '',
      null,
    ]) {
      expect(safeExternalUrl(value)).toBeNull()
    }
  })

  it('accepts a GitHub https URL', () => {
    expect(safeExternalUrl('https://github.com/a/b/pull/1')).toBe('https://github.com/a/b/pull/1')
  })

  it('labels all five artifact states distinctly', () => {
    const states: ArtifactFreshness[] = ['current', 'stale', 'unbound', 'unknown', 'empty']
    expect(new Set(states.map((s) => artifactMeta(s).label)).size).toBe(5)
  })

  it('gives every blocker an icon and a label', () => {
    for (const kind of BLOCKER_KINDS) {
      expect(blockerMeta(kind).icon).toBeTruthy()
      expect(blockerMeta(kind).label).toBeTruthy()
    }
  })

  it('maps check run strings conservatively', () => {
    expect(checkRunState({ status: 'completed', conclusion: 'timed_out' })).toBe('failure')
    expect(checkRunState({ status: 'IN_PROGRESS', conclusion: null })).toBe('pending')
    expect(checkRunState({ status: 'completed', conclusion: null })).toBe('unknown')
  })
})

describe('backend contract', () => {
  afterEach(() => {
    vi.unstubAllGlobals()
    localStorage.clear()
  })

  it('lists the same blocker kinds as src/domain.rs', () => {
    const rust = readFileSync(resolve(testDir, '../../src/domain.rs'), 'utf8')
    const block = /str_enum!\(BlockerKind,[^{]*\{([^}]*)\}/.exec(rust)?.[1] ?? ''
    const wire = [...block.matchAll(/=> "([a-z_]+)"/g)].map((match) => match[1])
    expect([...BLOCKER_KINDS].sort()).toEqual(wire.sort())
  })

  it('sends scalar query values and round-trips buckets', () => {
    const filters: PrFilters = { ...defaultFilters(), bucket: 'ci', repo: 'a/b' }
    const params = toParams('mine', filters)
    expect(params).toEqual({ view: 'mine', state: 'open', repo: 'a/b', blocker: 'ci_failed' })
    expect(fromParams(params)).toEqual(filters)
    expect(toParams('maintainer', { ...defaultFilters(), bucket: 'attention' }).attention).toBe('needs_my_attention')
  })

  it('uses the scope, snooze and detail shapes of http_api.rs', async () => {
    const fetchMock = vi.fn().mockResolvedValue({ ok: true })
    vi.stubGlobal('$fetch', fetchMock)
    const api = usePrApi()
    await api.updateScope('r 1', { clear_override: true })
    await api.setSnooze('p1', null, 7)
    await api.getPrDetail('p1', 'mine')
    expect(fetchMock).toHaveBeenNthCalledWith(1, '/api/v1/scopes/r%201', expect.objectContaining({
      method: 'PATCH', body: { clear_override: true },
    }))
    expect(fetchMock).toHaveBeenNthCalledWith(2, '/api/v1/prs/p1/snooze', expect.objectContaining({
      method: 'POST', body: { until: null, current_version: 7 },
    }))
    expect(fetchMock).toHaveBeenNthCalledWith(3, '/api/v1/prs/p1', expect.objectContaining({
      query: { view: 'mine' },
    }))
  })

  it('persists saved views locally and ignores corrupt data', () => {
    const view = { id: '1', name: 'CI', params: toParams('maintainer', defaultFilters()) }
    expect(storeSavedViews([view])).toBe(true)
    expect(loadSavedViews()).toEqual([view])
    localStorage.setItem(SAVED_VIEWS_KEY, '{broken')
    expect(loadSavedViews()).toEqual([])
  })

  it('parses sync events and rejects other payloads', () => {
    const event = {
      phase: 'demo', processed: 0, total: null, coverage_complete: true,
      message: null, at: '2026-01-01T00:00:00Z',
    }
    expect(parseSyncEvent(JSON.stringify(event))).toEqual(event)
    expect(parseSyncEvent('{}')).toBeNull()
    expect(parseSyncEvent('not json')).toBeNull()
  })
})

describe('BucketFilterBar', () => {
  const counts: BucketCounts = {
    total_open: 20, needs_attention: 11, waiting_on_other: 2, review: 8,
    ci_failed: 3, ci_pending: 1, ready_candidate: 4, stale: 5, drafts: 6,
    unread: 7, pinned: 9, snoozed: 1,
  }
  const stub = defineComponent({ template: '<div><slot /></div>' })

  function render() {
    return mount(BucketFilterBar, {
      props: { filters: defaultFilters(), counts, repos: [], savedViews: [], hiddenColumns: [] },
      global: {
        components: { WlInput: stub, WlSelect: stub, WlSegmented: stub, WlSwitch: stub, WlButton: stub },
      },
    })
  }

  it('renders counts', () => {
    const wrapper = render()
    expect(wrapper.get('[data-bucket="attention"]').text()).toContain('11')
    expect(wrapper.get('[data-bucket="review"]').text()).toContain('8')
    expect(wrapper.get('[data-bucket="ready"]').text()).toContain('4')
    expect(wrapper.get('[data-bucket="pinned"]').text()).toContain('9')
  })

  it('emits a filter update when a bucket is clicked', async () => {
    const wrapper = render()
    await wrapper.get('[data-bucket="ci"]').trigger('click')
    const emitted = wrapper.emitted<[PrFilters]>('update:filters')
    expect(emitted?.[0]?.[0].bucket).toBe('ci')
  })

  it('keeps the selected repository option without duplicating it', () => {
    const select = defineComponent({
      props: { options: { type: Array, default: () => [] } },
      template: '<div><span v-for="option in options" :key="option.value">{{ option.value }}</span></div>',
    })
    const optionValues = (repo: string, repos: string[]) =>
      mount(BucketFilterBar, {
        props: { filters: { ...defaultFilters(), repo }, counts, repos, savedViews: [], hiddenColumns: [] },
        global: { components: { WlInput: stub, WlSelect: select, WlSegmented: stub, WlSwitch: stub, WlButton: stub } },
      }).get('[aria-label="Repository"]').findAll('span').map((node) => node.text())
    expect(optionValues('a/b', ['a/b', 'c/d'])).toEqual(['a/b', 'c/d'])
    expect(optionValues('authored/only', ['a/b'])).toEqual(['a/b', 'authored/only'])
  })
})

const legatoStubs = {
  WlButton: defineComponent({ template: '<button type="button"><slot /></button>' }),
  WlInput: defineComponent({
    props: { modelValue: { type: String, default: '' } },
    emits: ['update:modelValue'],
    template: '<input :value="modelValue" @input="$emit(\'update:modelValue\', $event.target.value)">',
  }),
  WlDialog: defineComponent({
    props: { visible: Boolean },
    template: '<div v-if="visible"><slot /></div>',
  }),
  WlPill: defineComponent({ template: '<span><slot /></span>' }),
  WlSegmented: defineComponent({
    props: { options: { type: Array, default: () => [] as unknown[] } },
    template: '<div class="wl-segmented-stub"><span v-for="option in options" :key="String(option && typeof option === \'object\' ? option.value : option)">{{ typeof option === \'string\' ? option : option && option.label }}</span></div>',
  }),
}

function authStatus(patch: Partial<AuthStatusResponse> = {}): AuthStatusResponse {
  return {
    demo_mode: false, local_auth_required: true, authenticated: true, github_connected: true,
    github_app_configured: true, master_key_configured: true, auth_mode: 'pat', login: 'octo',
    csrf_token: 'csrf', coverage_complete: false, last_sync_at: null, sync_in_progress: false, sync_error: null,
    rate_budget: {
      rest_remaining: 4900, rest_limit: 5000, rest_reset_at: null,
      graphql_remaining: 4820, graphql_limit: 5000, graphql_cost_last: 3, graphql_reset_at: null,
      backoff_until: null, updated_at: '2026-12-26T00:00:00Z',
    },
    ...patch,
  }
}

describe('usePrApi auth', () => {
  afterEach(() => {
    vi.unstubAllGlobals()
    setCsrfToken(null)
    setUnauthorizedHandler(null)
  })

  it('forwards the CSRF header on writes only', async () => {
    const fetchMock = vi.fn().mockResolvedValue({ ok: true })
    vi.stubGlobal('$fetch', fetchMock)
    setCsrfToken('abc')
    const api = usePrApi()
    await api.setPin('p1', true)
    await api.savePreferences([])
    await api.getMe()
    expect(fetchMock.mock.calls[0]?.[1].headers).toEqual({ 'X-CSRF-Token': 'abc' })
    expect(fetchMock.mock.calls[1]?.[1].headers).toEqual({ 'X-CSRF-Token': 'abc' })
    expect(fetchMock.mock.calls[2]?.[1].headers).toBeUndefined()
  })

  it('waits for all writes before a dashboard update, including failed writes', async () => {
    const call = Promise.withResolvers<void>()
    vi.stubGlobal('$fetch', vi.fn().mockReturnValueOnce(call.promise).mockRejectedValueOnce(new Error('offline')))
    const api = usePrApi()
    const first = api.savePreferences([])
    await expect(api.triggerSync()).rejects.toThrow('offline')
    expect(hasPendingWrites()).toBe(true)
    call.resolve()
    await first
    expect(hasPendingWrites()).toBe(false)
  })

  it('starts manifest registration with CSRF protection', async () => {
    const fetchMock = vi.fn().mockResolvedValue({ registration_url: '/api/v1/auth/github/manifest/register?state=abc' })
    vi.stubGlobal('$fetch', fetchMock)
    setCsrfToken('abc')
    await usePrApi().startGithubManifest()
    expect(fetchMock).toHaveBeenCalledWith('/api/v1/auth/github/manifest/start', expect.objectContaining({ method: 'POST', headers: { 'X-CSRF-Token': 'abc' } }))
  })

  it('submits repository selection with CSRF protection', async () => {
    const fetchMock = vi.fn().mockResolvedValue({ ok: true })
    vi.stubGlobal('$fetch', fetchMock)
    setCsrfToken('abc')
    await usePrApi().selectScopes({ generation: 3, mode: 'selected', repo_ids: ['1'] })
    expect(fetchMock).toHaveBeenCalledWith('/api/v1/scopes/select', expect.objectContaining({ method: 'POST', headers: { 'X-CSRF-Token': 'abc' }, body: { generation: 3, mode: 'selected', repo_ids: ['1'] } }))
  })

  it('forgets the local registration with CSRF protection', async () => {
    const fetchMock = vi.fn().mockResolvedValue(undefined)
    vi.stubGlobal('$fetch', fetchMock)
    setCsrfToken('abc')
    await usePrApi().forgetGithubManifest()
    expect(fetchMock).toHaveBeenCalledWith('/api/v1/auth/github/manifest/forget', expect.objectContaining({ method: 'POST', headers: { 'X-CSRF-Token': 'abc' } }))
  })

  it('reports 401 except from login', async () => {
    const unauthorized = Object.assign(new Error('unauthorized'), { statusCode: 401 })
    vi.stubGlobal('$fetch', vi.fn().mockRejectedValue(unauthorized))
    const handler = vi.fn()
    setUnauthorizedHandler(handler)
    const api = usePrApi()
    await expect(api.login('nope')).rejects.toBe(unauthorized)
    expect(handler).not.toHaveBeenCalled()
    await expect(api.getMe()).rejects.toBe(unauthorized)
    expect(handler).toHaveBeenCalledTimes(1)
  })
})

describe('AuthGate', () => {
  function render(status: AuthStatusResponse) {
    return mount(AuthGate, {
      props: { status, busy: false, error: null, dark: false },
      global: { components: legatoStubs },
    })
  }

  it('emits the password once and clears the input', async () => {
    const wrapper = render(authStatus({ authenticated: false, github_connected: false }))
    expect(wrapper.text()).toContain('Local Password Login')
    const input = wrapper.get('input[aria-label="Password"]')
    expect(input.attributes('type')).toBe('password')
    await input.setValue('hunter2')
    await wrapper.findAll('button').find((b) => b.text() === 'Sign in')!.trigger('click')
    expect(wrapper.emitted('login')).toEqual([['hunter2']])
    expect((input.element as HTMLInputElement).value).toBe('')
  })

  it('shows App permissions and all PAT limitations', () => {
    const text = render(authStatus({ github_connected: false })).text()
    for (const part of [
      'Metadata', 'Pull requests', 'Issues', 'Checks', 'Commit statuses',
      'Single resource owner',
      'Outside collaborator repos may be inaccessible',
      'Organization policy may block or require approval',
      'Some endpoints such as Checks may report unknown',
      'Connect GitHub App',
    ]) {
      expect(text).toContain(part)
    }
  })

  it('offers setup and installation only on an authorized onboarding screen', async () => {
    const wrapper = render(authStatus({ github_connected: false, github_app_configured: false, github_manifest_available: true, github_app_install_url: 'https://github.com/apps/pr-horizon/installations/new' }))
    expect(wrapper.text()).toContain('private GitHub App')
    expect(wrapper.text()).toContain('PR_HORIZON_PUBLIC_ORIGIN')
    expect(wrapper.text()).not.toContain('Actions (optional)')
    expect(wrapper.get('a').attributes('href')).toBe('https://github.com/apps/pr-horizon/installations/new')
    await wrapper.findAll('button').find((b) => b.text() === 'Set up GitHub App')!.trigger('click')
    expect(wrapper.emitted('manifest-start')).toBeUndefined()
    const verify = wrapper.get('a[href="https://github.com/settings/apps/new"]')
    expect(verify.attributes('target')).toBe('_blank')
    expect(verify.attributes('rel')).toBe('noopener noreferrer')
    verify.element.addEventListener('click', (event) => event.preventDefault())
    await verify.trigger('click')
    await wrapper.findAll('button').find((b) => b.text() === 'Continue with manifest')!.trigger('click')
    expect(wrapper.emitted('manifest-start')).toHaveLength(1)
    await wrapper.setProps({ status: authStatus({ authenticated: false, github_connected: false, github_app_configured: false, github_manifest_available: true, github_app_install_url: 'https://github.com/apps/pr-horizon/installations/new' }) })
    expect(wrapper.text()).not.toContain('Set up GitHub App')
    expect(wrapper.find('a').exists()).toBe(false)
  })

  it('keeps the existing app connection and hides unsafe installation links', () => {
    const wrapper = render(authStatus({ github_connected: false, github_app_configured: true, github_manifest_available: true, github_app_install_url: 'https://github.com.evil.test/apps/x/installations/new' }))
    expect(wrapper.text()).toContain('Connect GitHub App')
    expect(wrapper.text()).not.toContain('Set up GitHub App')
    expect(wrapper.find('a').exists()).toBe(false)
  })

  it('can cancel GitHub access verification without starting registration', async () => {
    const wrapper = render(authStatus({ github_connected: false, github_app_configured: false, github_manifest_available: true }))
    await wrapper.findAll('button').find((b) => b.text() === 'Set up GitHub App')!.trigger('click')
    const next = wrapper.findAll('button').find((b) => b.text() === 'Continue with manifest')!
    expect(next.attributes('disabled')).toBeDefined()
    await wrapper.findAll('button').find((b) => b.text() === 'Cancel')!.trigger('click')
    expect(wrapper.text()).toContain('Set up GitHub App')
    expect(wrapper.emitted('manifest-start')).toBeUndefined()
    wrapper.unmount()
  })

  it('allows continuing after opening the verification link with the middle mouse button', async () => {
    const wrapper = render(authStatus({ github_connected: false, github_app_configured: false, github_manifest_available: true }))
    await wrapper.findAll('button').find((b) => b.text() === 'Set up GitHub App')!.trigger('click')
    const verify = wrapper.get('a[href="https://github.com/settings/apps/new"]')
    verify.element.addEventListener('auxclick', (event) => event.preventDefault())
    await verify.trigger('auxclick', { button: 1 })
    expect(wrapper.findAll('button').find((b) => b.text() === 'Continue with manifest')!.attributes('disabled')).toBeUndefined()
    wrapper.unmount()
  })

  it.each([
    ['missing_key', 'master key is missing'],
    ['invalid_key', 'cannot decrypt'],
    ['origin_mismatch', 'public origin differs'],
    ['unsupported', 'not supported'],
  ] as const)('explains a saved registration problem: %s', (problem, message) => {
    const wrapper = render(authStatus({ github_connected: false, github_app_configured: false, github_manifest_available: true, github_manifest_registered: true, github_manifest_problem: problem }))
    expect(wrapper.text()).toContain(message)
    expect(wrapper.text()).toContain('restore the original key first')
    expect(wrapper.text()).toContain('does not delete the GitHub App on GitHub')
    expect(wrapper.text()).not.toContain('Set up GitHub App')
    expect(wrapper.text()).not.toContain('Create a private GitHub App')
    wrapper.unmount()
  })

  it('requires explicit confirmation to forget a local registration', async () => {
    const wrapper = render(authStatus({ github_connected: false, github_manifest_registered: true, github_manifest_problem: 'invalid_key' }))
    const button = (label: string) => wrapper.findAll('button').find((b) => b.text() === label)!
    await button('Forget local registration').trigger('click')
    expect(wrapper.emitted('forget-manifest')).toBeUndefined()
    await button('Cancel').trigger('click')
    expect(wrapper.emitted('forget-manifest')).toBeUndefined()
    await button('Forget local registration').trigger('click')
    await button('Confirm forget').trigger('click')
    expect(wrapper.emitted('forget-manifest')).toHaveLength(1)
    wrapper.unmount()
  })

  it('does not show recovery before local login or for a connected account', () => {
    for (const patch of [{ authenticated: false }, { local_auth_required: false }, { github_connected: true }]) {
      const wrapper = render(authStatus({ github_connected: false, github_manifest_registered: true, github_manifest_problem: 'invalid_key', ...patch }))
      expect(wrapper.text()).not.toContain('Forget local registration')
      wrapper.unmount()
    }
  })
})

describe('manifest URL guards', () => {
  it('accepts only the relative registration route and base64url state', () => {
    expect(isManifestRegisterUrl('/api/v1/auth/github/manifest/register?state=abc-123_X')).toBe(true)
    for (const value of ['https://evil.test/api/v1/auth/github/manifest/register?state=x', '//evil.test/?state=x', '/api/v1/auth/github/manifest/register?state=', '/api/v1/auth/github/manifest/register?state=a&next=x', '/api/v1/auth/github/manifest/register?state=a%2f', '/api/v1/auth/github/manifest/register?state=a#x']) expect(isManifestRegisterUrl(value)).toBe(false)
  })

  it('accepts only the GitHub App installation URL', () => {
    expect(safeInstallUrl('https://github.com/apps/pr-horizon/installations/new')).toBe('https://github.com/apps/pr-horizon/installations/new')
    expect(safeInstallUrl('https://github.com/apps/pr--horizon/installations/new')).toBe('https://github.com/apps/pr--horizon/installations/new')
    for (const value of ['https://github.com.evil.test/apps/x/installations/new', 'https://github.com/apps/x/installations/new?next=x', 'https://github.com/apps/../installations/new', 'http://github.com/apps/x/installations/new', 'https://github.com/apps/x/installations/new#x']) expect(safeInstallUrl(value)).toBeNull()
  })
})

describe('AccountDialog', () => {
  it('offers sync settings in demo without a GitHub connection', () => {
    const wrapper = mount(AccountDialog, {
      props: { visible: true, status: authStatus({ demo_mode: true, github_connected: false }), me: null, busy: false, error: null },
      global: { components: legatoStubs, stubs: { SyncSettingsPanel: true } },
    })
    expect(wrapper.find('sync-settings-panel-stub').exists()).toBe(true)
    expect(wrapper.text()).toContain('Demo mode')
    expect(wrapper.text()).not.toContain('unknown')
    expect(wrapper.text()).not.toContain('?/?')
    wrapper.unmount()
  })

  it('offers the validated installation link for a connected account', () => {
    const wrapper = mount(AccountDialog, {
      props: { visible: true, status: authStatus({ github_app_install_url: 'https://github.com/apps/pr-horizon/installations/new' }), me: null, busy: false, error: null },
      global: { components: legatoStubs },
    })
    expect(wrapper.get('a').attributes('href')).toBe('https://github.com/apps/pr-horizon/installations/new')
    wrapper.unmount()
  })

  it('shows budget and limitations and confirms disconnect in two steps', async () => {
    const wrapper = mount(AccountDialog, {
      props: { visible: true, status: authStatus(), me: null, busy: false, error: null },
      global: { components: legatoStubs },
    })
    expect(wrapper.get('details.details').attributes('open')).toBeDefined()
    await wrapper.setProps({ status: authStatus({ coverage_complete: true }) })
    expect(wrapper.get('details.details').attributes('open')).toBeUndefined()
    expect(wrapper.text()).toContain('4820/5000')
    expect(wrapper.text()).toContain('Single resource owner')
    const button = (label: string) => wrapper.findAll('button').find((b) => b.text() === label)!
    await button('Disconnect GitHub & purge local data').trigger('click')
    expect(wrapper.emitted('disconnect')).toBeUndefined()
    expect(wrapper.text()).toContain('Cancel')
    await button('Confirm disconnect').trigger('click')
    expect(wrapper.emitted('disconnect')).toHaveLength(1)
  })
})

describe('static safety', () => {
  function sources(dir: string): string[] {
    return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
      const path = join(dir, entry.name)
      if (entry.isDirectory()) return sources(path)
      return /\.(vue|ts|js)$/.test(entry.name) ? [path] : []
    })
  }

  it('uses no HTML injection or dynamic code APIs', () => {
    const banned = [/v-html/, /innerHTML/, /outerHTML/, /insertAdjacentHTML/, /\beval\s*\(/, /new\s+Function\s*\(/]
    const files = sources(appDir)
    expect(files.length).toBeGreaterThan(0)
    const hits = files.flatMap((file) => {
      const text = readFileSync(file, 'utf8')
      return banned.filter((pattern) => pattern.test(text)).map((pattern) => `${file}: ${pattern.source}`)
    })
    expect(hits).toEqual([])
  })

  it('keeps long dashes out of templates', () => {
    const files = sources(appDir).filter((file) => file.endsWith('.vue'))
    const hits = files.filter((file) => {
      const template = /<template>[\s\S]*<\/template>/.exec(readFileSync(file, 'utf8'))?.[0] ?? ''
      return /\u2014|--/.test(template)
    })
    expect(hits).toEqual([])
  })

  it('bundles every icon referenced in app sources', () => {
    const bundled = new Set<string>(BUNDLED_ICONS)
    const used = sources(appDir).flatMap((file) =>
      readFileSync(file, 'utf8').match(/\blucide:[a-z0-9-]+/g) ?? [])
    expect([...new Set(used)].filter((name) => !bundled.has(name))).toEqual([])
  })
})

describe('DependencyGraph', () => {
  const edge = (id: string, prId: string, parent: string | null, kind: DependencyKind) => ({
    id, pr_id: prId, parent_pr_id: parent, parent_label: `label-${id}`, kind, evidence: `evidence-${id}`,
  }) as DependencyEdgeItem

  function render() {
    return mount(DependencyGraph, {
      props: {
        prId: 'me',
        prLabel: 'a/b#2',
        edges: [
          edge('1', 'me', 'parent-1', 'verified'),
          edge('2', 'me', null, 'invisible_parent'),
          edge('3', 'me', null, 'deleted_branch'),
          edge('4', 'child-1', 'me', 'cycle'),
          edge('5', 'child-2', 'me', 'branch_heuristic'),
        ],
      },
      global: { components: legatoStubs },
    })
  }

  it('renders both directions and marks non-verified edges', () => {
    const wrapper = render()
    expect(wrapper.get('[aria-current="true"]').text()).toBe('a/b#2')
    expect(wrapper.get('button[aria-label="Open parent label-1"]').text()).toBe('label-1')
    expect(wrapper.get('button[aria-label="Open Dependent PR 1"]').text()).toBe('Dependent PR 1')
    const labels = ['Verified', 'Invisible parent', 'Deleted or missing branch', 'Cycle', 'Branch heuristic']
    const nodes = wrapper.findAll('li.node')
    expect(nodes).toHaveLength(labels.length)
    nodes.forEach((node, index) => {
      expect(node.text()).toContain(labels[index])
      expect(node.classes().includes('unverified')).toBe(index !== 0)
    })
  })

  it('emits the target PR id for parent and dependent clicks', async () => {
    const wrapper = render()
    await wrapper.get('button[aria-label="Open parent label-1"]').trigger('click')
    await wrapper.get('button[aria-label="Open Dependent PR 1"]').trigger('click')
    expect(wrapper.emitted('open-pr')).toEqual([['parent-1'], ['child-1']])
  })

  const nativeStack = (over: Partial<import('../app/types/api').PrStackSummary> = {}): import('../app/types/api').PrStackSummary => ({
    stack_id: 'S_7',
    stack_number: 7,
    trunk_ref: 'release/1.x',
    position: 3,
    size: 3,
    blocked_by_lower_layer: true,
    incomplete: true,
    ...over,
  })

  const stackLayer = (
    position: number,
    pr_number: number,
    pr_id: string | null,
    over: Partial<import('../app/types/api').PrStackLayerItem> = {},
  ): import('../app/types/api').PrStackLayerItem => ({
    position,
    pr_number,
    pr_id,
    state: 'open',
    draft: false,
    head_ref: `feature-${pr_number}`,
    ...over,
  })

  function renderNative(
    stack: import('../app/types/api').PrStackSummary,
    stackLayers: import('../app/types/api').PrStackLayerItem[],
    edges: DependencyEdgeItem[] = [],
  ) {
    return mount(DependencyGraph, {
      props: {
        prId: 'me',
        prLabel: 'a/b#103',
        edges,
        stack,
        stackLayers,
      },
      global: { components: legatoStubs },
    })
  }

  it('renders native stack header, layers and non-dashed native_stack edge', () => {
    const wrapper = renderNative(
      nativeStack(),
      [stackLayer(1, 101, 'layer-1'), stackLayer(2, 102, 'layer-2'), stackLayer(3, 103, 'me')],
      [
        edge('n1', 'me', 'layer-2', 'native_stack'),
        edge('n2', 'me', 'layer-3', 'closed_parent'),
      ],
    )

    const header = wrapper.get('.stack-header').text()
    expect(header).toContain('Stack #7')
    expect(header).toContain('trunk release/1.x')
    expect(header).toContain('Layer 3 of 3')
    expect(header).toContain('Blocked by lower layer')
    expect(header).toContain('Incomplete stack data')

    const nodes = wrapper.findAll('li.node')
    const stackNode = nodes.find((node) => node.text().includes('GitHub stack'))
    expect(stackNode).toBeTruthy()
    expect(stackNode!.classes()).not.toContain('unverified')

    const closedNode = nodes.find((node) => node.text().includes('Closed parent'))
    expect(closedNode).toBeTruthy()
    expect(closedNode!.classes()).not.toContain('unverified')

    const layers = wrapper.get('ol.layers')
    const items = layers.findAll('li')
    expect(items).toHaveLength(3)
    expect(items[0]!.text()).toContain('1.')
    expect(items[1]!.text()).toContain('2.')
    expect(items[2]!.text()).toContain('3.')
    expect(items[0]!.text()).toContain('#101')
    expect(items[1]!.text()).toContain('#102')
    expect(items[2]!.text()).toContain('#103')

    const current = layers.findAll('[aria-current="true"]')
    expect(current).toHaveLength(1)
    expect(current[0]!.text()).toContain('#103')
  })

  it('emits open-pr when clicking another stack layer', async () => {
    const wrapper = renderNative(
      nativeStack({ incomplete: false }),
      [stackLayer(1, 101, 'layer-1'), stackLayer(2, 102, null), stackLayer(3, 103, 'me')],
    )

    await wrapper.get('button[aria-label="Open stack PR #101"]').trigger('click')
    expect(wrapper.emitted('open-pr')).toEqual([['layer-1']])

    // The current layer is not a button, and a layer without a PR id is not clickable.
    expect(wrapper.findAll('button[aria-label="Open stack PR #103"]')).toHaveLength(0)
    expect(wrapper.findAll('button[aria-label="Open stack PR #102"]')).toHaveLength(0)

    const current = wrapper.get('ol.layers').findAll('[aria-current="true"]')
    expect(current).toHaveLength(1)
    expect(current[0]!.text()).toContain('#103')
  })
})

describe('AnalyticsPanel', () => {
  afterEach(() => {
    apiMock.getAnalytics = null
  })

  function mountWithCells(view: PrView) {
    const response = {
      days: 90, coverage_complete: true, coverage_start: '2026-01-01T00:00:00Z', open_total: 5,
      aging: [], weekly_flow: [],
      heatmap: [
        { repo_full_name: 'a/b', blocker: 'ci_failed', count: 3, maintainer_count: 2, mine_count: 1 },
        { repo_full_name: 'c/d', blocker: 'review_required', count: 2, maintainer_count: 0, mine_count: 2 },
      ],
      first_review: { p50_hours: 1, p90_hours: 2, sample_size: 4, open_without_review: 0, from_created_fallback: 0 },
      merge_latency: { p50_hours: 5, p90_hours: 20, sample_size: 7 },
    } as unknown as AnalyticsResponse
    const getAnalytics = vi.fn().mockResolvedValue(response)
    apiMock.getAnalytics = getAnalytics
    const wrapper = mount(AnalyticsPanel, {
      props: { expanded: true, theme: 'light', revision: 0, view },
      global: { components: { ...legatoStubs, WlSkeleton: defineComponent({ template: '<div />' }) } },
    })
    return { wrapper, getAnalytics }
  }

  it('shows windows and merge latency, and selects a cell from the table', async () => {
    const { wrapper, getAnalytics } = mountWithCells('maintainer')
    await vi.waitFor(() => expect(wrapper.text()).toContain('Time to merge'))
    expect(getAnalytics).toHaveBeenCalledWith(90, expect.anything())
    const buttons = wrapper.findAll('[aria-label="Analytics window"] button')
    expect(buttons.map((b) => b.text())).toEqual(['30d', '90d', '365d'])
    const merge = wrapper.findAll('article').find((a) => a.get('h3').text() === 'Time to merge')!
    expect(merge.findAll('dd').map((d) => d.text()).slice(0, 3)).toEqual(['5.0h', '20.0h', '7'])
    await wrapper.findAll('button').find((b) => b.text() === 'Show table view')!.trigger('click')
    await wrapper.get('button[aria-label^="Filter a/b by"]').trigger('click')
    expect(wrapper.emitted('select-cell')).toEqual([['a/b', 'ci_failed']])
    wrapper.unmount()
  })

  it('scopes the heatmap to the active view without refetching', async () => {
    const { wrapper, getAnalytics } = mountWithCells('maintainer')
    await vi.waitFor(() => expect(wrapper.text()).toContain('Repository by blocker (Maintainer)'))
    expect(wrapper.text()).toContain('5 open across both views')
    await wrapper.findAll('button').find((b) => b.text() === 'Show table view')!.trigger('click')
    const rows = () => wrapper.findAll('article')
      .find((a) => a.get('h3').text().startsWith('Repository by blocker'))!
      .findAll('tbody tr')
    expect(rows().map((row) => row.get('td:last-child').text())).toEqual(['2'])
    await wrapper.setProps({ view: 'mine' })
    expect(wrapper.text()).toContain('Repository by blocker (My PRs)')
    expect(wrapper.text()).not.toContain('Repository by blocker (Maintainer)')
    expect(rows().map((row) => row.get('td:last-child').text())).toEqual(['1', '2'])
    await wrapper.get('button[aria-label^="Filter c/d by"]').trigger('click')
    expect(wrapper.emitted('select-cell')).toEqual([['c/d', 'review_required']])
    expect(getAnalytics).toHaveBeenCalledTimes(1)
    wrapper.unmount()
  })
})

describe('StatusChip and Legato icons', () => {
  addCollection(lucideIcons)

  const OfflineIconByName = defineComponent({
    inheritAttrs: false,
    props: {
      name: { type: String, required: true },
      mode: { type: String, default: 'svg' },
    },
    setup(props, { attrs }) {
      return () => h(OfflineIcon, { ...attrs, icon: props.name })
    },
  })
  const icons = createLegatoIcons(OfflineIconByName)

  it('renders the StatusChip icon as a sized SVG', () => {
    const meta = blockerMeta('draft')
    const wrapper = mount(StatusChip, {
      props: { meta },
      global: {
        plugins: [[WlConfig, { locale: wlLocaleEn, icons }]],
        components: { WlTag },
      },
    })
    const svg = wrapper.get('.wl-tag__icon svg')
    expect(svg.element.children.length).toBeGreaterThan(0)
    expect(svg.attributes('width')).toBe('12px')
    expect(svg.attributes('height')).toBe('12px')
    expect(svg.attributes('data-icon')).toBe(meta.icon)
    wrapper.unmount()
  })

  it('resolves every bundled icon in WlTag', () => {
    for (const icon of BUNDLED_ICONS) {
      const wrapper = mount(WlTag, {
        props: { icon },
        slots: { default: 'Label' },
        global: { plugins: [[WlConfig, { locale: wlLocaleEn, icons }]] },
      })
      const svg = wrapper.find('.wl-tag__icon svg')
      expect(svg.exists(), icon).toBe(true)
      expect(svg.element.children.length, icon).toBeGreaterThan(0)
      expect(wrapper.find('.wl-icon--slot').exists(), icon).toBe(false)
      wrapper.unmount()
    }
  })
})
