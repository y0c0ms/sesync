import { describe, expect, it } from 'vitest'
import {
  filterHistory,
  harnessChips,
  historyListItems,
  historySessions,
  type HistorySession
} from './machine-history'
import type { MachineCatalogRow } from './machine-page-reply-schema'

const DAY = 86_400_000
// Local noon keeps every fixture on its intended local calendar day in any timezone.
const NOW = new Date(2026, 11, 5, 12).getTime()

function row(overrides: Partial<MachineCatalogRow> & { worktreeId: string }): MachineCatalogRow {
  return {
    repoId: 'repo',
    path: '/home/u/projects/alpha',
    displayName: 'conversation',
    isArchived: false,
    liveTerminalCount: 0,
    conversationAgent: 'omp',
    agents: [],
    ...overrides
  }
}

describe('historySessions', () => {
  it('leaves out live conversations, archived ones and conversations with no harness', () => {
    const sessions = historySessions([
      row({ worktreeId: 'live', liveTerminalCount: 1 }),
      row({ worktreeId: 'archived', isArchived: true }),
      row({ worktreeId: 'no-harness', conversationAgent: null }),
      row({ worktreeId: 'blank-harness', conversationAgent: '  ' }),
      row({ worktreeId: 'kept', lastActivityAt: NOW })
    ])
    expect(sessions.map((session) => session.worktreeId)).toEqual(['kept'])
  })

  it('lists newest first', () => {
    const sessions = historySessions([
      row({ worktreeId: 'old', lastActivityAt: NOW - 3 * DAY }),
      row({ worktreeId: 'new', lastActivityAt: NOW }),
      row({ worktreeId: 'middle', lastActivityAt: NOW - DAY })
    ])
    expect(sessions.map((session) => session.worktreeId)).toEqual(['new', 'middle', 'old'])
  })
})

describe('conversationHarness', () => {
  it('falls back to the row harness when the host omits conversationAgent', () => {
    const sessions = historySessions([
      row({ worktreeId: 'a', conversationAgent: undefined, harness: 'pi' }),
      row({ worktreeId: 'b', conversationAgent: '  ', harness: 'claude' })
    ])
    expect(sessions.map((session) => [session.worktreeId, session.harness])).toEqual([
      ['a', 'pi'],
      ['b', 'claude']
    ])
  })
})

describe('harnessChips', () => {
  it('counts only harnesses with sessions, in the page order', () => {
    const sessions = historySessions([
      row({ worktreeId: 'a', conversationAgent: 'pi' }),
      row({ worktreeId: 'b', conversationAgent: 'omp' }),
      row({ worktreeId: 'c', conversationAgent: 'spidair' }),
      row({ worktreeId: 'd', conversationAgent: 'spidair' }),
      row({ worktreeId: 'e', conversationAgent: 'custom-harness' })
    ])
    expect(harnessChips(sessions)).toEqual([
      { harness: 'spidair', count: 2 },
      { harness: 'omp', count: 1 },
      { harness: 'pi', count: 1 },
      { harness: 'custom-harness', count: 1 }
    ])
  })
})

describe('filterHistory', () => {
  const sessions = historySessions([
    row({
      worktreeId: 'a',
      displayName: 'Herdr pane labels',
      path: '/w/spidair-package',
      conversationAgent: 'spidair'
    }),
    row({
      worktreeId: 'b',
      displayName: 'Night run',
      path: '/w/SkillsOutlie',
      conversationAgent: 'spidair'
    }),
    row({
      worktreeId: 'c',
      displayName: 'Other harness',
      path: '/home/u/projects/alpha',
      conversationAgent: 'omp'
    })
  ])

  it('keeps the chosen harness only', () => {
    expect(filterHistory(sessions, { harness: 'omp', query: '' }).map((s) => s.worktreeId)).toEqual(
      ['c']
    )
  })

  it('matches titles and folder paths case-insensitively', () => {
    expect(
      filterHistory(sessions, { harness: 'spidair', query: 'LABELS' }).map((s) => s.worktreeId)
    ).toEqual(['a'])
    expect(
      filterHistory(sessions, { harness: 'spidair', query: 'skillsoutlie' }).map(
        (s) => s.worktreeId
      )
    ).toEqual(['b'])
    expect(filterHistory(sessions, { harness: 'omp', query: 'projects/alpha' })).toHaveLength(1)
  })

  it('returns nothing when no title or folder matches', () => {
    expect(filterHistory(sessions, { harness: 'spidair', query: 'nothing' })).toEqual([])
  })
})

describe('historyListItems', () => {
  it('groups consecutive sessions on one local day under a Today, Yesterday or date header', () => {
    const sessions = historySessions([
      row({ worktreeId: 'today-1', lastActivityAt: NOW }),
      row({ worktreeId: 'today-2', lastActivityAt: NOW - 3_600_000 }),
      row({ worktreeId: 'yesterday', lastActivityAt: NOW - DAY }),
      row({ worktreeId: 'earlier', lastActivityAt: NOW - 3 * DAY })
    ])
    const items = historyListItems(sessions, new Date(NOW))
    expect(
      items.map((item) => (item.kind === 'day' ? item.label : item.session.worktreeId))
    ).toEqual(['Today', 'today-1', 'today-2', 'Yesterday', 'yesterday', 'Dec 2', 'earlier'])
  })

  it('labels sessions without a recorded time under No date', () => {
    const items = historyListItems(
      historySessions([row({ worktreeId: 'undated', lastActivityAt: undefined })]),
      new Date(NOW)
    )
    expect(items[0]).toMatchObject({ kind: 'day', label: 'No date' })
  })

  it('adds the year to a date header from another year', () => {
    const sessions: HistorySession[] = historySessions([
      row({ worktreeId: 'old', lastActivityAt: new Date(2025, 10, 29, 12).getTime() })
    ])
    const [header] = historyListItems(sessions, new Date(NOW))
    expect(header).toMatchObject({ kind: 'day', label: 'Nov 29, 2025' })
  })
})
