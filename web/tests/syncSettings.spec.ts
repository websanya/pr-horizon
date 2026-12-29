// @vitest-environment happy-dom
import { flushPromises, mount } from '@vue/test-utils'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import SyncSettingsPanel from '../app/components/SyncSettingsPanel.vue'
import { setCsrfToken, usePrApi } from '../app/composables/usePrApi'

const settings = {
  mode: 'automatic', interval_seconds: 61, effective_interval_seconds: 120,
  next_sync_at: '2026-01-01T10:00:00Z', prs_at: null, issues_at: null,
  history_at: null, last_cost: 0, history_cost: null, included_history: false,
}
const button = { template: '<button type="button" :disabled="disabled"><slot /></button>', props: ['disabled', 'loading'] }

describe('sync settings', () => {
  let fetchMock: ReturnType<typeof vi.fn>
  beforeEach(() => {
    fetchMock = vi.fn().mockResolvedValue(settings)
    vi.stubGlobal('$fetch', fetchMock)
    setCsrfToken('csrf')
  })

  it('sends settings with CSRF protection', async () => {
    await usePrApi().saveSyncSettings({ mode: 'fixed', interval_seconds: 61 })
    expect(fetchMock).toHaveBeenCalledWith('/api/v1/sync/settings', expect.objectContaining({ method: 'PATCH', headers: { 'X-CSRF-Token': 'csrf' }, body: { mode: 'fixed', interval_seconds: 61 } }))
  })

  it('shows diagnostics and preserves seconds when saving', async () => {
    const wrapper = mount(SyncSettingsPanel, { props: { syncing: false }, global: { components: { WlButton: button } } })
    await flushPromises()
    expect(wrapper.text()).toContain('Effective interval: 2 min')
    expect(wrapper.text()).toContain('0 points')
    expect(wrapper.text()).toContain('unknown')
    await wrapper.get('input[value="fixed"]').setValue()
    await wrapper.findAll('button').find(b => b.text().includes('Save'))!.trigger('click')
    await flushPromises()
    expect(fetchMock).toHaveBeenLastCalledWith('/api/v1/sync/settings', expect.objectContaining({ body: { mode: 'fixed', interval_seconds: 61 } }))
  })

  it('refreshes after a sync without discarding edits', async () => {
    const wrapper = mount(SyncSettingsPanel, { props: { syncing: false }, global: { components: { WlButton: button } } })
    await flushPromises()
    await wrapper.get('input[value="fixed"]').setValue()
    await wrapper.setProps({ syncing: true })
    await wrapper.setProps({ syncing: false })
    await flushPromises()
    expect(fetchMock).toHaveBeenCalledTimes(2)
    expect((wrapper.get('input[value="fixed"]').element as HTMLInputElement).checked).toBe(true)
  })
  it('rejects invalid intervals without sending a patch', async () => {
    const wrapper = mount(SyncSettingsPanel, { props: { syncing: false }, global: { components: { WlButton: button } } })
    await flushPromises()
    await wrapper.get('#sync-minutes').setValue('0')
    await wrapper.get('#sync-seconds').setValue('0')
    await wrapper.findAll('button').find(b => b.text().includes('Save'))!.trigger('click')
    expect(fetchMock).toHaveBeenCalledTimes(1)
    expect(wrapper.text()).toContain('between 60 and 86400 seconds')
  })

  it('reports a failed save without discarding changes', async () => {
    const wrapper = mount(SyncSettingsPanel, { props: { syncing: false }, global: { components: { WlButton: button } } })
    await flushPromises()
    fetchMock.mockRejectedValueOnce(new Error('offline'))
    await wrapper.get('input[value="fixed"]').setValue()
    await wrapper.findAll('button').find(b => b.text().includes('Save'))!.trigger('click')
    await flushPromises()
    expect(wrapper.get('[role="alert"]').text()).toContain('Could not save')
    expect((wrapper.get('input[value="fixed"]').element as HTMLInputElement).checked).toBe(true)
  })

  it('keeps fields editable and preserves changes during a background refresh', async () => {
    let complete!: (value: typeof settings) => void
    const pending = new Promise<typeof settings>(resolve => { complete = resolve })
    fetchMock.mockResolvedValueOnce(settings).mockReturnValueOnce(pending)
    const wrapper = mount(SyncSettingsPanel, { props: { syncing: false }, global: { components: { WlButton: button } } })
    await flushPromises()
    await wrapper.setProps({ syncing: true })
    await wrapper.setProps({ syncing: false })
    expect(wrapper.get('#sync-minutes').attributes('disabled')).toBeUndefined()
    await wrapper.get('#sync-minutes').setValue('5')
    complete({ ...settings, last_cost: 42 })
    await flushPromises()
    expect((wrapper.get('#sync-minutes').element as HTMLInputElement).value).toBe('5')
    expect(wrapper.text()).toContain('42 points')
  })

  it('lets a save supersede an in-flight refresh', async () => {
    let complete!: (value: typeof settings) => void
    const pending = new Promise<typeof settings>(resolve => { complete = resolve })
    fetchMock.mockResolvedValueOnce(settings).mockReturnValueOnce(pending).mockResolvedValueOnce({ ...settings, interval_seconds: 300 })
    const wrapper = mount(SyncSettingsPanel, { props: { syncing: false }, global: { components: { WlButton: button } } })
    await flushPromises()
    await wrapper.setProps({ syncing: true })
    await wrapper.setProps({ syncing: false })
    await wrapper.get('#sync-minutes').setValue('5')
    await wrapper.get('#sync-seconds').setValue('0')
    await wrapper.findAll('button').find(b => b.text().includes('Save'))!.trigger('click')
    await flushPromises()
    complete(settings)
    await flushPromises()
    expect((wrapper.get('#sync-minutes').element as HTMLInputElement).value).toBe('5')
    expect(fetchMock).toHaveBeenLastCalledWith('/api/v1/sync/settings', expect.objectContaining({ method: 'PATCH' }))
  })

  it('distinguishes the minimum from a fixed interval and shows the total cost once', async () => {
    fetchMock.mockResolvedValue({ ...settings, last_cost: 3, history_cost: 5 })
    const wrapper = mount(SyncSettingsPanel, { props: { syncing: false }, global: { components: { WlButton: button } } })
    await flushPromises()
    expect(wrapper.get('.interval').attributes('aria-label')).toBe('Minimum interval')
    expect(wrapper.get('.overview').text()).toContain('3 points')
    expect(wrapper.get('.overview').text()).not.toContain('8 points')
    expect(wrapper.get('details').attributes('open')).toBeUndefined()
    await wrapper.get('input[value="fixed"]').setValue()
    expect(wrapper.get('.interval').attributes('aria-label')).toBe('Fixed interval')
  })

  it('omits unavailable GitHub diagnostics in demo while keeping settings editable', async () => {
    const wrapper = mount(SyncSettingsPanel, { props: { syncing: false, demo: true }, global: { components: { WlButton: button } } })
    await flushPromises()
    expect(wrapper.text()).not.toContain('unknown')
    expect(wrapper.find('details').exists()).toBe(false)
    await wrapper.get('input[value="fixed"]').setValue()
    await wrapper.findAll('button').find(b => b.text().includes('Save'))!.trigger('click')
    await flushPromises()
    expect(fetchMock).toHaveBeenLastCalledWith('/api/v1/sync/settings', expect.objectContaining({ method: 'PATCH' }))
  })

})
