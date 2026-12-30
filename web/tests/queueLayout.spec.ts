// @vitest-environment happy-dom
import { enableAutoUnmount, mount } from '@vue/test-utils'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { defineComponent, h } from 'vue'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import AppHeader from '../app/components/AppHeader.vue'
import PrCardListMobile from '../app/components/PrCardListMobile.vue'
import PrTableDesktop from '../app/components/PrTableDesktop.vue'
import PrDetailDrawer from '../app/components/PrDetailDrawer.vue'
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

describe('AppHeader more menu', () => {
  function render() {
    return mount(AppHeader, {
      props: {
        kind: 'pulls', view: 'maintainer', counts: {}, me: null,
        syncing: false, analyticsOpen: false, dark: false,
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

  it('opens on More click and closes on Account and Commands without stealing focus', async () => {
    const wrapper = render()
    const more = wrapper.get('.actions-summary')
    expect(more.attributes('aria-controls')).toBe('header-more-actions')
    await more.trigger('click')
    expect(wrapper.get('.actions-more').classes()).toContain('expanded')
    expect(wrapper.get('#header-more-actions').exists()).toBe(true)

    const focus = vi.spyOn(more.element, 'focus')
    const account = wrapper.get('#header-more-actions').findAll('button').find((button) => button.text() === 'Account')
    await account!.trigger('click')
    expect(wrapper.emitted('account')).toBeTruthy()
    expect(wrapper.get('.actions-more').classes()).not.toContain('expanded')
    expect(focus).not.toHaveBeenCalled()

    await more.trigger('click')
    const commands = wrapper.get('#header-more-actions').findAll('button').find((button) => button.text().includes('Commands'))
    await commands!.trigger('click')
    expect(wrapper.emitted('palette')).toBeTruthy()
    expect(wrapper.get('.actions-more').classes()).not.toContain('expanded')
    expect(focus).not.toHaveBeenCalled()
  })

  it('closes on Escape and moves focus back to the More button', async () => {
    const wrapper = render()
    const more = wrapper.get('.actions-summary')
    await more.trigger('click')
    const focus = vi.spyOn(more.element, 'focus')
    await wrapper.get('.actions-more').trigger('keydown', { key: 'Escape' })
    expect(wrapper.get('.actions-more').classes()).not.toContain('expanded')
    expect(focus).toHaveBeenCalled()
  })

  it('closes when the kind prop changes', async () => {
    const wrapper = render()
    await wrapper.get('.actions-summary').trigger('click')
    await wrapper.setProps({ kind: 'issues' })
    expect(wrapper.get('.actions-more').classes()).not.toContain('expanded')
  })
})

describe('PrTableDesktop plural grammar', () => {
  function makeItem(overrides: Record<string, unknown> = {}) {
    return {
      id: 'pr-1', repo_full_name: 'a/b', number: 1, title: 'Fix the thing',
      author_login: 'octocat', author_is_bot: false, unread: false, is_draft: false,
      pinned: false, roles: ['mine'], changes_requested: 0, approvals: 1,
      additions: 3, deletions: 1, changed_files: 1, unresolved_threads: 0,
      check_state: 'success', artifact_freshness: 'current',
      triage: { primary_blocker: 'unknown', action_label: 'Merge' },
      last_human_activity_at: '2026-12-30T00:00:00Z',
      updated_at: '2026-12-30T00:00:00Z',
      ...overrides,
    }
  }

  const TableStub = defineComponent({
    props: { value: { type: Array, default: () => [] } },
    setup(props, { slots }) {
      return () => {
        const row = props.value[0]
        if (!row) return h('div')
        return h('div', [slots['cell-repo_pr']?.({ row }), slots['cell-size']?.({ row })])
      }
    },
  })

  function render(items: Record<string, unknown>[]) {
    return mount(PrTableDesktop, {
      props: { items: items as unknown as PrListItem[], cursorId: null, loading: false, hiddenColumns: [] },
      global: { stubs: { WlDataTable: TableStub, StatusChip: true } },
    })
  }

  it('uses singular nouns for one file and zero open threads', () => {
    const html = render([makeItem()]).html()
    expect(html).toContain('1 file')
    expect(html).toContain('0 open threads')
    expect(html).not.toContain('1 files')
  })

  it('uses plural nouns for two files and one open thread', () => {
    const html = render([makeItem({ changed_files: 2, unresolved_threads: 1 })]).html()
    expect(html).toContain('2 files')
    expect(html).toContain('1 open thread')
    expect(html).not.toContain('2 file ·')
  })
})

describe('PrDetailDrawer plural grammar', () => {
  function makeDetail(overrides: Record<string, unknown> = {}) {
    const pr = {
      id: 'pr-1', repo_full_name: 'a/b', number: 1, title: 'Fix the thing',
      roles: ['mine'], is_draft: false, mergeability: 'mergeable',
      unread: false, pinned: false, snoozed: false,
      additions: 3, deletions: 1, changed_files: 1, commits: 1,
      head_sha: 'abcdef1234567890', url: 'https://github.com/a/b/pull/1',
      base_ref: 'main', head_ref: 'fix', head_repo_full_name: 'a/b',
      artifact_freshness: 'current',
      triage: {
        primary_blocker: 'unknown', attention_side: 'maintainer',
        reason_text: 'Ready', evidence_source: 'graphql', evidence_at: '2026-12-30T00:00:00Z',
        action_label: 'Merge', action_url: null, all_signals: [],
      },
      ...overrides,
    }
    return {
      pr,
      base_sha: '1234567890abcdef',
      reviews: [], threads: [], comments: [], checks: [],
      issues: [], dependencies: [], artifacts: [],
      timeline: { items: [], next_cursor: null },
      changed_since_seen: false,
    }
  }

  function render(detail: ReturnType<typeof makeDetail>) {
    return mount(PrDetailDrawer, {
      props: { visible: true, detail, loading: false, error: null, timelineLoading: false },
      global: {
        stubs: {
          WlDrawer: defineComponent({ template: '<div><slot /></div>' }),
          WlSkeleton: defineComponent({ template: '<div />' }),
          WlCopyButton: defineComponent({ template: '<span />' }),
          WlButton: defineComponent({ template: '<button type="button"><slot /></button>' }),
          WlTabs: defineComponent({
            props: { items: { type: Array, default: () => [] } },
            setup(props, { slots }) {
              return () => h('div', props.items.map((item: { key: string }) => slots.panel?.({ item })))
            },
          }),
          WlTimeline: defineComponent({ template: '<div />' }),
          StatusChip: true,
          ExternalLink: defineComponent({ template: '<a />' }),
          CiChecksPanel: defineComponent({ template: '<div />' }),
          DependencyGraph: defineComponent({ template: '<div />' }),
        },
      },
    })
  }

  it('uses singular nouns for one file and one commit', () => {
    const text = render(makeDetail()).text()
    expect(text).toContain('in 1 file, 1 commit')
    expect(text).not.toContain('1 files')
  })

  it('uses plural nouns for two files and two commits', () => {
    const text = render(makeDetail({ changed_files: 2, commits: 2 })).text()
    expect(text).toContain('in 2 files, 2 commits')
  })
})

describe('search placeholders', () => {
  function placeholderOf(file: string): string {
    const source = readFileSync(fileURLToPath(new URL(file, import.meta.url)), 'utf8')
    return source.match(/placeholder="([^"]*)"/)?.[1] ?? ''
  }

  it('keeps both search placeholders at 24 characters or less', () => {
    const issues = placeholderOf('../app/components/IssuesPanel.vue')
    const pulls = placeholderOf('../app/components/BucketFilterBar.vue')
    expect(issues).toBe('Search issues or #number')
    expect(pulls).toBe('Search PRs or #number')
    expect(issues.length).toBeLessThanOrEqual(24)
    expect(pulls.length).toBeLessThanOrEqual(24)
  })
})
