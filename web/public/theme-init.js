(function () {
  var theme = null
  try {
    theme = window.localStorage.getItem('prh-theme')
  } catch (error) {
    theme = null
  }
  if (theme !== 'legato-dark' && theme !== 'legato') {
    var prefersLight = window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches
    theme = prefersLight ? 'legato' : 'legato-dark'
  }
  document.documentElement.dataset.wlTheme = theme
})()
