(function () {
  var mode = 'system'
  var raw = null
  try {
    raw = window.localStorage.getItem('prh-theme')
  } catch (error) {
    raw = null
  }

  // Migrate legacy values from the pre-Horizon theme names.
  if (raw === 'legato') {
    mode = 'cloud'
  } else if (raw === 'legato-dark') {
    mode = 'night'
  } else if (raw === 'cloud' || raw === 'night' || raw === 'system') {
    mode = raw
  } else {
    mode = 'system'
  }

  var theme = 'horizon-cloud'
  if (mode === 'night') {
    theme = 'horizon-night'
  } else if (mode === 'system') {
    theme = window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches
      ? 'horizon-night'
      : 'horizon-cloud'
  }

  document.documentElement.dataset.wlTheme = theme
  document.documentElement.dataset.prhAppearance = mode

  function syncMeta() {
    var themeColor = document.querySelector('meta[name="theme-color"]')
    if (themeColor) {
      themeColor.setAttribute('content', theme === 'horizon-night' ? '#0E1D25' : '#F0EEE9')
    }

    var colorScheme = document.querySelector('meta[name="color-scheme"]')
    if (colorScheme) {
      colorScheme.setAttribute('content', mode === 'night' ? 'dark' : mode === 'cloud' ? 'light' : 'light dark')
    }

    return themeColor !== null && colorScheme !== null
  }

  if (!syncMeta() && document.addEventListener) {
    document.addEventListener('DOMContentLoaded', syncMeta, { once: true })
  }
})()
