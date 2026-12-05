import { describe, expect, it } from 'vitest'
import { machineCatalogSchema, machineTerminalListSchema } from './machine-page-reply-schema'

describe('machineTerminalListSchema', () => {
  it('drops a malformed pane and keeps its siblings', () => {
    const parsed = machineTerminalListSchema.parse({
      terminals: [
        {
          handle: 'term_a',
          title: 'one',
          worktreeId: 'w1',
          worktreePath: '/a',
          agentIdentity: 'omp'
        },
        { title: 'no handle', worktreeId: 'w2', worktreePath: '/b' }
      ]
    })
    expect(parsed.terminals.map((terminal) => terminal.handle)).toEqual(['term_a'])
  })
})

describe('machineCatalogSchema', () => {
  it('keeps a conversation whose agent list has an unknown state, dropping only that agent', () => {
    const parsed = machineCatalogSchema.parse({
      worktrees: [
        {
          worktreeId: 'w1',
          repoId: 'r1',
          path: '/a',
          displayName: 'conversation',
          liveTerminalCount: 1,
          conversationAgent: 'omp',
          agents: [
            { paneKey: 'term_a', state: 'working', stateStartedAt: 1, updatedAt: 1 },
            { paneKey: 'term_b', state: 'exploding', stateStartedAt: 1, updatedAt: 1 }
          ]
        }
      ]
    })
    expect(parsed.worktrees[0]?.agents.map((agent) => agent.paneKey)).toEqual(['term_a'])
  })

  it('reads a missing live count as zero rather than dropping the conversation', () => {
    const parsed = machineCatalogSchema.parse({
      worktrees: [{ worktreeId: 'w1', repoId: 'r1', path: '/a', displayName: 'c' }]
    })
    expect(parsed.worktrees[0]).toMatchObject({ liveTerminalCount: 0, agents: [] })
  })
})
