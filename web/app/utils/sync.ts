import type { SyncStatusEvent } from '../types/api'

export function parseSyncEvent(data: string): SyncStatusEvent | null {
  try {
    const value: unknown = JSON.parse(data)
    if (typeof value !== 'object' || value === null) return null
    const event = value as Partial<SyncStatusEvent>
    const valid = typeof event.phase === 'string'
      && typeof event.processed === 'number'
      && typeof event.coverage_complete === 'boolean'
      && typeof event.at === 'string'
    return valid ? (event as SyncStatusEvent) : null
  } catch {
    return null
  }
}
