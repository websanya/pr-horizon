// @vitest-environment happy-dom
import { flushPromises, mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import RepositoryPicker from '../app/components/RepositoryPicker.vue'
import ScopesDialog from '../app/components/ScopesDialog.vue'
import RepositoryOnboarding from '../app/components/RepositoryOnboarding.vue'
import type { AuthStatusResponse, ScopeItem } from '../app/types/api'

const api = vi.hoisted(() => ({ getScopes: vi.fn(), getSelectedScopeIds: vi.fn(), selectScopes: vi.fn(), updateScope: vi.fn() }))
vi.mock('../app/composables/usePrApi', () => ({
  usePrApi: () => api,
  errorStatus: (error: { statusCode?: number }) => error.statusCode ?? null,
}))
const scope = (repo_id: string, full_name: string, permission: ScopeItem['permission'], included = false): ScopeItem => ({
  repo_id, full_name, permission, included, owner: 'octo', name: full_name, visibility: 'private', is_archived: false, is_fork: false, reason: 'manual', manual_override: null, write_opt_in: false, open_pr_count: 0, checked_at: '2026-01-01T00:00:00Z',
})
const stubs = { WlButton: { template: '<button type="button"><slot /></button>' } }
const button = (wrapper: ReturnType<typeof render>, label: string) => wrapper.findAll('button').find((item) => item.text() === label)!
function render(initial = true, extra: Record<string, unknown> = {}) { return mount(RepositoryPicker, { props: { initial, generation: 7, ...extra }, global: { stubs } }) }

beforeEach(() => {
  api.getScopes.mockResolvedValue([scope('a', 'octo/alpha', 'admin', true), scope('b', 'octo/beta', 'unknown')])
  api.getSelectedScopeIds.mockResolvedValue(['a'])
  api.selectScopes.mockResolvedValue({ ok: true })
})
afterEach(() => vi.resetAllMocks())

describe('repository picker', () => {
  it('starts empty, filters by full name and excludes unknown permissions', async () => {
    const wrapper = render()
    await flushPromises()
    const boxes = wrapper.findAll('input[type="checkbox"]')
    expect((boxes[0]!.element as HTMLInputElement).checked).toBe(false)
    expect(boxes[1]!.attributes('disabled')).toBeDefined()
    expect(button(wrapper, 'Save selection').attributes('disabled')).toBeDefined()
    await wrapper.get('input[type="search"]').setValue('ALPHA')
    expect(wrapper.findAll('input[type="checkbox"]')).toHaveLength(1)
    await wrapper.get('input[type="checkbox"]').setValue(true)
    await button(wrapper, 'Save selection').trigger('click')
    await flushPromises()
    expect(api.selectScopes).toHaveBeenCalledWith({ generation: 7, mode: 'selected', repo_ids: ['a'] }, expect.any(AbortSignal))
    expect(wrapper.emitted('saved')).toHaveLength(1)
    wrapper.unmount()
  })

  it('supports automatic coverage with no discovered repositories', async () => {
    api.getScopes.mockResolvedValue([])
    const wrapper = render()
    await flushPromises()
    expect(button(wrapper, 'Refresh repositories').exists()).toBe(true)
    await button(wrapper, 'Refresh repositories').trigger('click')
    expect(wrapper.emitted('retry')).toHaveLength(1)
    expect(api.getScopes).toHaveBeenCalledTimes(1)
    await wrapper.get('input[value="automatic"]').setValue(true)
    expect(wrapper.text()).toContain('My PRs and My Issues can include other repositories')
    await button(wrapper, 'Use automatic coverage').trigger('click')
    await flushPromises()
    expect(api.selectScopes).toHaveBeenCalledWith({ generation: 7, mode: 'automatic', repo_ids: [] }, expect.any(AbortSignal))
    wrapper.unmount()
  })

  it('starts in the current mode and loads remembered IDs when entering the picker from automatic', async () => {
    const wrapper = render(false, { currentMode: 'automatic' })
    await flushPromises()
    expect(wrapper.find('input[value="automatic"]').exists()).toBe(false)
    expect(api.getSelectedScopeIds).toHaveBeenCalledTimes(1)
    expect((wrapper.findAll('input[type="checkbox"]')[0]!.element as HTMLInputElement).checked).toBe(true)
    expect(button(wrapper, 'Save selection').attributes('disabled')).toBeUndefined()
    wrapper.unmount()
  })

  it('offers automatic coverage from selected mode with a scope warning', async () => {
    const wrapper = render(false)
    await flushPromises()
    expect(wrapper.text()).toContain('My PRs and My Issues can include other repositories')
    expect(wrapper.text()).toContain('Hidden history, pins and snoozes stay saved')
    await wrapper.get('input[value="automatic"]').setValue(true)
    expect(wrapper.text()).toContain('Your previous automatic rules will be restored')
    expect(wrapper.text()).toContain('Your selection stays saved')
    await button(wrapper, 'Use automatic coverage').trigger('click')
    await flushPromises()
    expect(api.selectScopes).toHaveBeenCalledWith({ generation: 7, mode: 'automatic', repo_ids: [] }, expect.any(AbortSignal))
    expect(wrapper.emitted('saved')).toHaveLength(1)
    wrapper.unmount()
  })

  it('selects and clears visible repositories', async () => {
    api.getScopes.mockResolvedValue([scope('a', 'octo/alpha', 'admin', true), scope('b', 'octo/beta', 'read')])
    const wrapper = render(false)
    await flushPromises()
    await wrapper.get('input[type="search"]').setValue('beta')
    await button(wrapper, 'Select visible').trigger('click')
    expect(wrapper.text()).toContain('2 selected')
    await button(wrapper, 'Clear visible').trigger('click')
    expect(wrapper.text()).toContain('1 selected')
    wrapper.unmount()
  })

  it('retains the selection on conflict and permits retry', async () => {
    api.selectScopes.mockRejectedValueOnce({ statusCode: 409 }).mockResolvedValue({ ok: true })
    const wrapper = render(false)
    await flushPromises()
    await button(wrapper, 'Save selection').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('a sync was running')
    expect(wrapper.emitted('conflict')).toHaveLength(1)
    expect(api.getScopes).toHaveBeenCalledTimes(2)
    expect((wrapper.findAll('input[type="checkbox"]')[0]!.element as HTMLInputElement).checked).toBe(true)
    await button(wrapper, 'Save selection').trigger('click')
    await flushPromises()
    expect(api.selectScopes).toHaveBeenLastCalledWith({ generation: 7, mode: 'selected', repo_ids: ['a'] }, expect.any(AbortSignal))
    wrapper.unmount()
  })

  it('preserves previously selected unknown permissions but blocks new ones', async () => {
    api.getSelectedScopeIds.mockResolvedValue(['a', 'b'])
    api.getScopes.mockResolvedValue([
      scope('a', 'octo/alpha', 'admin', true),
      { ...scope('b', 'octo/beta', 'unknown'), manual_override: true },
      scope('c', 'octo/other', 'unknown'),
    ])
    const wrapper = render(false)
    await flushPromises()
    const boxes = wrapper.findAll('input[type="checkbox"]')
    expect((boxes[1]!.element as HTMLInputElement).checked).toBe(true)
    expect(boxes[2]!.attributes('disabled')).toBeDefined()
    expect(wrapper.text()).toContain('2 selected')
    await wrapper.get('input[type="search"]').setValue('alpha')
    expect(wrapper.text()).toContain('2 selected')
    await button(wrapper, 'Save selection').trigger('click')
    await flushPromises()
    expect(api.selectScopes).toHaveBeenCalledWith({ generation: 7, mode: 'selected', repo_ids: ['a', 'b'] }, expect.any(AbortSignal))
    wrapper.unmount()
  })

  it('keeps a selected repository missing from a refreshed list without a removal confirmation', async () => {
    api.getSelectedScopeIds.mockResolvedValue(['a', 'b'])
    api.getScopes.mockResolvedValueOnce([scope('a', 'octo/alpha', 'admin', true), scope('b', 'octo/beta', 'read', true)]).mockResolvedValue([scope('a', 'octo/alpha', 'admin', true)])
    const wrapper = render(false)
    await flushPromises()
    await button(wrapper, 'Refresh repositories').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('2 selected')
    expect(wrapper.text()).not.toContain('deletes its locally stored')
    await button(wrapper, 'Save selection').trigger('click')
    await flushPromises()
    expect(api.selectScopes).toHaveBeenCalledWith({ generation: 7, mode: 'selected', repo_ids: ['a', 'b'] }, expect.any(AbortSignal))
    wrapper.unmount()
  })

  it('loads lost IDs and drops them on explicit removal', async () => {
    api.getSelectedScopeIds.mockResolvedValue(['a', 'lost'])
    const wrapper = render(false)
    await flushPromises()
    expect(wrapper.text()).toContain('Unavailable repository lost')
    await button(wrapper, 'Remove').trigger('click')
    await button(wrapper, 'Save selection').trigger('click')
    await flushPromises()
    expect(api.selectScopes).toHaveBeenCalledWith({ generation: 7, mode: 'selected', repo_ids: ['a'] }, expect.any(AbortSignal))
    wrapper.unmount()
  })

  it('disables replacement if reading the saved IDs fails', async () => {
    api.getSelectedScopeIds.mockRejectedValueOnce(new Error('Unavailable'))
    const wrapper = render(false)
    await flushPromises()
    expect(button(wrapper, 'Save selection').attributes('disabled')).toBeDefined()
    wrapper.unmount()
  })

  it('saves an excluded repository without confirmation', async () => {
    api.getSelectedScopeIds.mockResolvedValue(['a', 'b'])
    api.getScopes.mockResolvedValue([scope('a', 'octo/alpha', 'admin', true), scope('b', 'octo/beta', 'read', true)])
    const wrapper = render(false)
    await flushPromises()
    await wrapper.findAll('input[type="checkbox"]')[1]!.setValue(false)
    await button(wrapper, 'Save selection').trigger('click')
    await flushPromises()
    expect(api.selectScopes).toHaveBeenCalledWith({ generation: 7, mode: 'selected', repo_ids: ['a'] }, expect.any(AbortSignal))
    wrapper.unmount()
  })

  it('offers to refresh an invalid selection after a 400 response', async () => {
    api.selectScopes.mockRejectedValueOnce({ statusCode: 400 })
    const wrapper = render(false)
    await flushPromises()
    await button(wrapper, 'Save selection').trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('selection is no longer valid')
    expect(button(wrapper, 'Refresh list').exists()).toBe(true)
    wrapper.unmount()
  })

  it('does not carry a selection into a different connection generation', async () => {
    api.selectScopes.mockRejectedValueOnce({ statusCode: 409 })
    const wrapper = render()
    await flushPromises()
    await wrapper.findAll('input[type="checkbox"]')[0]!.setValue(true)
    await button(wrapper, 'Save selection').trigger('click')
    await flushPromises()
    await wrapper.setProps({ generation: 8 })
    expect(button(wrapper, 'Save selection').attributes('disabled')).toBeDefined()
    expect(wrapper.text()).toContain('connection or selection changed')
    await wrapper.findAll('button').find((item) => item.text() === 'Refresh list')!.trigger('click')
    await flushPromises()
    expect((wrapper.findAll('input[type="checkbox"]')[0]!.element as HTMLInputElement).checked).toBe(false)
    expect(button(wrapper, 'Save selection').attributes('disabled')).toBeDefined()
    wrapper.unmount()
  })

  it('shows legacy controls with a Choose repositories entry in automatic mode', async () => {
    const wrapper = mount(ScopesDialog, { props: { visible: true, generation: 7 }, global: { stubs: { ...stubs, WlDialog: { template: '<div><slot /></div>' } } } })
    await flushPromises()
    expect(wrapper.text()).toContain('octo/alpha')
    await wrapper.findAll('button').find((item) => item.text() === 'Choose repositories')!.trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('Save selection')
    wrapper.unmount()
  })

  it('uses the picker for selected scopes without calling the legacy update', async () => {
    const wrapper = mount(ScopesDialog, { props: { visible: true, selectedMode: true, generation: 7 }, global: { stubs: { ...stubs, WlDialog: { template: '<div><slot /></div>' } } } })
    await flushPromises()
    await wrapper.findAll('button').find((item) => item.text() === 'Save selection')!.trigger('click')
    await flushPromises()
    expect(api.selectScopes).toHaveBeenCalledTimes(1)
    expect(api.updateScope).not.toHaveBeenCalled()
    expect(wrapper.emitted('changed')).toHaveLength(1)
    wrapper.unmount()
  })

  it('keeps discovery errors and disconnect confirmation available before selection', async () => {
    const status = { local_auth_required: true, sync_error: 'Discovery failed', selection_generation: 7 } as AuthStatusResponse
    const wrapper = mount(RepositoryOnboarding, { props: { status, syncing: false, busy: false, error: null, statusError: null }, global: { stubs } })
    await flushPromises()
    expect(api.getScopes).toHaveBeenCalledTimes(1)
    expect(wrapper.text()).toContain('Discovery failed')
    expect(wrapper.text()).toContain('automatic coverage, which may also be incomplete')
    await wrapper.findAll('button').find((item) => item.text() === 'Retry discovery')!.trigger('click')
    expect(wrapper.emitted('retry')).toHaveLength(1)
    await wrapper.findAll('button').find((item) => item.text() === 'Disconnect GitHub')!.trigger('click')
    expect(wrapper.emitted('disconnect')).toBeUndefined()
    await wrapper.findAll('button').find((item) => item.text() === 'Confirm disconnect')!.trigger('click')
    expect(wrapper.emitted('disconnect')).toHaveLength(1)
    wrapper.unmount()
  })

  it('retains a partial selection and reloads repositories after discovery retry', async () => {
    const status = { local_auth_required: true, sync_error: 'SSO access incomplete', selection_generation: 7 } as AuthStatusResponse
    const wrapper = mount(RepositoryOnboarding, { props: { status, syncing: false, busy: false, error: null, statusError: null }, global: { stubs } })
    await flushPromises()
    await wrapper.findAll('input[type="checkbox"]')[0]!.setValue(true)
    await wrapper.findAll('button').find((item) => item.text() === 'Refresh repositories')!.trigger('click')
    expect(wrapper.emitted('retry')).toHaveLength(1)
    await wrapper.setProps({ syncing: true })
    api.getScopes.mockResolvedValue([scope('a', 'octo/alpha', 'admin'), scope('c', 'octo/gamma', 'read')])
    await wrapper.setProps({ syncing: false, status: { ...status, sync_error: null } })
    await flushPromises()
    expect(api.getScopes).toHaveBeenCalledTimes(2)
    expect(wrapper.text()).toContain('octo/gamma')
    expect((wrapper.findAll('input[type="checkbox"]')[0]!.element as HTMLInputElement).checked).toBe(true)
    wrapper.unmount()
  })
})
