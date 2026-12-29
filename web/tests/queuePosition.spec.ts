import { afterEach, describe, expect, it, vi } from 'vitest'
import type { AuthStatusResponse } from '../app/types/api'
import { captureQueue, focusQueueRow, queueScope, restoreQueue, saveQueue, takeQueue } from '../app/utils/queuePosition'

const status = { demo_mode: false, login: 'example', selection_generation: 2 } as AuthStatusResponse
const position = { loaded: 100, hidden: ['ci'], row: 'PR_30', focusRow: null, offset: -11, scrollTop: 1931, y: 0 }

afterEach(() => {
  history.replaceState(null, '', '/')
  document.body.replaceChildren()
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
  vi.useRealTimers()
})

describe('queue resume after an update', () => {
  it('consumes only the current entry and keeps router state without copying search or account details', async () => {
    history.replaceState({ position: 7 }, '', '/?kind=issues&q=triage')
    const scope = await queueScope(status)
    saveQueue(position, scope, 'next')
    expect(JSON.stringify(history.state)).not.toMatch(/triage|example|kind=issues/)
    expect(takeQueue('next', scope)).toEqual(position)
    expect(history.state).toEqual({ position: 7 })
    expect(takeQueue('next', scope)).toBeNull()
  })

  it('allows an update without storing row metadata when Web Crypto is unavailable', async () => {
    vi.stubGlobal('crypto', {})
    const scope = await queueScope(status)
    expect(saveQueue(position, scope, 'next')).toBe(true)
    expect(history.state.prHorizonQueue.position).toBeNull()
    expect(takeQueue('next', scope)).toBeNull()
  })

  it('discards the position after an account, scope, filter or build change', async () => {
    const scope = await queueScope(status)
    for (const change of [{ login: 'other' }, { selection_generation: 3 }]) {
      saveQueue(position, scope, 'next')
      expect(takeQueue('next', await queueScope({ ...status, ...change }))).toBeNull()
    }
    saveQueue(position, scope, 'next')
    history.replaceState(history.state, '', '/?bucket=ci')
    expect(takeQueue('next', await queueScope(status))).toBeNull()
    saveQueue(position, scope, 'next')
    expect(takeQueue('other', scope)).toBeNull()
  })

  it('rejects expired or unbounded state and filters unknown column keys', () => {
    vi.useFakeTimers()
    saveQueue(position, 's', 'next')
    vi.advanceTimersByTime(65_000)
    expect(takeQueue('next', 's')).toBeNull()
    saveQueue({ ...position, loaded: -1 }, 's', 'next')
    expect(takeQueue('next', 's')).toBeNull()
    saveQueue({ ...position, hidden: ['repo_pr', 'ci', 'unknown'] }, 's', 'next')
    expect(takeQueue('next', 's')?.hidden).toEqual(['ci'])
    expect(saveQueue({ ...position, loaded: 5500 }, 's', 'next')).toBe(true)
    expect(takeQueue('next', 's')?.loaded).toBe(5000)
  })

  it('resumes keyboard navigation independently of the visible anchor without stealing focus', () => {
    const root = document.body.appendChild(document.createElement('main'))
    const first = root.appendChild(document.createElement('button'))
    first.dataset.rowId = 'PR_30'
    vi.spyOn(first, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, -11, 350, 64))
    const focused = root.appendChild(document.createElement('button'))
    focused.dataset.rowId = 'PR_31'
    focused.focus()
    const snapshot = captureQueue(root, 100, [])
    expect(snapshot.row).toBe('PR_30')
    expect(snapshot.focusRow).toBe('PR_31')
    focused.blur()
    const focus = vi.spyOn(focused, 'focus')
    focusQueueRow(root, snapshot)
    expect(focus).toHaveBeenCalledWith({ preventScroll: true })
    first.focus()
    focusQueueRow(root, snapshot)
    expect(document.activeElement).toBe(first)
  })

  it('skips virtual overscan behind the sticky header and anchors the same PR after insertion', () => {
    const box = document.createElement('div')
    box.className = 'wl-data-table__viewport'
    const table = box.appendChild(document.createElement('table'))
    const head = table.createTHead()
    const body = table.createTBody()
    Object.defineProperties(box, { clientHeight: { value: 500 }, scrollHeight: { value: 6426 } })
    box.scrollTop = position.scrollTop
    vi.spyOn(box, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 100, 800, 500))
    vi.spyOn(head, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 100, 800, 26))
    for (const index of [29, 30, 31]) {
      const row = body.insertRow()
      row.insertCell().appendChild(document.createElement('button')).dataset.rowId = 'PR_' + index
      vi.spyOn(row, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 115 + (index - 30) * 64, 800, 64))
    }
    const root = document.createElement('main')
    root.appendChild(box)
    const snapshot = captureQueue(root, 100, ['ci'])
    expect(snapshot).toEqual(position)
    const items = Array.from({ length: 100 }, (_, index) => ({ id: 'PR_' + (index - 1) }))
    restoreQueue(root, snapshot, items)
    expect(box.scrollTop).toBe(1931 + 64)
    restoreQueue(root, snapshot, [])
    expect(box.scrollTop).toBe(1931)
    restoreQueue(root, { ...snapshot, scrollTop: 8000 }, [])
    expect(box.scrollTop).toBe(5926)
  })

  it('restores a mobile card or issue at the old offset, falling back to page scroll if removed', () => {
    const root = document.createElement('main')
    const row = root.appendChild(document.createElement('button'))
    row.dataset.rowId = 'PR_30'
    vi.spyOn(row, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 410, 320, 100))
    const scroll = vi.spyOn(window, 'scrollTo').mockImplementation(() => {})
    restoreQueue(root, position, [])
    expect(scroll).toHaveBeenLastCalledWith({ top: 421, behavior: 'instant' })
    row.remove()
    restoreQueue(root, { ...position, y: 320 }, [])
    expect(scroll).toHaveBeenLastCalledWith({ top: 320, behavior: 'instant' })
  })
})
