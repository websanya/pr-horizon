// @vitest-environment happy-dom
import { existsSync, readFileSync, readdirSync } from 'node:fs'
import { execFileSync } from 'node:child_process'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { runInNewContext } from 'node:vm'
import { enableAutoUnmount, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { defineComponent, nextTick } from 'vue'
import InboxPanel from '../app/components/InboxPanel.vue'
import { parseAppearance, resolveTheme } from '../app/composables/useTheme'

const testDir = dirname(fileURLToPath(import.meta.url))
const webRoot = resolve(testDir, '..')
const themeInitPath = resolve(testDir, '../public/theme-init.js')
const themeInitSource = readFileSync(themeInitPath, 'utf8')
const mainCssPath = resolve(testDir, '../app/assets/css/main.css')
const mainCssSource = readFileSync(mainCssPath, 'utf8')
const illustrationsDir = resolve(testDir, '../public/illustrations')
const iconsDir = resolve(testDir, '../public/icons')
const componentsDir = resolve(testDir, '../app/components')
const themesDir = resolve(testDir, '../app/assets/themes')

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

type Rgb = { r: number; g: number; b: number }

function parseHex(color: string): Rgb {
  const value = color.trim().replace(/^#/, '')
  const full = value.length === 3
    ? value.split('').map((channel) => channel + channel).join('')
    : value
  if (!/^[0-9a-fA-F]{6}$/.test(full)) throw new Error(`Unsupported color token: ${color}`)
  return {
    r: Number.parseInt(full.slice(0, 2), 16),
    g: Number.parseInt(full.slice(2, 4), 16),
    b: Number.parseInt(full.slice(4, 6), 16),
  }
}

function channelLuminance(channel: number): number {
  const srgb = channel / 255
  return srgb <= 0.04045 ? srgb / 12.92 : Math.pow((srgb + 0.055) / 1.055, 2.4)
}

function relativeLuminance(color: string): number {
  const { r, g, b } = parseHex(color)
  return 0.2126 * channelLuminance(r) + 0.7152 * channelLuminance(g) + 0.0722 * channelLuminance(b)
}

function contrastRatio(foreground: string, background: string): number {
  const a = relativeLuminance(foreground)
  const b = relativeLuminance(background)
  const lighter = Math.max(a, b)
  const darker = Math.min(a, b)
  return (lighter + 0.05) / (darker + 0.05)
}

function hueOf(color: string): number {
  const { r, g, b } = parseHex(color)
  const rn = r / 255
  const gn = g / 255
  const bn = b / 255
  const max = Math.max(rn, gn, bn)
  const min = Math.min(rn, gn, bn)
  const delta = max - min
  if (delta === 0) return 0
  let hue: number
  if (max === rn) hue = ((gn - bn) / delta) % 6
  else if (max === gn) hue = (bn - rn) / delta + 2
  else hue = (rn - gn) / delta + 4
  const degrees = hue * 60
  return degrees < 0 ? degrees + 360 : degrees
}

function circularHueDistance(a: string, b: string): number {
  const delta = Math.abs(hueOf(a) - hueOf(b))
  return delta > 180 ? 360 - delta : delta
}

function ruleBody(css: string, selector: string): string | null {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const patterns = [
    new RegExp(`${escaped}\\s*\\{([^}]*)\\}`, 'm'),
    new RegExp(`${escaped.replace(/"/g, "'")}\\s*\\{([^}]*)\\}`, 'm'),
    new RegExp(`${escaped.replace(/'/g, '"')}\\s*\\{([^}]*)\\}`, 'm'),
  ]
  for (const pattern of patterns) {
    const match = pattern.exec(css)
    if (match) return match[1]!
  }
  return null
}

function tokenFromRule(body: string, name: string): string | null {
  const match = new RegExp(`--${name}\\s*:\\s*([^;]+);`).exec(body)
  if (!match) return null
  const value = match[1]!.trim()
  return value.startsWith('var(') ? null : value
}

function mediaBlock(css: string, condition: string): string {
  const start = css.indexOf(`@media ${condition}`)
  if (start === -1) throw new Error(`Missing @media ${condition} block`)
  const open = css.indexOf('{', start)
  let depth = 0
  for (let index = open; index < css.length; index += 1) {
    const char = css[index]
    if (char === '{') depth += 1
    else if (char === '}') {
      depth -= 1
      if (depth === 0) return css.slice(open + 1, index)
    }
  }
  throw new Error(`Unbalanced @media ${condition} block`)
}

function themeTokens(themeName: 'horizon-cloud' | 'horizon-night'): Record<string, string> {
  const jsonPath = resolve(themesDir, `${themeName}.json`)
  const palette = JSON.parse(readFileSync(jsonPath, 'utf8')) as {
    palette: Record<string, string>
    overrides: Record<string, string>
  }
  const fallbacks: Record<string, string> = {
    ...palette.palette,
    ...palette.overrides,
  }
  const cssBlock = ruleBody(mainCssSource, `[data-wl-theme="${themeName}"]`)
  if (cssBlock === null) throw new Error(`Missing [data-wl-theme="${themeName}"] block in main.css`)
  const compiledCssSource = readFileSync(resolve(themesDir, `${themeName}.css`), 'utf8')

  function token(name: string): string {
    const fromCss = tokenFromRule(cssBlock, name) ?? tokenFromRule(compiledCssSource, name)
    if (fromCss !== null) return fromCss
    const fromFallback = fallbacks[name] ?? fallbacks[`--${name}`]
    if (fromFallback !== undefined && !fromFallback.startsWith('var(')) return fromFallback
    const paletteName: Record<string, string> = {
      'prh-canvas': 'background',
      'prh-surface': 'surface',
      'prh-text': 'text',
      'wl-text-2': 'mutedText',
      'wl-color-text-2': 'mutedText',
    }
    const mapped = paletteName[name]
    if (mapped !== undefined && palette.palette[mapped] !== undefined) return palette.palette[mapped]!
    throw new Error(`Missing token --${name} for ${themeName}`)
  }

  return {
    canvas: token('prh-canvas'),
    surface: token('prh-surface'),
    soft: token('wl-bg-soft'),
    hover: token('wl-bg-hover'),
    text: token('prh-text'),
    text2: token('wl-text-2') ?? token('wl-color-text-2'),
    incoming: token('prh-incoming'),
    outgoing: token('prh-outgoing'),
    borderControl: token('prh-border-control'),
    pass: token('prh-pass'),
    warn: token('prh-warn'),
    fail: token('prh-fail'),
    accentInk: token('h-accent-ink'),
    accentFill: token('h-accent-fill'),
    brandWave: token('h-brand-wave'),
    onAccent: token('wl-on-accent'),
    danger: token('wl-danger'),
    dangerHover: token('wl-danger-hover'),
  }
}

beforeEach(() => {
  vi.resetAllMocks()
  document.documentElement.removeAttribute('data-wl-theme')
  document.documentElement.removeAttribute('data-prh-appearance')
  document.head.querySelectorAll('meta[name="theme-color"], meta[name="color-scheme"]').forEach((meta) => meta.remove())
  const themeColor = document.createElement('meta')
  themeColor.setAttribute('name', 'theme-color')
  themeColor.setAttribute('content', '#F7F8F7')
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
    expect(document.querySelector('meta[name="theme-color"]')!.getAttribute('content')).toBe('#F7F8F7')
    expect(document.querySelector('meta[name="color-scheme"]')!.getAttribute('content')).toBe('light dark')

    media.fire(true)
    await settle()
    expect(theme.theme.value).toBe('horizon-night')
    expect(document.documentElement.dataset.wlTheme).toBe('horizon-night')
    expect(document.documentElement.dataset.prhAppearance).toBe('system')
    expect(document.querySelector('meta[name="theme-color"]')!.getAttribute('content')).toBe('#0A171E')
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
    const themeColorSetAttribute = vi.fn()
    const documentStub = {
      documentElement: { dataset: {} as Record<string, string> },
      querySelector: vi.fn((selector: string) => {
        if (selector === 'meta[name="theme-color"]') return { getAttribute: () => null, setAttribute: themeColorSetAttribute }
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
    return {
      dataset: documentStub.documentElement.dataset,
      themeColorSetAttribute,
    }
  }

  function themeColorValue(run: ReturnType<typeof runThemeInit>): string | undefined {
    const call = run.themeColorSetAttribute.mock.calls.find((args) => args[0] === 'content')
    return call?.[1]
  }

  it('maps legacy stored themes to Horizon themes', () => {
    expect(runThemeInit('legato', false).dataset).toMatchObject({ wlTheme: 'horizon-cloud', prhAppearance: 'cloud' })
    expect(runThemeInit('legato-dark', false).dataset).toMatchObject({ wlTheme: 'horizon-night', prhAppearance: 'night' })
  })

  it('falls back to the system preference when nothing is stored', () => {
    expect(runThemeInit(null, false).dataset).toMatchObject({ wlTheme: 'horizon-cloud', prhAppearance: 'system' })
    expect(runThemeInit(null, true).dataset).toMatchObject({ wlTheme: 'horizon-night', prhAppearance: 'system' })
  })

  it('writes the resolved theme-color meta token', () => {
    expect(themeColorValue(runThemeInit('legato', false))).toBe('#F7F8F7')
    expect(themeColorValue(runThemeInit(null, false))).toBe('#F7F8F7')
    expect(themeColorValue(runThemeInit('legato-dark', false))).toBe('#0A171E')
    expect(themeColorValue(runThemeInit(null, true))).toBe('#0A171E')
  })
})

describe('HorizonScene', () => {
  it('mounts the real component instead of the InboxPanel stub', async () => {
    const { default: RealHorizonScene } = await vi.importActual<typeof import('../app/components/HorizonScene.vue')>(
      '../app/components/HorizonScene.vue',
    )
    expect(RealHorizonScene).toBeTruthy()

    const cases: Array<{ variant: 'hero' | 'clear'; dark: boolean; src: string }> = [
      { variant: 'hero', dark: false, src: '/illustrations/horizon-cloud.svg' },
      { variant: 'hero', dark: true, src: '/illustrations/horizon-night.svg' },
      { variant: 'clear', dark: false, src: '/illustrations/horizon-cloud-clear.svg' },
      { variant: 'clear', dark: true, src: '/illustrations/horizon-night-clear.svg' },
    ]

    for (const testCase of cases) {
      const wrapper = mount(RealHorizonScene, {
        props: { variant: testCase.variant, dark: testCase.dark },
      })
      const image = wrapper.get('img')
      expect(image.attributes('src')).toBe(testCase.src)
      expect(image.attributes('aria-hidden')).toBe('true')
      expect(image.attributes('alt')).toBe('')
      wrapper.unmount()
    }
  })
})

describe('pure SVG brand assets', () => {
  const svgFiles = [
    join(illustrationsDir, 'horizon-cloud.svg'),
    join(illustrationsDir, 'horizon-night.svg'),
    join(illustrationsDir, 'horizon-cloud-clear.svg'),
    join(illustrationsDir, 'horizon-night-clear.svg'),
    join(iconsDir, 'icon.svg'),
    join(iconsDir, 'icon-maskable.svg'),
  ]

  const dependencyFreeTokens = ['<image', '<script', '<foreignObject', '@import', 'data:', 'http://', 'https://', '//']

  function assertDependencyFree(source: string, label: string): void {
    const stripped = source.replace(/http:\/\/www\.w3\.org\/2000\/svg/g, '')
    for (const token of dependencyFreeTokens) {
      expect(stripped, `${label} must not contain ${token}`).not.toContain(token)
    }
    expect(stripped, `${label} must not contain inline event handlers`).not.toMatch(/\bon[a-z]+\s*=/i)
  }

  it.each(svgFiles)('keeps %s pure vector, small and dependency free', (filePath) => {
    const raw = readFileSync(filePath, 'utf8')
    expect(Buffer.byteLength(raw, 'utf8')).toBeLessThan(75_000)
    expect(raw).toContain('<svg')
    expect(raw.match(/<path/g)).not.toBeNull()
    expect((raw.match(/<path/g) ?? []).length).toBeGreaterThanOrEqual(3)
    assertDependencyFree(raw, filePath)
  })

  it('keeps HorizonMark vector only and decoratively hidden', () => {
    const markSource = readFileSync(join(componentsDir, 'HorizonMark.vue'), 'utf8')
    expect(markSource).toContain('aria-hidden="true"')
    expect(markSource).toContain('class="horizon-mark"')
    expect((markSource.match(/<path/g) ?? []).length).toBeGreaterThanOrEqual(3)

    const template = /<template>([\s\S]*)<\/template>/.exec(markSource)?.[1] ?? markSource
    const strippedTemplate = template.replace(/http:\/\/www\.w3\.org\/2000\/svg/g, '')
    expect(strippedTemplate, 'HorizonMark.vue template must not contain //').not.toContain('//')

    const svgBlock = /<svg[\s\S]*<\/svg>/.exec(template)?.[0] ?? template
    const strippedSvg = svgBlock.replace(/http:\/\/www\.w3\.org\/2000\/svg/g, '')
    for (const token of ['<image', '<script', '<foreignObject', '@import', 'data:', 'http://', 'https://']) {
      expect(strippedSvg, `HorizonMark.vue svg must not contain ${token}`).not.toContain(token)
    }
    expect(strippedSvg, 'HorizonMark.vue svg must not contain inline event handlers').not.toMatch(/\bon[a-z]+\s*=/i)
  })
})

describe('High-Clarity theme parity and WCAG 2.2 contrast', () => {
  const gaviaBin = resolve(webRoot, 'node_modules/legato-ui/bin/gavia-theme.mjs')

  it('regenerates horizon-cloud.css and horizon-night.css byte for byte', () => {
    expect(existsSync(gaviaBin)).toBe(true)
    for (const name of ['horizon-cloud', 'horizon-night'] as const) {
      const jsonPath = resolve(themesDir, `${name}.json`)
      const cssPath = resolve(themesDir, `${name}.css`)
      expect(existsSync(jsonPath)).toBe(true)
      expect(existsSync(cssPath)).toBe(true)
      expect(() =>
        execFileSync(process.execPath, [gaviaBin, '--config', jsonPath, '--output', cssPath, '--check']),
      ).not.toThrow()
    }
  })

  const expectations: Array<{
    theme: 'horizon-cloud' | 'horizon-night'
    canvas: string
  }> = [
    { theme: 'horizon-cloud', canvas: '#F7F8F7' },
    { theme: 'horizon-night', canvas: '#0A171E' },
  ]

  it.each(expectations)('meets WCAG 2.2 contrast and hue separation for $theme', ({ theme, canvas }) => {
    const tokens = themeTokens(theme)
    expect(tokens.canvas.toUpperCase()).toBe(canvas.toUpperCase())

    for (const ink of [tokens.text, tokens.text2, tokens.incoming, tokens.outgoing]) {
      expect(contrastRatio(ink, tokens.canvas)).toBeGreaterThanOrEqual(4.5)
      expect(contrastRatio(ink, tokens.surface)).toBeGreaterThanOrEqual(4.5)
    }

    for (const ink of [tokens.pass, tokens.warn, tokens.fail]) {
      expect(contrastRatio(ink, tokens.canvas)).toBeGreaterThanOrEqual(4.5)
      expect(contrastRatio(ink, tokens.surface)).toBeGreaterThanOrEqual(4.5)
    }

    for (const background of [tokens.canvas, tokens.surface, tokens.soft, tokens.hover]) {
      expect(contrastRatio(tokens.borderControl, background)).toBeGreaterThanOrEqual(3.0)
    }

    expect(contrastRatio(tokens.accentInk, tokens.accentFill)).toBeGreaterThanOrEqual(4.5)
    expect(contrastRatio(tokens.onAccent, tokens.danger)).toBeGreaterThanOrEqual(4.5)
    expect(contrastRatio(tokens.onAccent, tokens.dangerHover)).toBeGreaterThanOrEqual(4.5)

    for (const ink of [tokens.text, tokens.text2]) {
      for (const background of [tokens.soft, tokens.hover]) {
        expect(contrastRatio(ink, background)).toBeGreaterThanOrEqual(4.5)
      }
    }

    expect(circularHueDistance(tokens.incoming, tokens.outgoing)).toBeGreaterThanOrEqual(55)
  })

  it('keeps the unthemed fallbacks aligned with the Horizon themes', () => {
    const darkFallback = ruleBody(mainCssSource, ':root:not([data-wl-theme])')
    expect(darkFallback).not.toBeNull()

    const night = themeTokens('horizon-night')
    expect(tokenFromRule(darkFallback!, 'prh-canvas')?.toUpperCase()).toBe(night.canvas.toUpperCase())
    expect(tokenFromRule(darkFallback!, 'prh-surface')?.toUpperCase()).toBe(night.surface.toUpperCase())
    expect(tokenFromRule(darkFallback!, 'prh-border-control')?.toUpperCase()).toBe(night.borderControl.toUpperCase())
    expect(tokenFromRule(darkFallback!, 'h-brand-wave')?.toLowerCase()).toBe('#2b8a94')
    expect(night.brandWave.toLowerCase()).toBe('#2b8a94')
    expect(night.brandWave.toLowerCase()).not.toBe('#82d4d7')

    const lightMedia = mediaBlock(mainCssSource, '(prefers-color-scheme: light)')
    const lightFallback = ruleBody(lightMedia, ':root:not([data-wl-theme])')
    expect(lightFallback).not.toBeNull()

    const cloud = themeTokens('horizon-cloud')
    expect(tokenFromRule(lightFallback!, 'prh-canvas')?.toUpperCase()).toBe(cloud.canvas.toUpperCase())
    expect(tokenFromRule(lightFallback!, 'prh-surface')?.toUpperCase()).toBe(cloud.surface.toUpperCase())
    expect(tokenFromRule(lightFallback!, 'prh-incoming')?.toUpperCase()).toBe(cloud.incoming.toUpperCase())
  })

  it('defines high-contrast --prh-border-control in legacy legato themes', () => {
    for (const selector of ["[data-wl-theme='legato']", "[data-wl-theme='legato-dark']"]) {
      const rule = ruleBody(mainCssSource, selector)
      expect(rule).not.toBeNull()
      const canvas = tokenFromRule(rule!, 'prh-canvas')!
      const surface = tokenFromRule(rule!, 'prh-surface')!
      const control = tokenFromRule(rule!, 'prh-border-control')
      expect(control).toBeTruthy()
      expect(contrastRatio(control!, canvas)).toBeGreaterThanOrEqual(3.0)
      expect(contrastRatio(control!, surface)).toBeGreaterThanOrEqual(3.0)
    }
  })

  it('raises border control contrast under prefers-contrast: more for both themes', () => {
    const contrastBlock = mediaBlock(mainCssSource, '(prefers-contrast: more)')

    const cloudRule = ruleBody(contrastBlock, "[data-wl-theme='horizon-cloud']")
    expect(cloudRule).not.toBeNull()
    expect(tokenFromRule(cloudRule!, 'prh-border-control')?.toLowerCase()).toBe('#3d4d52')

    const nightRule = /\[data-wl-theme='horizon-night'\],\s*:root:not\(\[data-wl-theme\]\)\s*\{([^}]*)\}/.exec(contrastBlock)
    expect(nightRule).not.toBeNull()
    expect(tokenFromRule(nightRule![1]!, 'prh-border-control')?.toLowerCase()).toBe('#c0d1d6')

    const cloud = themeTokens('horizon-cloud')
    const night = themeTokens('horizon-night')
    for (const background of [cloud.canvas, cloud.surface]) {
      expect(contrastRatio('#3D4D52', background)).toBeGreaterThanOrEqual(4.5)
    }
    for (const background of [night.canvas, night.surface]) {
      expect(contrastRatio('#C0D1D6', background)).toBeGreaterThanOrEqual(4.5)
    }

    const unthemedLight = mediaBlock(contrastBlock, '(prefers-color-scheme: light)')
    expect(unthemedLight).toContain(':root:not([data-wl-theme])')
    const unthemedLightRule = ruleBody(unthemedLight, ':root:not([data-wl-theme])')
    expect(unthemedLightRule).not.toBeNull()
    expect(tokenFromRule(unthemedLightRule!, 'prh-border-control')?.toLowerCase()).toBe('#3d4d52')
  })

  it('drops text-attenuating opacity from dashboard component styles', () => {
    const guardedSelector = /(?:^|[\s,])(?:\.muted|\.note|\.lead|\.inbox-action|dt)(?![\w-])/
    const opacityDeclaration = /(?:^|;)\s*opacity\s*:\s*([^;}]+)/
    const offenders: string[] = []

    const walk = (dir: string): void => {
      for (const entry of readdirSync(dir, { withFileTypes: true })) {
        const fullPath = join(dir, entry.name)
        if (entry.isDirectory()) walk(fullPath)
        else if (entry.name.endsWith('.vue')) {
          const source = readFileSync(fullPath, 'utf8')
          const rulePattern = /([^{}]+)\{([^{}]*)\}/g
          let match: RegExpExecArray | null
          while ((match = rulePattern.exec(source)) !== null) {
            const selector = match[1]!
            if (!guardedSelector.test(selector)) continue
            const declaration = opacityDeclaration.exec(match[2]!)
            if (declaration === null) continue
            const value = parseFloat(declaration[1]!.trim())
            if (!Number.isNaN(value) && value < 1) {
              offenders.push(`${fullPath} -> ${selector.trim()} { opacity: ${declaration[1]!.trim()} }`)
            }
          }
        }
      }
    }

    walk(componentsDir)
    expect(offenders).toEqual([])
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
