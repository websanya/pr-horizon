const MANIFEST = '/_nuxt/builds/latest.json'
const IDLE_MS = 2000

async function buildId(path: string, signal: AbortSignal): Promise<string | null> {
  const response = await fetch(path, { cache: 'no-store', credentials: 'same-origin', redirect: 'error', signal })
  if (!response.ok) return null
  const data: unknown = await response.json()
  if (!data || typeof data !== 'object' || !('id' in data)) return null
  return typeof data.id === 'string' && /^[\w.-]{1,128}$/.test(data.id) ? data.id : null
}

export function watchDashboardBuild(
  current: string,
  ready: () => boolean,
  trySave: (target: string, stillIdle: () => boolean) => Promise<boolean>,
  reload = () => window.location.reload(),
) {
  const workers = navigator.serviceWorker
  const { target: lastTarget, at: lastAttempt } = history.state?.prHorizonQueue ?? {}
  const lifetime = new AbortController()
  const { signal } = lifetime
  let registration: ServiceWorkerRegistration | undefined
  let probe: AbortController | undefined
  let changed = false
  let lastAction = Date.now()
  let retry: ReturnType<typeof setTimeout> | undefined

  function idle() {
    return !signal.aborted && !document.hidden && navigator.onLine && Date.now() - lastAction >= IDLE_MS
      && !document.activeElement?.matches('input, textarea, select, [contenteditable], [role="combobox"]')
      && !document.querySelector('dialog[open], [role="dialog"], [role="alertdialog"], [aria-busy="true"], [aria-expanded="true"][role="combobox"]')
      && ready()
  }

  function defer() {
    clearTimeout(retry)
    retry = setTimeout(() => {
      if (signal.aborted || document.hidden || !navigator.onLine) return
      if (idle()) void check()
      else defer()
    }, IDLE_MS)
  }

  async function check() {
    if (probe || signal.aborted || document.hidden || !navigator.onLine || !current) return
    const request = new AbortController()
    probe = request
    const timeout = setTimeout(() => request.abort(), 10_000)
    clearTimeout(retry)
    try {
      // Workbox precaches the plain URL. A distinct query reads the server's build.
      const target = await buildId(MANIFEST + '?probe=1', request.signal)
      if (signal.aborted || !target || target === current) return
      if (lastTarget === target && Date.now() - lastAttempt < 300_000) return
      if (!idle()) return defer()
      if (workers && (registration || workers.controller)) {
        if (!workers.controller || await buildId(MANIFEST, request.signal) !== target) {
          if (!signal.aborted) void registration?.update().catch(() => {})
          // clientsClaim will notify us when the new precache controls this tab.
          return
        }
      }
      if (signal.aborted || document.hidden || !navigator.onLine) return
      if (!idle()) return defer()
      if (!await trySave(target, idle) || signal.aborted) return
      dispose()
      reload()
    } catch {
      // Keep using this queue through network errors and incomplete deploys.
    } finally {
      clearTimeout(timeout)
      probe = undefined
      if (changed) {
        changed = false
        void check()
      }
    }
  }

  function activity() { lastAction = Date.now() }
  for (const event of ['pointerdown', 'keydown', 'input', 'scroll', 'wheel', 'touchstart']) {
    window.addEventListener(event, activity, { capture: true, passive: true, signal })
  }
  window.addEventListener('online', check, { signal })
  document.addEventListener('visibilitychange', check, { signal })
  workers?.addEventListener('controllerchange', () => {
    if (probe) changed = true
    else void check()
  }, { signal })
  const interval = setInterval(check, 60_000)
  function dispose() {
    lifetime.abort()
    probe?.abort()
    clearInterval(interval)
    clearTimeout(retry)
  }

  async function start() {
    try {
      registration = await workers?.register('/sw.js', { updateViaCache: 'none' })
    } catch {
      // Registration can be unavailable even in a browser with service workers.
      registration = await workers?.getRegistration().catch(() => undefined)
    }
    await check()
  }
  void start()
  return { check, dispose }
}
