import type { SavedView } from '../types/api'

export const SAVED_VIEWS_KEY = 'prh-saved-views'

function isSavedView(value: unknown): value is SavedView {
  if (typeof value !== 'object' || value === null) return false
  const view = value as Partial<SavedView>
  return typeof view.id === 'string'
    && typeof view.name === 'string'
    && typeof view.params === 'object'
    && view.params !== null
    && (view.params.view === 'maintainer' || view.params.view === 'mine')
}

export function loadSavedViews(): SavedView[] {
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(SAVED_VIEWS_KEY) ?? '[]')
    return Array.isArray(parsed) ? parsed.filter(isSavedView) : []
  } catch {
    return []
  }
}

export function storeSavedViews(views: readonly SavedView[]): boolean {
  try {
    localStorage.setItem(SAVED_VIEWS_KEY, JSON.stringify(views))
    return true
  } catch {
    return false
  }
}
