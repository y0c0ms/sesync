import { describe, expect, it } from 'vitest'
import { AGENT_STATUS_STALE_AFTER_MS } from '../../../src/shared/agent-status-freshness'
import { buildLivePanes, livePaneState, paneDotStates } from './machine-live-panes'
import type {
  MachineAgentRow,
  MachineCatalogRow,
  MachineTerminalRow
} from './machine-page-reply-schema'

const NOW = 1_800_000_000_000

function terminal(overrides: Partial<MachineTerminalRow> & { handle: string }): MachineTerminalRow {
  return {
    title: 'title',
    worktreeId: 'repo::conv',
    worktreePath: '/home/u/projects/alpha',
    ...overrides
  }
}

function agent(overrides: Partial<MachineAgentRow> & { paneKey: string }): MachineAgentRow {
  return {
    state: 'done',
    interrupted: false,
    stateStartedAt: NOW,
    updatedAt: NOW,
    ...overrides
  }
}

describe('livePaneState', () => {
  it('shows monitoring as working and blocked as waiting; settled states read as idle', () => {
    expect(livePaneState('working')).toBe('working')
    expect(livePaneState('monitoring')).toBe('working')
    expect(livePaneState('blocked')).toBe('waiting')
    expect(livePaneState('waiting')).toBe('waiting')
    expect(livePaneState('done')).toBe('idle')
    expect(livePaneState('failed')).toBe('idle')
  })
})

describe('buildLivePanes', () => {
  it('sorts agents working, then waiting, then idle, and by title within a state', () => {
    const panes = buildLivePanes(
      [
        terminal({ handle: 'a', title: 'zeta', agentIdentity: 'omp' }),
        terminal({ handle: 'b', title: 'beta', agentIdentity: 'claude' }),
        terminal({ handle: 'c', title: 'alpha', agentIdentity: 'pi' }),
        terminal({ handle: 'd', title: 'gamma', agentIdentity: 'spidair' })
      ],
      new Map([
        ['a', 'idle'],
        ['b', 'working'],
        ['c', 'blocked'],
        ['d', 'working']
      ])
    )
    expect(panes.agents.map((pane) => [pane.handle, pane.state])).toEqual([
      ['b', 'working'],
      ['d', 'working'],
      ['c', 'waiting'],
      ['a', 'idle']
    ])
  })

  it('folds panes without an agent identity into shells, not agents', () => {
    const panes = buildLivePanes(
      [
        terminal({ handle: 'shell-1', worktreePath: '/home/u/projects/beta' }),
        terminal({ handle: 'agent-1', agentIdentity: 'omp' }),
        terminal({ handle: 'shell-2', worktreePath: '/home/u/projects/alpha' })
      ],
      new Map()
    )
    expect(panes.agents.map((pane) => pane.handle)).toEqual(['agent-1'])
    expect(panes.shells.map((shell) => shell.handle)).toEqual(['shell-2', 'shell-1'])
    expect(panes.shells[0]?.folder).toBe('alpha')
  })

  it('reads an agent without a catalog state as idle', () => {
    const [pane] = buildLivePanes(
      [terminal({ handle: 'a', agentIdentity: 'omp' })],
      new Map()
    ).agents
    expect(pane?.state).toBe('idle')
    expect(pane?.folder).toBe('alpha')
  })
})

describe('paneDotStates', () => {
  it('keys each agent row by its pane and decays a stale working state to idle', () => {
    const states = paneDotStates(
      [
        catalogRow({
          agents: [
            agent({ paneKey: 'fresh', state: 'working', updatedAt: NOW - 1_000 }),
            agent({
              paneKey: 'stale',
              state: 'working',
              updatedAt: NOW - AGENT_STATUS_STALE_AFTER_MS - 1_000
            })
          ]
        })
      ],
      NOW
    )
    expect(states.get('fresh')).toBe('working')
    expect(states.get('stale')).toBe('idle')
  })
})

function catalogRow(overrides: Partial<MachineCatalogRow>): MachineCatalogRow {
  return {
    worktreeId: 'repo::conv',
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
