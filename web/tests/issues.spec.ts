// @vitest-environment happy-dom
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import IssuesPanel from '../app/components/IssuesPanel.vue'

enableAutoUnmount(afterEach)

const { api } = vi.hoisted(() => ({ api: { listIssues: vi.fn() } }))
vi.mock('../app/composables/usePrApi', async (importOriginal) => ({
  ...await importOriginal<typeof import('../app/composables/usePrApi')>(),
  usePrApi: () => api,
}))

const issue = (id: string) => ({
  id, number: 1, title: id, state: 'open' as const, labels: [], assignees: [],
  updated_at: '2026-01-01T00:00:00.000Z', comments_count: 1,
  repo_full_name: 'acme/app', unread: true,
})
const page = (over: Record<string, unknown> = {}) => ({
  items: [issue('i-1')], counts: { open: 1 }, total: 2, next_cursor: 50 as number | null,
  maintainer_open: 2, mine_open: 1, repos: [], labels: [], complete: true, ...over,
})

const mountPanel = (props: Record<string, unknown> = {}) =>
  mount(IssuesPanel, {
    props: {
      view: 'maintainer', revision: 0, analyticsOpen: false, blocked: false,
      issueId: null, ...props,
    },
    global: { stubs: { IssueDrawer: true, WlButton: true } },
  })

describe('IssuesPanel', () => {
  beforeEach(() => { api.listIssues.mockReset() })

  it('loads immediately on mount and aborts previous request', async () => {
    api.listIssues.mockResolvedValue(page())
    mountPanel()
    await flushPromises()
    expect(api.listIssues).toHaveBeenCalledTimes(1)
    const [opts, signal] = api.listIssues.mock.calls[0]!
    expect(opts).toMatchObject({ view: 'maintainer' })
    expect(signal).toBeInstanceOf(AbortSignal)
  })

  it('emits select with the issue id when a row is clicked', async () => {
    api.listIssues.mockResolvedValue(page({ items: [issue('i-7'), issue('i-8')] }))
    const w = mountPanel()
    await flushPromises()
    const rows = w.findAll('.row')
    expect(rows).toHaveLength(2)
    await rows[1]!.trigger('click')
    expect(w.emitted('select')?.[0]).toEqual(['i-8'])
  })

  it('loads the next page from button.more with cursor + signal', async () => {
    api.listIssues
      .mockResolvedValueOnce(page())
      .mockResolvedValueOnce(page({ items: [issue('i-2')], next_cursor: null, complete: true }))
    const w = mountPanel()
    await flushPromises()
    await w.find('button.more').trigger('click')
    await flushPromises()
    expect(api.listIssues).toHaveBeenLastCalledWith(
      expect.objectContaining({ cursor: 50 }),
      expect.any(AbortSignal),
    )
    expect(w.findAll('.row')).toHaveLength(2)
  })

  it('discards a stale response after the view changes', async () => {
    const deferred: Array<{ resolve: (v: unknown) => void }> = []
    api.listIssues.mockImplementation(
      () => new Promise((resolve) => deferred.push({ resolve })),
    )
    const w = mountPanel()
    await flushPromises()                                  // maintainer load (#0)
    await w.setProps({ view: 'mine' })
    await flushPromises()                                  // mine load (#1)
    deferred[1]!.resolve(page({ items: [issue('mine-1')], mine_open: 1 }))
    await flushPromises()
    expect(w.text()).toContain('mine-1')
    deferred[0]!.resolve(page({ items: [issue('stale-1')] })) // late maintainer page
    await flushPromises()
    expect(w.text()).not.toContain('stale-1')
    expect(w.findAll('.row')).toHaveLength(1)
  })
})

describe('IssuesPanel keyboard and refresh', () => {
  beforeEach(() => { api.listIssues.mockReset() })

  it('labels people and moves focus between rows, then restores it after closing', async () => {
    api.listIssues.mockResolvedValue(page({ items: [
      { ...issue('i-1'), author: 'alice', assignees: ['averylongassignee'] }, issue('i-2'),
    ], next_cursor: null }))
    const w = mount(IssuesPanel, {
      attachTo: document.body,
      props: { view: 'maintainer', revision: 0, analyticsOpen: false, blocked: false, issueId: null },
      global: { stubs: { IssueDrawer: true, WlButton: true } },
    })
    await flushPromises()
    expect(w.text()).toContain('Opened by alice')
    expect(w.text()).toContain('Assigned to averylongassignee')
    const rows = w.findAll<HTMLButtonElement>('.row')
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'j', bubbles: true }))
    await flushPromises()
    expect(document.activeElement).toBe(rows[0]!.element)
    rows[0]!.element.dispatchEvent(new KeyboardEvent('keydown', { key: 'j', bubbles: true }))
    await flushPromises()
    expect(document.activeElement).toBe(rows[1]!.element)
    rows[1]!.element.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    expect(w.emitted('select')?.at(-1)).toEqual(['i-2'])
    await w.setProps({ issueId: 'i-2' })
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    expect(w.emitted('select')?.at(-1)).toEqual([null])
    await w.setProps({ issueId: null })
    await flushPromises()
    expect(document.activeElement).toBe(rows[1]!.element)
  })

  it('ignores typing and blocked dialogs', async () => {
    api.listIssues.mockResolvedValue(page())
    const w = mountPanel()
    await flushPromises()
    const input = w.get('input[type="search"]')
    await input.trigger('keydown', { key: 'j' })
    expect(w.find('.row').classes()).not.toContain('active')
    const dialog = document.createElement('div')
    dialog.setAttribute('role', 'dialog')
    document.body.appendChild(dialog)
    dialog.dispatchEvent(new KeyboardEvent('keydown', { key: 'j', bubbles: true }))
    expect(w.find('.row').classes()).not.toContain('active')
    dialog.remove()
    await w.setProps({ blocked: true })
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'j' }))
    expect(w.find('.row').classes()).not.toContain('active')
  })

  it('restores loaded pages and active issue when the same query refreshes', async () => {
    api.listIssues
      .mockResolvedValueOnce(page())
      .mockResolvedValueOnce(page({ items: [issue('i-2')], next_cursor: null }))
      .mockResolvedValueOnce(page({ items: [issue('new'), issue('i-1')] }))
      .mockResolvedValueOnce(page({ items: [issue('i-2')], next_cursor: null }))
    const w = mountPanel()
    await flushPromises()
    await w.get('button.more').trigger('click')
    await flushPromises()
    await w.findAll('.row')[1]!.trigger('focus')
    await w.setProps({ revision: 1 })
    await flushPromises()
    expect(api.listIssues).toHaveBeenLastCalledWith(expect.objectContaining({ cursor: 50 }), expect.any(AbortSignal))
    expect(w.findAll('.row')).toHaveLength(3)
    expect(w.findAll('.row')[2]!.classes()).toContain('active')
  })

  it('clears private rows on refresh failure and discards an aborted refresh', async () => {
    let resolveRefresh!: (value: unknown) => void
    api.listIssues.mockResolvedValueOnce(page({ items: [issue('private')] }))
      .mockImplementationOnce(() => new Promise(resolve => { resolveRefresh = resolve }))
      .mockResolvedValueOnce(page({ items: [issue('mine')], next_cursor: null }))
      .mockRejectedValueOnce({ status: 403 })
    const w = mountPanel()
    await flushPromises()
    await w.setProps({ revision: 1 })
    expect(w.text()).not.toContain('private')
    const refreshSignal = api.listIssues.mock.calls[1]![1] as AbortSignal
    await w.setProps({ view: 'mine' })
    await flushPromises()
    expect(refreshSignal.aborted).toBe(true)
    resolveRefresh(page({ items: [issue('stale private')] }))
    await flushPromises()
    expect(w.text()).toContain('mine')
    expect(w.text()).not.toContain('private')
    await w.setProps({ revision: 2 })
    await flushPromises()
    expect(w.text()).not.toContain('mine')
    expect(w.text()).toContain('Could not load issues')
  })
})

describe('IssuesPanel deep link and refresh', () => {
  beforeEach(() => { api.listIssues.mockReset() })

  it('keeps an initial deep-linked issue selected until filters really change', async () => {
    api.listIssues.mockResolvedValue(page({ items: [issue('i-1'), issue('i-9')] }))
    const w = mountPanel({ issueId: 'i-9' })
    await flushPromises()
    expect(w.emitted('select')).toBeUndefined()
    expect(w.findAll('.row')[1]!.classes()).toContain('active')
    await w.setProps({ view: 'mine' })
    await flushPromises()
    expect(w.emitted('select')?.at(-1)).toEqual([null])
  })

  it('restores focus and viewport spot on same-query refresh, without stealing it', async () => {
    api.listIssues.mockResolvedValue(page({ items: [issue('i-1'), issue('i-2')], next_cursor: null }))
    const w = mount(IssuesPanel, {
      attachTo: document.body,
      props: { view: 'maintainer', revision: 0, analyticsOpen: false, blocked: false, issueId: null },
      global: { stubs: { IssueDrawer: true, WlButton: true } },
    })
    await flushPromises()
    w.findAll<HTMLButtonElement>('.row')[1]!.element.focus()
    await flushPromises()
    await w.setProps({ revision: 1 })
    await flushPromises()
    expect(document.activeElement).toBe(w.findAll('.row')[1]!.element)

    w.get<HTMLInputElement>('input[type="search"]').element.focus()
    await w.setProps({ revision: 2 })
    await flushPromises()
    expect(document.activeElement).toBe(w.get('input[type="search"]').element)
    expect(w.findAll('.row')[1]!.classes()).toContain('active')
  })

  it('preserves scroll behind an open dialog on reconnect without moving focus', async () => {
    api.listIssues.mockResolvedValue(page({ next_cursor: null }))
    const w = mountPanel({ blocked: true })
    await flushPromises()
    const input = document.body.appendChild(document.createElement('input'))
    input.focus()
    const move = vi.spyOn(window, 'scrollBy').mockImplementation(() => {})
    try {
      vi.spyOn(w.get<HTMLButtonElement>('.row').element, 'getBoundingClientRect')
        .mockReturnValue(new DOMRect(0, -18, 300, 64))
      await w.setProps({ revision: 1 })
      await flushPromises()
      expect(move).toHaveBeenCalledWith(0, 18)
      expect(document.activeElement).toBe(input)
    } finally {
      move.mockRestore()
      input.remove()
    }
  })

  it('restores issue pages from fresh cursors and keeps paginating', async () => {
    api.listIssues
      .mockResolvedValueOnce(page())
      .mockResolvedValueOnce(page({ items: [issue('i-2')], next_cursor: 100 }))
      .mockResolvedValueOnce(page({ items: [issue('i-3')], next_cursor: null }))
    const w = mountPanel({ restoreCount: 52 })
    await flushPromises()
    expect(w.findAll('.row')).toHaveLength(2)
    await w.get('button.more').trigger('click')
    await flushPromises()
    expect(api.listIssues).toHaveBeenLastCalledWith(expect.objectContaining({ cursor: 100 }), expect.any(AbortSignal))
    expect(w.findAll('.row')).toHaveLength(3)
  })

  it('keeps rows and cursor on transient load-more failure, then retries the same page', async () => {
    api.listIssues
      .mockResolvedValueOnce(page())
      .mockRejectedValueOnce({ status: 502 })
      .mockResolvedValueOnce(page({ items: [issue('i-2')], next_cursor: null }))
    const w = mountPanel()
    await flushPromises()
    await w.get('button.more').trigger('click')
    await flushPromises()
    expect(w.text()).toContain('Could not load more issues')
    expect(w.findAll('.row')).toHaveLength(1)
    await w.get('.alert button').trigger('click')
    await flushPromises()
    expect(api.listIssues).toHaveBeenLastCalledWith(
      expect.objectContaining({ cursor: 50 }), expect.any(AbortSignal))
    expect(w.findAll('.row')).toHaveLength(2)
    expect(w.find('.alert').exists()).toBe(false)
  })

  it('clears rows when load-more hits a permission error', async () => {
    api.listIssues
      .mockResolvedValueOnce(page())
      .mockRejectedValueOnce({ status: 403 })
    const w = mountPanel()
    await flushPromises()
    await w.get('button.more').trigger('click')
    await flushPromises()
    expect(w.findAll('.row')).toHaveLength(0)
    expect(w.text()).toContain('Could not load issues')
  })
})
