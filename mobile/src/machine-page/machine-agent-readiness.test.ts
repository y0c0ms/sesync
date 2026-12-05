import { describe, expect, it } from 'vitest'
import { paneAgentReady, waitForPaneAgentReady } from './machine-agent-readiness'
import type { MachineCatalogRow } from './machine-page-reply-schema'

function rowWithAgent(
  paneKey: string,
  state: MachineCatalogRow['agents'][number]['state']
): MachineCatalogRow {
  return {
    worktreeId: 'wt',
    repoId: 'repo',
    path: '/w/alpha',
    displayName: 'c',
    isArchived: false,
    liveTerminalCount: 1,
    conversationAgent: 'omp',
    agents: [{ paneKey, state, interrupted: false, stateStartedAt: 0, updatedAt: 0 }]
  }
}

describe('paneAgentReady', () => {
  it('is ready only when the pane agent has settled into waiting', () => {
    expect(paneAgentReady([rowWithAgent('term_new', 'waiting')], 'term_new')).toBe(true)
    expect(paneAgentReady([rowWithAgent('term_new', 'working')], 'term_new')).toBe(false)
    expect(paneAgentReady([rowWithAgent('term_new', 'blocked')], 'term_new')).toBe(false)
    expect(paneAgentReady([rowWithAgent('term_other', 'waiting')], 'term_new')).toBe(false)
    expect(paneAgentReady([], 'term_new')).toBe(false)
  })
})

describe('waitForPaneAgentReady', () => {
  it('returns as soon as the agent reports ready, without waiting', async () => {
    const sleeps: number[] = []
    const ready = await waitForPaneAgentReady({
      readRows: async () => [rowWithAgent('term_new', 'waiting')],
      handle: 'term_new',
      sleep: async (ms) => {
        sleeps.push(ms)
      }
    })
    expect(ready).toBe(true)
    expect(sleeps).toEqual([])
  })

  it('polls until the agent is ready', async () => {
    const replies = [
      [],
      [rowWithAgent('term_new', 'working')],
      [rowWithAgent('term_new', 'waiting')]
    ]
    let clock = 0
    const ready = await waitForPaneAgentReady({
      readRows: async () => replies.shift() ?? [],
      handle: 'term_new',
      pollMs: 1000,
      now: () => clock,
      sleep: async (ms) => {
        clock += ms
      }
    })
    expect(ready).toBe(true)
    expect(clock).toBe(2000)
  })

  it('gives up at the timeout and reports not ready', async () => {
    let clock = 0
    const ready = await waitForPaneAgentReady({
      readRows: async () => [rowWithAgent('term_new', 'working')],
      handle: 'term_new',
      timeoutMs: 20_000,
      pollMs: 1000,
      now: () => clock,
      sleep: async (ms) => {
        clock += ms
      }
    })
    expect(ready).toBe(false)
    expect(clock).toBe(20_000)
  })
})
