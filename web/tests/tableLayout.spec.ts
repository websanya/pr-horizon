import { describe, expect, it } from 'vitest'
import {
  GUTTER_PX, MIN_COL_PX, ROW_HEIGHT, fitColumns, responsiveColumns, tierFor,
} from '../app/utils/tableLayout'

import { TABLE_COLUMNS as BASE } from '../app/utils/filters'
const sum = (cols: { width: number }[]) => cols.reduce((total, c) => total + c.width, 0)

describe('tierFor', () => {
  it('shows all nine columns at laptop width', () => {
    expect(tierFor(1280)).toHaveLength(9)
    expect(tierFor(1280)).toEqual(BASE.map((c) => c.key))
  })
  it('drops link columns and evidence progressively', () => {
    expect(tierFor(1100)).not.toContain('dependency')
    expect(tierFor(1100)).not.toContain('issue')
    expect(tierFor(1000)).not.toContain('evidence')
    expect(tierFor(768)).toEqual(['repo_pr', 'review', 'ci', 'next'])
  })
  it('keeps the essentials at the narrowest tier', () => {
    expect(tierFor(320)).toEqual(['repo_pr', 'ci'])
  })
})

describe('responsiveColumns', () => {
  it('preserves table order and skips hidden columns', () => {
    const keys = responsiveColumns(1280, BASE, ['ci', 'evidence']).map((c) => c.key)
    expect(keys).toEqual(['repo_pr', 'size', 'review', 'issue', 'dependency', 'activity', 'next'])
  })
  it('does not mutate the caller hidden list', () => {
    const hidden = ['size']
    responsiveColumns(1280, BASE, hidden)
    expect(hidden).toEqual(['size'])
  })
})

describe('fitColumns', () => {
  it('fills exactly the observed width minus the scrollbar gutter', () => {
    for (const width of [1260, 1440, 900, 768]) {
      const out = fitColumns(responsiveColumns(width, BASE), width)
      expect(sum(out)).toBe(width - GUTTER_PX)
    }
  })
  it('keeps nine columns and no horizontal scroll at 1260', () => {
    const out = fitColumns(responsiveColumns(1260, BASE), 1260)
    expect(out).toHaveLength(9)
    expect(out.every((c) => c.width >= MIN_COL_PX)).toBe(true)
  })
  it('prunes lowest priority columns when space is tight', () => {
    const out = fitColumns(BASE, 360)
    expect(out.map((c) => c.key)).toEqual(['repo_pr', 'review', 'ci', 'activity', 'next'])
    expect(sum(out)).toBe(360 - GUTTER_PX)
  })
  it('degrades to a single column instead of overflowing', () => {
    expect(fitColumns(BASE, 84)).toEqual([{ ...BASE[0], width: 64 }])
    expect(fitColumns(BASE, 40)).toEqual([{ ...BASE[0], width: 20 }])
    expect(fitColumns(BASE, 0)).toEqual([])
    expect(fitColumns([], 1260)).toEqual([])
  })
  it('is deterministic', () => {
    expect(fitColumns(BASE, 1260)).toEqual(fitColumns(BASE, 1260))
  })
  it('pins the virtual row height', () => {
    expect(ROW_HEIGHT).toBe(64)
  })
})
