import { TABLE_COLUMNS } from './filters'
import { ROW_HEIGHT } from './tableLayout'
import type { AuthStatusResponse } from '../types/api'

export interface QueuePosition {
  loaded: number
  hidden: string[]
  row: string | null
  focusRow: string | null
  offset: number
  scrollTop: number
  y: number
}

const MAX_ROWS = 5000
const RESTORE_MS = 60_000

// Bind to the existing history entry without copying logins or filter text into storage.
export async function queueScope(status: AuthStatusResponse): Promise<string> {
  if (!globalThis.crypto?.subtle) return ''
  const values = [status.demo_mode, status.login, status.repository_mode, status.selection_generation, location.pathname, location.search]
  const bytes = new TextEncoder().encode(JSON.stringify(values))
  const digest = await crypto.subtle.digest('SHA-256', bytes)
  return Array.from(new Uint8Array(digest)).join('.')
}

function viewport(root: HTMLElement) {
  return root.querySelector<HTMLElement>('.wl-data-table__viewport')
}

export function captureQueue(root: HTMLElement, loaded: number, hidden: string[]): QueuePosition {
  const box = viewport(root)
  const scrollTop = box?.scrollTop ?? 0
  const top = box?.getBoundingClientRect().top ?? 0
  const header = box?.querySelector('thead')?.getBoundingClientRect().height ?? 0
  const buttons = root.querySelectorAll<HTMLElement>('[data-row-id]')
  const first = Array.from(buttons).find(button => {
    const rect = (button.closest('tr') ?? button).getBoundingClientRect()
    return rect.bottom > Math.max(0, top + header) && rect.top < window.innerHeight
  })
  const rect = (first?.closest('tr') ?? first)?.getBoundingClientRect()
  return {
    loaded, hidden: [...hidden], row: first?.dataset.rowId ?? null,
    focusRow: root.querySelector<HTMLElement>('[data-row-id]:focus')?.dataset.rowId ?? null,
    offset: rect ? rect.top - top - header : 0,
    scrollTop, y: window.scrollY,
  }
}

export function saveQueue(position: QueuePosition, scope: string, target: string) {
  const saved = scope ? { ...position, loaded: Math.min(position.loaded, MAX_ROWS) } : null
  history.replaceState({ ...history.state, prHorizonQueue: { position: saved, scope, target, at: Date.now() } }, '')
  return true
}

export function takeQueue(build: string, scope: string): QueuePosition | null {
  const saved = history.state?.prHorizonQueue
  if (!saved) return null
  const state = { ...history.state }
  delete state.prHorizonQueue
  history.replaceState(state, '')
  const age = Date.now() - saved.at
  if (!scope || scope !== saved.scope || saved.target !== build || !(age >= 0 && age < RESTORE_MS)) return null
  const pos = saved.position as QueuePosition
  if (!pos || !Number.isInteger(pos.loaded) || pos.loaded < 0 || pos.loaded > MAX_ROWS
    || ![pos.offset, pos.y, pos.scrollTop].every(Number.isFinite)
    || ![pos.row, pos.focusRow].every(id => id === null || (typeof id === 'string' && id.length <= 256))
    || !Array.isArray(pos.hidden) || pos.hidden.length > TABLE_COLUMNS.length) return null
  pos.hidden = TABLE_COLUMNS.filter(col => col.key !== 'repo_pr' && pos.hidden.includes(col.key)).map(col => col.key)
  return pos
}

function findRow(root: HTMLElement, id: string | null) {
  return Array.from(root.querySelectorAll<HTMLElement>('[data-row-id]')).find(el => el.dataset.rowId === id)
}

export function focusQueueRow(root: HTMLElement, pos: QueuePosition) {
  if (pos.focusRow && document.activeElement === document.body) {
    findRow(root, pos.focusRow)?.focus({ preventScroll: true })
  }
}

export function restoreQueue(root: HTMLElement, pos: QueuePosition, items: readonly { id: string }[]) {
  const box = viewport(root)
  if (box) {
    const index = items.findIndex(item => item.id === pos.row)
    const target = index < 0 ? pos.scrollTop : index * ROW_HEIGHT - pos.offset
    box.scrollTop = Math.max(0, Math.min(target, box.scrollHeight - box.clientHeight))
    window.scrollTo({ top: pos.y, behavior: 'instant' })
  } else {
    const row = findRow(root, pos.row)
    const top = row ? window.scrollY + row.getBoundingClientRect().top - pos.offset : pos.y
    window.scrollTo({ top, behavior: 'instant' })
  }
}
