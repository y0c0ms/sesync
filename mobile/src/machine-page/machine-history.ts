import { folderLabel } from './machine-folder-label'
import type { MachineCatalogRow } from './machine-page-reply-schema'

export type HistorySession = {
  worktreeId: string
  harness: string
  title: string
  folderPath: string
  folder: string
  /** Epoch milliseconds of the conversation's last activity; 0 when the host did not say. */
  updatedAt: number
}

export type HarnessChip = { harness: string; count: number }

export type HistoryListItem =
  | { kind: 'day'; key: string; label: string }
  | { kind: 'session'; key: string; session: HistorySession }

// The page's chip order; harnesses this list does not name follow alphabetically.
const HARNESS_ORDER: readonly string[] = ['spidair', 'opencode', 'omp', 'claude', 'pi']

// The conversation's harness: conversationAgent, else the row's harness; blank when neither is set.
export function conversationHarness(row: MachineCatalogRow): string {
  return (row.conversationAgent?.trim() || row.harness?.trim()) ?? ''
}

// Not-live conversations only: a conversation with a live pane is listed in the live section, never here.
// Without a harness it cannot be resumed, so it has no chip and stays out of the list.
export function historySessions(rows: readonly MachineCatalogRow[]): HistorySession[] {
  const sessions: HistorySession[] = []
  for (const row of rows) {
    const harness = conversationHarness(row)
    if (row.liveTerminalCount > 0 || row.isArchived || harness === '') {
      continue
    }
    sessions.push({
      worktreeId: row.worktreeId,
      harness,
      title: row.displayName,
      folderPath: row.path,
      folder: folderLabel(row.path),
      updatedAt: row.lastActivityAt ?? 0
    })
  }
  return sessions.sort(
    (a, b) => b.updatedAt - a.updatedAt || a.worktreeId.localeCompare(b.worktreeId)
  )
}

export function harnessChips(sessions: readonly HistorySession[]): HarnessChip[] {
  const counts = new Map<string, number>()
  for (const session of sessions) {
    counts.set(session.harness, (counts.get(session.harness) ?? 0) + 1)
  }
  return [...counts]
    .map(([harness, count]) => ({ harness, count }))
    .sort(
      (a, b) =>
        harnessRank(a.harness) - harnessRank(b.harness) || a.harness.localeCompare(b.harness)
    )
}

function harnessRank(harness: string): number {
  const index = HARNESS_ORDER.indexOf(harness)
  return index === -1 ? HARNESS_ORDER.length : index
}

// The search matches titles and folder paths, case-insensitively.
export function filterHistory(
  sessions: readonly HistorySession[],
  filter: { harness: string; query: string }
): HistorySession[] {
  const needle = filter.query.trim().toLowerCase()
  return sessions.filter(
    (session) =>
      session.harness === filter.harness &&
      (needle === '' ||
        session.title.toLowerCase().includes(needle) ||
        session.folderPath.toLowerCase().includes(needle))
  )
}

// Sessions arrive newest first; consecutive sessions on one local day share a header.
export function historyListItems(
  sessions: readonly HistorySession[],
  now: Date
): HistoryListItem[] {
  const items: HistoryListItem[] = []
  let currentDay: string | null = null
  for (const session of sessions) {
    const day = session.updatedAt > 0 ? new Date(session.updatedAt) : null
    const key = day ? localDayKey(day) : 'no-date'
    if (key !== currentDay) {
      currentDay = key
      items.push({ kind: 'day', key: `day:${key}`, label: dayLabel(day, now) })
    }
    items.push({ kind: 'session', key: session.worktreeId, session })
  }
  return items
}

function localDayKey(date: Date): string {
  return `${date.getFullYear()}-${date.getMonth() + 1}-${date.getDate()}`
}

function dayLabel(day: Date | null, now: Date): string {
  if (day === null) {
    return 'No date'
  }
  const dayStart = (date: Date) => new Date(date.getFullYear(), date.getMonth(), date.getDate())
  const daysAgo = Math.round((dayStart(now).getTime() - dayStart(day).getTime()) / 86_400_000)
  if (daysAgo === 0) {
    return 'Today'
  }
  if (daysAgo === 1) {
    return 'Yesterday'
  }
  return new Intl.DateTimeFormat('en-US', {
    month: 'short',
    day: 'numeric',
    year: day.getFullYear() === now.getFullYear() ? undefined : 'numeric'
  }).format(day)
}
