export type ThemeName = 'legato-dark' | 'legato'

const STORAGE_KEY = 'prh-theme'

function currentTheme(): ThemeName {
  if (typeof document === 'undefined') return 'legato-dark'
  return document.documentElement.dataset.wlTheme === 'legato' ? 'legato' : 'legato-dark'
}

export function useTheme() {
  const theme = useState<ThemeName>('prh-theme', currentTheme)

  function setTheme(next: ThemeName) {
    theme.value = next
    document.documentElement.dataset.wlTheme = next
    try {
      localStorage.setItem(STORAGE_KEY, next)
    } catch {
      // Storage can be unavailable. The theme still applies for this session.
    }
  }

  function toggleTheme() {
    setTheme(theme.value === 'legato-dark' ? 'legato' : 'legato-dark')
  }

  return { theme, setTheme, toggleTheme }
}
