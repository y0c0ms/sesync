import { describe, expect, it } from 'vitest'
import { machineStatusLine } from './machine-status-line'

const NOW = 1_800_000_000_000

describe('machineStatusLine', () => {
  it('joins the connection, live agent count and sync age', () => {
    expect(
      machineStatusLine({ connState: 'connected', agentCount: 6, syncedAt: NOW - 61_000, now: NOW })
    ).toBe('online · herdr 6 agents · sesync synced 1m ago')
  })

  it('names a reconnecting machine as connecting and drops the agent count it cannot read', () => {
    expect(
      machineStatusLine({ connState: 'reconnecting', agentCount: null, syncedAt: null, now: NOW })
    ).toBe('connecting')
  })

  it('reads a sync under a minute old as just now', () => {
    expect(
      machineStatusLine({ connState: 'connected', agentCount: 0, syncedAt: NOW - 20_000, now: NOW })
    ).toBe('online · herdr 0 agents · sesync synced just now')
  })
})
