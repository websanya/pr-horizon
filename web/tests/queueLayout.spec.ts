// @vitest-environment happy-dom
import { enableAutoUnmount, mount } from '@vue/test-utils'
import { afterEach, describe, expect, it } from 'vitest'
import { defineComponent } from 'vue'
import AppHeader from '../app/components/AppHeader.vue'
import PrCardListMobile from '../app/components/PrCardListMobile.vue'
import { reviewMeta, blockerMeta } from '../app/composables/useFormat'
import type { PrListItem } from '../app/types/api'

enableAutoUnmount(afterEach)

it('reviewMeta maps PR review states to distinct tones', () => {
  expect(reviewMeta({ changes_requested: 2, approvals: 0 })).toEqual(blockerMeta('changes_requested'))
  expect(reviewMeta({ changes_requested: 0, approvals: 3 })).toEqual({
    label: '3 approved', icon: 'lucide:circle-check', tone: 'success',
  })
  expect(reviewMeta({ changes_requested: 0, approvals: 0 })).toEqual({
    label: 'No decision', icon: 'lucide:eye', tone: 'neutral',
  })
})

describe('AppHeader', () => {
  function render(overrides: Record<string, unknown> = {}) {
    return mount(AppHeader, {
      props: {
        kind: 'pulls', view: 'maintainer', counts: {}, me: null,
        syncing: false, analyticsOpen: false, dark: false, ...overrides,
      },
      global: {
        components: {
          WlPill: defineComponent({ template: '<span><slot /></span>' }),
          WlButton: defineComponent({ template: '<button type="button"><slot /></button>' }),
          WlKbd: defineComponent({ props: { keys: Array }, template: '<kbd />' }),
        },
      },
    })
  }

  it('keeps stale dates and partial coverage visible', () => {
    const date = new Date(2021, 0, 1, 9)
    const header = render({ me: { last_sync_at: date.toISOString(), coverage_complete: false } })
    expect(header.get('time').text()).toBe(date.toLocaleDateString())
    expect(header.text()).toContain('Partial coverage')
  })

  it('exposes the current work type as a pressed button', () => {
    const wrapper = render()
    const kindNav = wrapper.get('.tabs-kind')
    const buttons = kindNav.findAll('button')
    expect(buttons).toHaveLength(3)
    expect(buttons[0]!.attributes('aria-pressed')).toBe('false')
    expect(buttons[1]!.attributes('aria-pressed')).toBe('true')
    expect(buttons[2]!.attributes('aria-pressed')).toBe('false')

    const bottomNav = wrapper.get('.bottom-nav')
    const navButtons = bottomNav.findAll('button')
    expect(navButtons).toHaveLength(3)
    expect(navButtons.map((button) => button.text())).toEqual(['Inbox', 'Pull requests', 'Issues'])
    expect(navButtons.map((button) => button.attributes('aria-pressed'))).toEqual(['false', 'true', 'false'])
  })

  it('emits update:kind and update:view on click', async () => {
    const wrapper = render()
    await wrapper.get('.tabs-kind button:last-child').trigger('click')
    expect(wrapper.emitted('update:kind')).toEqual([['issues']])
    await wrapper.get('.tabs-role button:last-child').trigger('click')
    expect(wrapper.emitted('update:view')).toEqual([['mine']])
  })
})

describe('PrCardListMobile', () => {
  function makeItem(overrides: Record<string, unknown> = {}) {
    return {
      id: 'pr-1', repo_full_name: 'a/b', number: 42, title: 'Fix the thing',
      author_login: 'octocat', author_is_bot: false, unread: false, is_draft: false,
      pinned: false, roles: ['mine'], changes_requested: 0, approvals: 1,
      check_state: 'success', artifact_freshness: 'current',
      triage: { primary_blocker: 'unknown', action_label: 'Merge' },
      ...overrides,
    }
  }

  function render(items: Record<string, unknown>[] = [], cursorId: string | null = null, attach = false) {
    return mount(PrCardListMobile, {
      attachTo: attach ? document.body : undefined,
      props: { items: items as unknown as PrListItem[], cursorId },
      global: { stubs: { StatusChip: true } },
    })
  }

  it('renders as a page-flow list, not a virtual list', () => {
    const wrapper = render([makeItem()])
    expect(wrapper.find('ul.list').exists()).toBe(true)
    expect(wrapper.findAll('button.row')).toHaveLength(1)
  })

  it('shows empty state when no items', () => {
    const wrapper = render([])
    expect(wrapper.get('.empty').text()).toContain('No pull requests')
  })

  it('shows author with distinct muted cue', () => {
    const wrapper = render([makeItem({ author_login: 'octocat' })])
    expect(wrapper.get('.author').text()).toBe('octocat')
  })

  it('marks the active PR with aria-current only', () => {
    const wrapper = render([makeItem({ id: 'pr-1' }), makeItem({ id: 'pr-2' })], 'pr-2')
    const rows = wrapper.findAll('button.row')
    expect(rows[0]!.attributes('aria-current')).toBeUndefined()
    expect(rows[1]!.attributes('aria-current')).toBe('true')
  })

  it('keeps rows focusable and activatable', async () => {
    const wrapper = render([makeItem()], 'pr-1', true)
    expect(wrapper.get('ul.list').attributes('aria-label')).toBe('Pull requests')
    const row = wrapper.get<HTMLButtonElement>('button.row')
    expect(row.attributes('type')).toBe('button')
    expect(row.attributes('tabindex')).toBeUndefined()
    row.element.focus()
    expect(document.activeElement).toBe(row.element)
    expect(wrapper.emitted('cursor')).toEqual([['pr-1']])
    await row.trigger('click')
    expect(wrapper.emitted('select')).toEqual([['pr-1']])
  })
})
