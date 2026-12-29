export type FitColumn = { key: string; label: string; width: number }

export const GUTTER_PX = 20
export const MIN_COL_PX = 64
export const ROW_HEIGHT = 64
const FULL_WIDTH = 1200

/** Display order, mirroring TABLE_COLUMNS. */
const TIERS: { min: number; keys: readonly string[] }[] = [
  { min: FULL_WIDTH, keys: ['repo_pr', 'size', 'review', 'ci', 'evidence', 'issue', 'dependency', 'activity', 'next'] },
  { min: 1040, keys: ['repo_pr', 'size', 'review', 'ci', 'evidence', 'activity', 'next'] },
  { min: 900, keys: ['repo_pr', 'size', 'review', 'ci', 'activity', 'next'] },
  { min: 700, keys: ['repo_pr', 'review', 'ci', 'next'] },
  { min: 0, keys: ['repo_pr', 'ci'] },
]

/** Columns that may be dropped last when space runs out. */
const PRIORITY: readonly string[] = ['repo_pr', 'ci', 'review', 'next', 'activity', 'size', 'evidence', 'issue', 'dependency']

export function tierFor(width: number): readonly string[] {
  const tier = TIERS.find((t) => width >= t.min)
  return tier ? tier.keys : ['repo_pr', 'ci']
}

export function responsiveColumns(
  width: number,
  columns: readonly FitColumn[],
  hidden: readonly string[] = [],
): FitColumn[] {
  const hiddenKeys = new Set(hidden)
  return tierFor(width)
    .filter((key) => !hiddenKeys.has(key))
    .map((key) => columns.find((column) => column.key === key))
    .filter((column): column is FitColumn => Boolean(column))
}

/** Rescale the visible columns so their inline widths sum to exactly `available - GUTTER_PX`. */
export function fitColumns(columns: readonly FitColumn[], available: number): FitColumn[] {
  const space = Math.floor(available) - GUTTER_PX
  if (!columns.length || space <= 0) return []

  let kept = [...columns]
  while (kept.length > 1 && kept.length * MIN_COL_PX > space) {
    let worst = 0
    let worstRank = -1
    kept.forEach((column, index) => {
      const rank = PRIORITY.indexOf(column.key)
      if (rank === -1 || rank > worstRank) { worstRank = rank; worst = index }
    })
    kept.splice(worst, 1)
  }

  if (space < MIN_COL_PX) return [{ ...kept[0]!, width: space }]

  // The PR title gets any space left after fitting the status columns.
  const compact: Record<string, number> = {
    size: 106, review: 154, ci: 106, evidence: 125,
    issue: 73, dependency: 106, activity: 100, next: 171,
  }
  const widths = kept.map(c => compact[c.key] ?? 0)
  const sum = widths.reduce((a, b) => a + b, 0)
  const room = Math.max(0, space - sum)
  if (room >= 220 && kept[0]?.key === 'repo_pr') {
    return kept.map((c, i) => ({ ...c, width: i === 0 ? room : widths[i]! }))
  }
  const width = Math.floor(space / kept.length)
  return kept.map((c, i) => ({ ...c, width: i === 0 ? width + space % kept.length : width }))
}
