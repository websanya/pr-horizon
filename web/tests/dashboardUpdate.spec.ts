import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { watchDashboardBuild } from '../app/utils/dashboardUpdate'

const reload = vi.fn()
const save = vi.fn(async (_: string) => true)
const update = vi.fn(async () => {})
const register = vi.fn(async () => ({ update }))
let watcher: ReturnType<typeof watchDashboardBuild>
let workers: EventTarget & { controller: object | null }
let server: string
let cache: string
let ready: boolean
const request = vi.fn(async (url: string, _options: RequestInit) => ({
  ok: true, json: async () => ({ id: url.endsWith('?probe=1') ? server : cache }),
}))

function start(withWorker = true) {
  workers = Object.assign(new EventTarget(), { controller: {}, register })
  vi.stubGlobal('navigator', { onLine: true, serviceWorker: withWorker ? workers : undefined })
  watcher = watchDashboardBuild('a', () => ready, save, reload)
  return vi.advanceTimersByTimeAsync(0)
}

beforeEach(() => {
  vi.useFakeTimers()
  vi.clearAllMocks()
  vi.stubGlobal('fetch', request)
  server = cache = 'a'
  ready = true
})
afterEach(() => {
  watcher.dispose()
  document.body.replaceChildren()
  history.replaceState(null, '')
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
  vi.useRealTimers()
})

describe('dashboard builds', () => {
  it('ignores a first install and checks a visible tab once a minute', async () => {
    await start()
    expect(register).toHaveBeenCalledWith('/sw.js', { updateViaCache: 'none' })
    workers.dispatchEvent(new Event('controllerchange'))
    await vi.advanceTimersByTimeAsync(60_000)
    expect(request).toHaveBeenCalledTimes(3)
    expect(update).not.toHaveBeenCalled()
    expect(reload).not.toHaveBeenCalled()
  })

  it('waits for the worker serving the target, then saves once before reloading', async () => {
    await start()
    server = 'b'
    await vi.advanceTimersByTimeAsync(2000)
    await Promise.all([watcher.check(), watcher.check()])
    expect(update).toHaveBeenCalledTimes(1)
    expect(reload).not.toHaveBeenCalled()
    cache = 'b'
    workers.dispatchEvent(new Event('controllerchange'))
    await vi.advanceTimersByTimeAsync(60_000)
    expect(save).toHaveBeenCalledWith('b', expect.any(Function))
    expect(save).toHaveBeenCalledBefore(reload)
    expect(reload).toHaveBeenCalledTimes(1)
  })

  it('defers a ready build during edits, dialog interaction, writes and scrolling', async () => {
    server = cache = 'b'
    const input = document.body.appendChild(document.createElement('input'))
    input.focus()
    await start()
    await vi.advanceTimersByTimeAsync(4000)
    expect(save).not.toHaveBeenCalled()
    input.remove()
    const dialog = document.body.appendChild(document.createElement('div'))
    dialog.setAttribute('role', 'dialog')
    await vi.advanceTimersByTimeAsync(2000)
    dialog.remove()
    ready = false
    await vi.advanceTimersByTimeAsync(2000)
    ready = true
    await vi.advanceTimersByTimeAsync(1000)
    window.dispatchEvent(new Event('scroll'))
    await vi.advanceTimersByTimeAsync(1000)
    expect(save).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(2000)
    expect(reload).toHaveBeenCalledTimes(1)
  })

  it('checks again after a rollback while waiting and never reloads a stale target', async () => {
    server = cache = 'b'
    await start()
    server = 'a'
    await vi.advanceTimersByTimeAsync(4000)
    expect(reload).not.toHaveBeenCalled()
  })

  it('works without a worker and rechecks after network recovery', async () => {
    await start(false)
    server = 'b'
    Object.assign(navigator, { onLine: false })
    await vi.advanceTimersByTimeAsync(60_000)
    expect(request).toHaveBeenCalledTimes(1)
    Object.assign(navigator, { onLine: true })
    request.mockRejectedValueOnce(new Error('deploy in progress'))
    window.dispatchEvent(new Event('online'))
    await vi.advanceTimersByTimeAsync(0)
    expect(reload).not.toHaveBeenCalled()
    await watcher.check()
    expect(reload).toHaveBeenCalledTimes(1)
  })

  it('aborts a hung same-origin probe and recovers on the next signal', async () => {
    await start()
    await vi.advanceTimersByTimeAsync(2000)
    expect(request).toHaveBeenCalledWith('/_nuxt/builds/latest.json?probe=1',
      expect.objectContaining({ credentials: 'same-origin', redirect: 'error', cache: 'no-store' }))
    request.mockImplementationOnce((_url, options) => new Promise((_resolve, reject) => {
      options.signal!.addEventListener('abort', () => reject(new Error('timeout')))
    }))
    server = cache = 'b'
    const hung = watcher.check()
    await vi.advanceTimersByTimeAsync(10_000)
    await hung
    expect(reload).not.toHaveBeenCalled()
    await watcher.check()
    expect(reload).toHaveBeenCalledOnce()
  })

  it('avoids a loop when the previous navigation returned the old HTML', async () => {
    history.replaceState({ prHorizonQueue: { target: 'b', at: Date.now() } }, '')
    server = cache = 'b'
    await start()
    await vi.advanceTimersByTimeAsync(60_000)
    expect(reload).not.toHaveBeenCalled()
  })

  it('keeps the active page on save failure and removes timers and listeners on disposal', async () => {
    server = cache = 'b'
    save.mockResolvedValueOnce(false)
    await start()
    await vi.advanceTimersByTimeAsync(2000)
    expect(save).toHaveBeenCalledOnce()
    watcher.dispose()
    window.dispatchEvent(new Event('online'))
    workers.dispatchEvent(new Event('controllerchange'))
    await vi.advanceTimersByTimeAsync(60_000)
    expect(save).toHaveBeenCalledOnce()
    expect(reload).not.toHaveBeenCalled()
  })
})
