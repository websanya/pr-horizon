import { computed, ref, type Ref } from 'vue'

export type AppearanceMode = 'cloud' | 'night' | 'system'
export type ThemeName = 'horizon-cloud' | 'horizon-night'

const STORAGE_KEY = 'prh-theme'

export function parseAppearance(raw: string | null | undefined): AppearanceMode {
  if (raw === 'cloud' || raw === 'legato') return 'cloud'
  if (raw === 'night' || raw === 'legato-dark') return 'night'
  return 'system'
}

export function resolveTheme(mode: AppearanceMode, systemDark: boolean): ThemeName {
  if (mode === 'night') return 'horizon-night'
  if (mode === 'cloud') return 'horizon-cloud'
  return systemDark ? 'horizon-night' : 'horizon-cloud'
}

function systemPrefersDark(): boolean {
  if (typeof window === 'undefined') return false
  if (typeof window.matchMedia !== 'function') return false
  return window.matchMedia('(prefers-color-scheme: dark)').matches
}

function readStoredAppearance(): AppearanceMode {
  if (typeof window === 'undefined') return 'system'
  try {
    if (typeof window.localStorage === 'undefined' || window.localStorage === null) return 'system'
    return parseAppearance(window.localStorage.getItem(STORAGE_KEY))
  } catch {
    return 'system'
  }
}

function initialAppearance(): AppearanceMode {
  return readStoredAppearance()
}

const fallbackStates = new Map<string, Ref<unknown>>()

function getState<T>(key: string, init: () => T): Ref<T> {
  if (typeof useState === 'function') return useState<T>(key, init)
  let existing = fallbackStates.get(key) as Ref<T> | undefined
  if (!existing) {
    existing = ref(init()) as Ref<T>
    fallbackStates.set(key, existing as Ref<unknown>)
  }
  return existing
}

function applyToDom(mode: AppearanceMode, resolved: ThemeName): void {
  if (typeof document === 'undefined') return
  document.documentElement.dataset.wlTheme = resolved
  document.documentElement.dataset.prhAppearance = mode
  const metaThemeColor = document.querySelector('meta[name="theme-color"]')
  if (metaThemeColor) {
    metaThemeColor.setAttribute('content', resolved === 'horizon-night' ? '#0A171E' : '#F7F8F7')
  }
  const metaColorScheme = document.querySelector('meta[name="color-scheme"]')
  if (metaColorScheme) {
    const content = mode === 'night' ? 'dark' : mode === 'cloud' ? 'light' : 'light dark'
    metaColorScheme.setAttribute('content', content)
  }
}

let listenerAttached = false

function attachSingletonListeners(
  appearance: ReturnType<typeof useState<AppearanceMode>>,
  theme: ReturnType<typeof useState<ThemeName>>,
): void {
  if (typeof window === 'undefined') return
  if (listenerAttached) return
  listenerAttached = true

  if (typeof window.matchMedia === 'function') {
    const query = window.matchMedia('(prefers-color-scheme: dark)')
    const onChange = (event: MediaQueryListEvent | MediaQueryList) => {
      if (appearance.value !== 'system') return
      const resolved = resolveTheme('system', event.matches)
      theme.value = resolved
      applyToDom('system', resolved)
    }
    if (typeof query.addEventListener === 'function') {
      query.addEventListener('change', (event: MediaQueryListEvent) => onChange(event))
    } else if (typeof (query as unknown as { addListener?: (listener: (event: MediaQueryListEvent) => void) => void }).addListener === 'function') {
      ;(query as unknown as { addListener: (listener: (event: MediaQueryListEvent) => void) => void }).addListener(onChange)
    }
  }

  window.addEventListener('storage', (event: StorageEvent) => {
    if (event.key === STORAGE_KEY || event.key === null) {
      const next = parseAppearance(readStoredAppearance())
      const resolved = resolveTheme(next, systemPrefersDark())
      appearance.value = next
      theme.value = resolved
      applyToDom(next, resolved)
    }
  })
}

export function useTheme() {
  const appearance = getState<AppearanceMode>('prh-appearance', initialAppearance)
  const theme = getState<ThemeName>('prh-theme', () => resolveTheme(appearance.value, systemPrefersDark()))
  const isDark = computed(() => theme.value === 'horizon-night')

  attachSingletonListeners(appearance, theme)

  if (typeof document !== 'undefined') {
    applyToDom(appearance.value, theme.value)
  }

  function setAppearance(next: AppearanceMode): void {
    appearance.value = next
    const resolved = resolveTheme(next, systemPrefersDark())
    theme.value = resolved
    applyToDom(next, resolved)
    try {
      if (typeof window !== 'undefined' && typeof window.localStorage !== 'undefined' && window.localStorage !== null) {
        if (next === 'system') {
          window.localStorage.removeItem(STORAGE_KEY)
        } else {
          window.localStorage.setItem(STORAGE_KEY, next)
        }
      }
    } catch {
      // Storage can be unavailable. The theme still applies for this session.
    }
  }

  function setTheme(next: ThemeName): void {
    setAppearance(next === 'horizon-night' ? 'night' : 'cloud')
  }

  function toggleTheme(): void {
    setAppearance(isDark.value ? 'cloud' : 'night')
  }

  return { theme, appearance, isDark, setAppearance, setTheme, toggleTheme }
}
