// @vitest-environment happy-dom
import { enableAutoUnmount, flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import IssuesPanel from '../app/components/IssuesPanel.vue'

enableAutoUnmount(afterEach)

const { api } = vi.hoisted(() => ({ api: { listIssues: vi.fn() } }))
vi.mock('../app/composables/usePrApi', () => ({ usePrApi: () => api }))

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
