// @vitest-environment happy-dom
import { readFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { runInNewContext } from 'node:vm'
import { enableAutoUnmount, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { defineComponent, nextTick } from 'vue'
import InboxPanel from '../app/components/InboxPanel.vue'
import { parseAppearance, resolveTheme } from '../app/composables/useTheme'

const testDir = dirname(fileURLToPath(import.meta.url))
const themeInitPath = resolve(testDir, '../public/theme-init.js')
const themeInitSource = readFileSync(themeInitPath, 'utf8')

const api = vi.hoisted(() => ({
  listPrs: vi.fn(),
  listIssues: vi.fn(),
  markSeen: vi.fn(),
  actOnIssue: vi.fn(),
}))

vi.mock('../app/composables/usePrApi', () => ({
  errorStatus: () => 500,
  setCsrfToken: vi.fn(),
  setUnauthorizedHandler: vi.fn(),
  usePrApi: () => api,
}))

vi.mock('../app/components/HorizonScene.vue', () => ({
  default: defineComponent({ name: 'HorizonScene', template: '<div class="horizon-stub" />' }),
}))

vi.mock('../app/composables/useFormat', () => ({
  blockerMeta: (blocker: string) => ({ label: blocker }),
  formatRelativeTime: (date: string) => date,
}))

enableAutoUnmount(afterEach)

function prListResponse(items: unknown[] = []) {
  return {
    items,
    total: items.length,
    filtered_total: items.length,
    bucket_counts: {},
    page: 1,
    limit: 100,
    next_cursor: null,
    last_sync_at: null,
    coverage_complete: true,
  }
}

function issuePage(items: unknown[] = [], nextCursor: string | null = null) {
  return {
    complete: true,
    items,
    next_cursor: nextCursor,
    total: items.length,
    repos: [],
    labels: [],
    counts: {},
    maintainer_open: 0,
    mine_open: 0,
  }
}

function makePr(overrides: Record<string, unknown> = {}) {
  return {
    id: 'pr-1',
    title: 'Fix the thing',
    repo_full_name: 'a/b',
    number: 42,
    author_login: 'octocat',
    author_is_bot: false,
    unread: true,
    roles: ['mine'],
    version: 1,
    last_activity_at: '2026-12-30T00:00:00Z',
    updated_at: '2026-12-30T00:00:00Z',
    triage: { primary_blocker: 'ready_candidate', reason_text: 'Ready for review' },
    ...overrides,
  }
}

function makeIssue(overrides: Record<string, unknown> = {}) {
  return {
    id: 'issue-1',
    title: 'Broken export',
    repo_full_name: 'a/b',
    number: 7,
    author: 'octocat',
    unread: true,
    version: 1,
    state: 'open',
    assigned: false,
    needs_attention: false,
    maintainer: false,
    updated_at: '2026-12-30T00:00:00Z',
    ...overrides,
  }
}

function renderInbox(props: Record<string, unknown> = {}) {
  return mount(InboxPanel, {
    props: {
      me: null,
      dark: false,
      revision: 0,
      coverageComplete: true,
      syncing: false,
      blocked: false,
      repos: ['a/b'],
      selectedPrId: null,
      selectedIssueId: null,
      ...props,
    },
    global: {
      components: {
        WlInput: defineComponent({ template: '<input />' }),
        WlSelect: defineComponent({ template: '<select><slot /></select>' }),
        WlButton: defineComponent({ template: '<button type="button"><slot /></button>' }),
      },
    },
  })
}

function initialsOf(author: string, isBot = false): string {
  if (isBot) return 'BOT'
  const letters = author.toUpperCase().replace(/[^A-Z]/g, '')
  if (letters.length >= 2) return letters.slice(0, 2)
  if (letters.length === 1) return `${letters}X`
  return 'PR'
}

async function settle(rounds = 8): Promise<void> {
  for (let i = 0; i < rounds; i += 1) await nextTick()
}

beforeEach(() => {
  vi.resetAllMocks()
  document.documentElement.removeAttribute('data-wl-theme')
  document.documentElement.removeAttribute('data-prh-appearance')
  document.head.querySelectorAll('meta[name="theme-color"], meta[name="color-scheme"]').forEach((meta) => meta.remove())
  const themeColor = document.createElement('meta')
  themeColor.setAttribute('name', 'theme-color')
  themeColor.setAttribute('content', '#F0EEE9')
  document.head.append(themeColor)
  const colorScheme = document.createElement('meta')
  colorScheme.setAttribute('name', 'color-scheme')
  colorScheme.setAttribute('content', 'light dark')
  document.head.append(colorScheme)
  localStorage.clear()
})

afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
})

describe('parseAppearance and resolveTheme', () => {
  it('maps legacy and canonical appearance names', () => {
    expect(parseAppearance('legato')).toBe('cloud')
    expect(parseAppearance('cloud')).toBe('cloud')
    expect(parseAppearance('legato-dark')).toBe('night')
    expect(parseAppearance('night')).toBe('night')
    expect(parseAppearance('system')).toBe('system')
    expect(parseAppearance(null)).toBe('system')
    expect(parseAppearance('unknown')).toBe('system')
    expect(resolveTheme('cloud', true)).toBe('horizon-cloud')
    expect(resolveTheme('cloud', false)).toBe('horizon-cloud')
    expect(resolveTheme('night', false)).toBe('horizon-night')
    expect(resolveTheme('night', true)).toBe('horizon-night')
    expect(resolveTheme('system', true)).toBe('horizon-night')
    expect(resolveTheme('system', false)).toBe('horizon-cloud')
  })
})

describe('useTheme', () => {
  async function loadUseTheme() {
    vi.resetModules()
    return (await import('../app/composables/useTheme')).useTheme
  }

  function stubMatchMedia(initialMatches: boolean) {
    const listeners = new Set<(event: MediaQueryListEvent) => void>()
    const query = {
      get matches() { return initialMatches },
      addEventListener: vi.fn((type: string, listener: (event: MediaQueryListEvent) => void) => {
        if (type === 'change') listeners.add(listener)
      }),
      removeEventListener: vi.fn((type: string, listener: (event: MediaQueryListEvent) => void) => {
        if (type === 'change') listeners.delete(listener)
      }),
    }
    vi.stubGlobal('matchMedia', vi.fn(() => query))
    return {
      fire(matches: boolean) {
        initialMatches = matches
        for (const listener of [...listeners]) {
          listener({ matches } as MediaQueryListEvent)
        }
      },
    }
  }

  it('defaults to system and follows the OS preference', async () => {
    const media = stubMatchMedia(false)
    const useTheme = await loadUseTheme()
    const theme = useTheme()
    expect(theme.appearance.value).toBe('system')
    expect(theme.theme.value).toBe('horizon-cloud')
    expect(document.documentElement.dataset.wlTheme).toBe('horizon-cloud')
    expect(document.documentElement.dataset.prhAppearance).toBe('system')
    expect(document.querySelector('meta[name="theme-color"]')!.getAttribute('content')).toBe('#F0EEE9')
    expect(document.querySelector('meta[name="color-scheme"]')!.getAttribute('content')).toBe('light dark')

    media.fire(true)
    await settle()
    expect(theme.theme.value).toBe('horizon-night')
    expect(document.documentElement.dataset.wlTheme).toBe('horizon-night')
    expect(document.documentElement.dataset.prhAppearance).toBe('system')
    expect(document.querySelector('meta[name="theme-color"]')!.getAttribute('content')).toBe('#0E1D25')
    expect(document.querySelector('meta[name="color-scheme"]')!.getAttribute('content')).toBe('light dark')
  })

  it('pins an explicit appearance and ignores OS changes', async () => {
    const media = stubMatchMedia(false)
    const useTheme = await loadUseTheme()
    const theme = useTheme()
    theme.setAppearance('cloud')
    expect(localStorage.getItem('prh-theme')).toBe('cloud')
    expect(theme.theme.value).toBe('horizon-cloud')
    expect(document.documentElement.dataset.wlTheme).toBe('horizon-cloud')
    expect(document.documentElement.dataset.prhAppearance).toBe('cloud')
    expect(document.querySelector('meta[name="color-scheme"]')!.getAttribute('content')).toBe('light')

    media.fire(true)
    await settle()
    expect(theme.theme.value).toBe('horizon-cloud')
    expect(document.documentElement.dataset.wlTheme).toBe('horizon-cloud')

    theme.setAppearance('night')
    expect(localStorage.getItem('prh-theme')).toBe('night')
    expect(theme.theme.value).toBe('horizon-night')
    expect(document.documentElement.dataset.wlTheme).toBe('horizon-night')
    expect(document.documentElement.dataset.prhAppearance).toBe('night')
    expect(document.querySelector('meta[name="color-scheme"]')!.getAttribute('content')).toBe('dark')

    media.fire(false)
    await settle()
    expect(theme.theme.value).toBe('horizon-night')
    expect(document.documentElement.dataset.wlTheme).toBe('horizon-night')
  })

  it('removes the stored override when system is selected', async () => {
    const media = stubMatchMedia(true)
    const useTheme = await loadUseTheme()
    const theme = useTheme()
    theme.setAppearance('night')
    expect(localStorage.getItem('prh-theme')).toBe('night')
    theme.setAppearance('system')
    expect(localStorage.getItem('prh-theme')).toBeNull()
    expect(theme.theme.value).toBe('horizon-night')
    expect(document.documentElement.dataset.prhAppearance).toBe('system')
    media.fire(false)
  })

  it('toggles between horizon-cloud and horizon-night', async () => {
    stubMatchMedia(false)
    const useTheme = await loadUseTheme()
    const theme = useTheme()
    theme.setAppearance('cloud')
    expect(theme.theme.value).toBe('horizon-cloud')
    theme.toggleTheme()
    expect(theme.theme.value).toBe('horizon-night')
    expect(theme.appearance.value).toBe('night')
    theme.toggleTheme()
    expect(theme.theme.value).toBe('horizon-cloud')
    expect(theme.appearance.value).toBe('cloud')
    expect(theme.isDark.value).toBe(false)
  })
})

describe('theme-init.js', () => {
  function runThemeInit(stored: string | null, systemDark: boolean) {
    const documentStub = {
      documentElement: { dataset: {} as Record<string, string> },
      querySelector: vi.fn((selector: string) => {
        if (selector === 'meta[name="theme-color"]') return { getAttribute: () => null, setAttribute: vi.fn() }
        if (selector === 'meta[name="color-scheme"]') return { getAttribute: () => null, setAttribute: vi.fn() }
        return null
      }),
    }
    const windowStub = {
      localStorage: { getItem: vi.fn(() => stored) },
      matchMedia: vi.fn(() => ({ matches: systemDark, addEventListener: vi.fn(), removeEventListener: vi.fn() })),
      addEventListener: vi.fn(),
    }
    runInNewContext(themeInitSource, {
      window: windowStub,
      document: documentStub,
      localStorage: windowStub.localStorage,
      matchMedia: windowStub.matchMedia,
      addEventListener: windowStub.addEventListener,
      console,
    })
    return documentStub.documentElement.dataset
  }

  it('maps legacy stored themes to Horizon themes', () => {
    expect(runThemeInit('legato', false)).toMatchObject({ wlTheme: 'horizon-cloud', prhAppearance: 'cloud' })
    expect(runThemeInit('legato-dark', false)).toMatchObject({ wlTheme: 'horizon-night', prhAppearance: 'night' })
  })

  it('falls back to the system preference when nothing is stored', () => {
    expect(runThemeInit(null, false)).toMatchObject({ wlTheme: 'horizon-cloud', prhAppearance: 'system' })
    expect(runThemeInit(null, true)).toMatchObject({ wlTheme: 'horizon-night', prhAppearance: 'system' })
  })
})

describe('InboxPanel', () => {
  beforeEach(() => {
    api.listPrs.mockResolvedValue(prListResponse())
    api.listIssues.mockResolvedValue(issuePage())
    api.markSeen.mockResolvedValue(undefined)
    api.actOnIssue.mockResolvedValue(undefined)
  })

  it('deduplicates dual-role PRs and Issues', async () => {
    const dualPr = makePr({ id: 'pr-dual', roles: ['maintainer', 'mine'], title: 'Fix the thing' })
    const dualIssue = makeIssue({ id: 'issue-dual', title: 'Broken export' })

    api.listPrs.mockImplementation((params: Record<string, unknown>) => {
      if (params.state === 'merged') return Promise.resolve(prListResponse())
      if (params.view === 'maintainer') return Promise.resolve(prListResponse([dualPr]))
      if (params.view === 'mine') return Promise.resolve(prListResponse([dualPr]))
      return Promise.resolve(prListResponse())
    })

    api.listIssues.mockImplementation((params: Record<string, unknown>) => {
      if (params.view === 'maintainer') return Promise.resolve(issuePage([dualIssue]))
      if (params.view === 'mine') return Promise.resolve(issuePage([dualIssue]))
      return Promise.resolve(issuePage())
    })

    const wrapper = renderInbox()
    await settle()

    const rows = wrapper.findAll('button.inbox-row')
    expect(rows).toHaveLength(2)
    expect(wrapper.text()).toContain('Fix the thing')
    expect(wrapper.text()).toContain('Broken export')
  })

  it('renders deterministic local initials and never a remote avatar', async () => {
    const pr = makePr({ author_login: 'Ada Lovelace' })

    api.listPrs.mockImplementation((params: Record<string, unknown>) => {
      if (params.state === 'merged') return Promise.resolve(prListResponse())
      if (params.view === 'maintainer') return Promise.resolve(prListResponse([pr]))
      if (params.view === 'mine') return Promise.resolve(prListResponse([pr]))
      return Promise.resolve(prListResponse())
    })

    const wrapper = renderInbox({
      me: { login: 'octocat', name: 'Octo Cat', avatar_url: 'https://avatars.githubusercontent.com/u/1?v=4' },
    })
    await settle()

    const images = wrapper.findAll('img')
    for (const image of images) {
      const src = image.attributes('src') ?? ''
      expect(src.startsWith('http')).toBe(false)
      if (src) expect(src.startsWith('/illustrations/horizon-')).toBe(true)
    }

    expect(wrapper.text()).toContain(initialsOf('Ada Lovelace'))
    expect(wrapper.text()).not.toContain('avatars.githubusercontent.com')
  })

  it('emits selectPr with the preferred view and selectIssue with the id', async () => {
    const pr = makePr({ id: 'pr-click', roles: ['mine'], title: 'Fix the thing' })
    const issue = makeIssue({ id: 'issue-click', title: 'Broken export' })

    api.listPrs.mockImplementation((params: Record<string, unknown>) => {
      if (params.state === 'merged') return Promise.resolve(prListResponse())
      if (params.view === 'maintainer') return Promise.resolve(prListResponse([pr]))
      if (params.view === 'mine') return Promise.resolve(prListResponse([pr]))
      return Promise.resolve(prListResponse())
    })

    api.listIssues.mockImplementation((params: Record<string, unknown>) => {
      if (params.view === 'maintainer') return Promise.resolve(issuePage([issue]))
      if (params.view === 'mine') return Promise.resolve(issuePage([issue]))
      return Promise.resolve(issuePage())
    })

    const wrapper = renderInbox()
    await settle()

    const rows = wrapper.findAll('button.inbox-row')
    const prRow = rows.find((row) => row.text().includes('Fix the thing'))!
    await prRow.trigger('click')
    expect(wrapper.emitted('selectPr')).toBeTruthy()
    const prArgs = wrapper.emitted('selectPr')![0]!
    expect(prArgs[0]).toBe('pr-click')
    expect(prArgs[1]).toBe('mine')

    const issueRow = rows.find((row) => row.text().includes('Broken export'))!
    await issueRow.trigger('click')
    expect(wrapper.emitted('selectIssue')).toEqual([['issue-click']])
  })

  it('marks a PR read through the API and emits changed', async () => {
    const pr = makePr({ id: 'pr-seen', unread: true })

    api.listPrs.mockImplementation((params: Record<string, unknown>) => {
      if (params.state === 'merged') return Promise.resolve(prListResponse())
      if (params.view === 'maintainer') return Promise.resolve(prListResponse([pr]))
      if (params.view === 'mine') return Promise.resolve(prListResponse([pr]))
      return Promise.resolve(prListResponse())
    })

    const wrapper = renderInbox()
    await settle()

    const markButton = wrapper.findAll('button').find((button) => button.text().toLowerCase().includes('mark read'))!
    await markButton.trigger('click')
    await settle()

    expect(api.markSeen).toHaveBeenCalledWith('pr-seen', pr.version)
    expect(wrapper.emitted('changed')).toBeTruthy()
  })

  it('marks an Issue seen through actOnIssue and emits changed', async () => {
    const issue = makeIssue({ id: 'issue-seen', unread: true })

    api.listIssues.mockImplementation((params: Record<string, unknown>) => {
      if (params.view === 'maintainer') return Promise.resolve(issuePage([issue]))
      if (params.view === 'mine') return Promise.resolve(issuePage([issue]))
      return Promise.resolve(issuePage())
    })

    const wrapper = renderInbox()
    await settle()

    const markButton = wrapper.findAll('button').find((button) => button.text().toLowerCase().includes('mark read'))!
    await markButton.trigger('click')
    await settle()

    expect(api.actOnIssue).toHaveBeenCalledWith('issue-seen', expect.objectContaining({ action: 'seen' }))
    expect(wrapper.emitted('changed')).toBeTruthy()
  })

  it('shows the caught-up empty state only when the unread inbox is provably complete', async () => {
    api.listPrs.mockResolvedValue(prListResponse())
    api.listIssues.mockResolvedValue(issuePage())

    const complete = renderInbox({ coverageComplete: true, syncing: false })
    await settle()
    expect(complete.text()).toContain("You're all caught up")
    complete.unmount()

    for (const patch of [
      { tab: 'all' },
      { coverageComplete: false },
      { syncing: true },
    ]) {
      api.listPrs.mockResolvedValue(prListResponse())
      api.listIssues.mockResolvedValue(issuePage())
      const wrapper = renderInbox({ coverageComplete: true, syncing: false, ...patch })
      await settle()
      expect(wrapper.text()).not.toContain("You're all caught up")
      wrapper.unmount()
    }

    api.listPrs.mockResolvedValue(prListResponse())
    api.listIssues.mockRejectedValue(new Error('offline'))
    const failed = renderInbox({ coverageComplete: true, syncing: false })
    await settle()
    expect(failed.text()).not.toContain("You're all caught up")
    failed.unmount()
  })

  it('shows honest partial data when coverage is incomplete or listIssues fails', async () => {
    api.listPrs.mockResolvedValue(prListResponse())
    api.listIssues.mockResolvedValue(issuePage())
    const partial = renderInbox({ coverageComplete: false })
    await settle()
    expect(partial.text()).toContain('No unread updates in the available data')
    expect(partial.text()).not.toContain("You're all caught up")
    partial.unmount()

    api.listPrs.mockResolvedValue(prListResponse())
    api.listIssues.mockRejectedValue(new Error('offline'))
    const failed = renderInbox({ coverageComplete: true })
    await settle()
    expect(failed.text()).toContain('No unread updates in the available data')
    expect(failed.text()).not.toContain("You're all caught up")
    failed.unmount()
  })

  it('treats an incomplete issue list as partial even with full coverage', async () => {
    api.listPrs.mockResolvedValue(prListResponse())
    api.listIssues.mockResolvedValue({ complete: false, items: [], next_cursor: null })
    const wrapper = renderInbox({ coverageComplete: true, syncing: false })
    await settle()
    expect(wrapper.text()).not.toContain("You're all caught up")
    expect(wrapper.emitted('unreadCount')).toEqual([[null]])
    wrapper.unmount()
  })

  it('emits unreadCount null when listIssues fails or the response is truncated', async () => {
    api.listPrs.mockResolvedValue(prListResponse())
    api.listIssues.mockRejectedValue(new Error('offline'))
    const failed = renderInbox()
    await settle()
    expect(failed.emitted('unreadCount')).toEqual([[null]])
    failed.unmount()

    api.listPrs.mockResolvedValue(prListResponse())
    api.listIssues.mockResolvedValue(issuePage([], 2))
    const truncated = renderInbox()
    await settle()
    expect(truncated.emitted('unreadCount')).toEqual([[null]])
    truncated.unmount()
  })
})
