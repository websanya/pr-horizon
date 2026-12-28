// @vitest-environment happy-dom
import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import CoverageDiagnostics from '../app/components/CoverageDiagnostics.vue'

describe('coverage diagnostics', () => {
  it('discloses issue context and omitted entries', async () => {
    const wrapper = mount(CoverageDiagnostics, { props: {
      issues: [{ stage: 'My PRs · Open', repository: 'octo/widgets', pr_number: 12, field: 'checks', reason: 'GitHub denied access to this field.', count: 3 }],
      omitted: 2,
    } })
    const details = wrapper.get('details')
    expect(details.attributes('open')).toBeUndefined()
    expect(wrapper.get('summary').text()).toContain('View details')
    expect(wrapper.get('li').text()).toContain('My PRs · Open · octo/widgets · PR #12 · checks')
    expect(wrapper.get('li').text()).toContain('GitHub denied access to this field. (3 occurrences)')
    expect(wrapper.text()).toContain('2 additional occurrences omitted')
  })

  it('explains when a report is unavailable', () => {
    const wrapper = mount(CoverageDiagnostics, { props: { issues: [], omitted: 0 } })
    expect(wrapper.text()).toContain('Details are unavailable for this sync.')
  })

  it('keeps all 32 issues available in a keyboard-scrollable list', () => {
    const issues = Array.from({ length: 32 }, (_, i) => ({ stage: `Stage ${i}`, repository: null, pr_number: null, field: null, reason: 'Reason.', count: 1 }))
    const wrapper = mount(CoverageDiagnostics, { props: { issues, omitted: 0 } })
    expect(wrapper.get('ul').attributes('tabindex')).toBe('0')
    expect(wrapper.findAll('li')).toHaveLength(32)
  })
})
