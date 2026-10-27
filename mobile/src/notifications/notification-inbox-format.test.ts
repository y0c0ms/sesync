import { describe, expect, it } from 'vitest'
import { formatInboxRelativeTime, notificationAgentStateLabel } from './notification-inbox-format'

describe('notificationAgentStateLabel', () => {
  it('labels done as Finished and blocked as Needs input', () => {
    expect(notificationAgentStateLabel('done')).toBe('Finished')
    expect(notificationAgentStateLabel('blocked')).toBe('Needs input')
  })

  it('gives no label to other or missing states', () => {
    expect(notificationAgentStateLabel('working')).toBeNull()
    expect(notificationAgentStateLabel('waiting')).toBeNull()
    expect(notificationAgentStateLabel(undefined)).toBeNull()
  })
})

describe('formatInboxRelativeTime', () => {
  const receivedAt = 1_000_000

  it.each([
    [0, 'just now'],
    [59_999, 'just now'],
    [60_000, '1m ago'],
    [3_599_000, '59m ago'],
    [3_600_000, '1h ago'],
    [86_399_000, '23h ago'],
    [86_400_000, '1d ago'],
    [3 * 86_400_000, '3d ago']
  ])('renders %i ms elapsed as %s', (elapsed, expected) => {
    expect(formatInboxRelativeTime(receivedAt, receivedAt + elapsed)).toBe(expected)
  })

  it('clamps a receive time in the future to just now', () => {
    expect(formatInboxRelativeTime(receivedAt + 5_000, receivedAt)).toBe('just now')
  })
})
