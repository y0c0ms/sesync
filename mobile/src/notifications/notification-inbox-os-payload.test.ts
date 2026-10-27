import { describe, expect, it } from 'vitest'
import {
  desktopOsNotificationContent,
  desktopOsNotificationIdentifier
} from './notification-inbox-os-payload'
import type { NotificationInboxItem } from './notification-inbox-reducer'

function item(overrides: Partial<NotificationInboxItem> = {}): NotificationInboxItem {
  return {
    key: 'key-1',
    notificationId: 'n-1',
    notificationEpoch: 'epoch-1',
    notificationSeq: 1,
    source: 'agent-task-complete',
    title: 'Agent finished',
    body: 'Refactor done',
    worktreeId: 'repo-1::/work/a',
    paneKey: 'pane-1',
    executionHost: undefined,
    agentState: 'done',
    receivedAt: 1000,
    ...overrides
  }
}

describe('desktopOsNotificationContent', () => {
  it('uses the frame title and body verbatim', () => {
    expect(desktopOsNotificationContent('host-a', item())).toMatchObject({
      title: 'Agent finished',
      body: 'Refactor done'
    })
  })

  it('carries the keys the tap path reads, so an OS tap routes like an inbox tap', () => {
    expect(
      desktopOsNotificationContent(
        'host-a',
        item({ executionHost: 'runtime:relay-1' })
      )?.data
    ).toEqual({
      hostId: 'host-a',
      worktreeId: 'repo-1::/work/a',
      paneKey: 'pane-1',
      executionHost: 'runtime:relay-1'
    })
  })

  it('omits data keys the frame did not supply', () => {
    expect(
      desktopOsNotificationContent(
        'host-a',
        item({ worktreeId: undefined, paneKey: undefined })
      )?.data
    ).toEqual({ hostId: 'host-a' })
  })

  it('keeps a title-only notification and a body-only notification', () => {
    expect(desktopOsNotificationContent('host-a', item({ body: '' }))?.title).toBe('Agent finished')
    expect(desktopOsNotificationContent('host-a', item({ title: '' }))?.body).toBe('Refactor done')
  })

  it('returns null when there is nothing to show', () => {
    expect(desktopOsNotificationContent('host-a', item({ title: '', body: '' }))).toBeNull()
  })
})

describe('desktopOsNotificationIdentifier', () => {
  it('is stable for a host and item key and distinct across hosts', () => {
    expect(desktopOsNotificationIdentifier('host-a', 'key-1')).toBe(
      desktopOsNotificationIdentifier('host-a', 'key-1')
    )
    expect(desktopOsNotificationIdentifier('host-a', 'key-1')).not.toBe(
      desktopOsNotificationIdentifier('host-b', 'key-1')
    )
  })
})
