import { describe, expect, it } from 'vitest'
import type { DesktopDismissFrame, DesktopNotificationFrame } from './notification-inbox-frame'
import {
  EMPTY_NOTIFICATION_INBOX,
  NOTIFICATION_INBOX_CAP,
  reduceNotificationInbox,
  type NotificationInboxState
} from './notification-inbox-reducer'

function notification(overrides: Partial<DesktopNotificationFrame> = {}): DesktopNotificationFrame {
  return {
    type: 'notification',
    source: 'agent-task-complete',
    title: 'Agent finished',
    body: 'Refactor done',
    notificationId: 'n-1',
    notificationEpoch: 'epoch-1',
    notificationSeq: 1,
    ...overrides
  }
}

function dismissal(overrides: Partial<DesktopDismissFrame> = {}): DesktopDismissFrame {
  return { type: 'dismiss', notificationId: 'n-1', ...overrides }
}

function receive(
  state: NotificationInboxState,
  frame: DesktopNotificationFrame,
  hostId = 'host-a',
  receivedAt = 1000
) {
  return reduceNotificationInbox(state, { type: 'received', hostId, frame, receivedAt })
}

describe('reduceNotificationInbox: append', () => {
  it('appends one item per frame, newest first, and reports it as added', () => {
    const first = receive(EMPTY_NOTIFICATION_INBOX, notification({ notificationId: 'a' }), 'host-a', 1)
    const second = receive(first.state, notification({ notificationId: 'b' }), 'host-a', 2)

    const items = second.state.itemsByHost.get('host-a') ?? []
    expect(items.map((item) => item.notificationId)).toEqual(['b', 'a'])
    expect(second.added?.notificationId).toBe('b')
    expect(second.added?.receivedAt).toBe(2)
    expect(second.removed).toEqual([])
  })

  it('keeps items per host id', () => {
    const a = receive(EMPTY_NOTIFICATION_INBOX, notification({ notificationId: 'a' }), 'host-a')
    const b = receive(a.state, notification({ notificationId: 'b' }), 'host-b')

    expect(b.state.itemsByHost.get('host-a')?.map((item) => item.notificationId)).toEqual(['a'])
    expect(b.state.itemsByHost.get('host-b')?.map((item) => item.notificationId)).toEqual(['b'])
  })

  it('copies the frame fields the inbox renders and tap-routes with', () => {
    const { added } = receive(
      EMPTY_NOTIFICATION_INBOX,
      notification({
        worktreeId: 'repo-1::/work/a',
        paneKey: 'pane-9',
        executionHost: 'runtime:relay-1',
        agentState: 'blocked'
      })
    )
    expect(added).toMatchObject({
      title: 'Agent finished',
      body: 'Refactor done',
      source: 'agent-task-complete',
      worktreeId: 'repo-1::/work/a',
      paneKey: 'pane-9',
      executionHost: 'runtime:relay-1',
      agentState: 'blocked'
    })
  })
})

describe('reduceNotificationInbox: dedupe', () => {
  it('drops a repeat of the same notificationId and epoch', () => {
    const first = receive(EMPTY_NOTIFICATION_INBOX, notification({ notificationSeq: 1 }))
    const repeat = receive(first.state, notification({ notificationSeq: 2 }))

    expect(repeat.added).toBeNull()
    expect(repeat.state).toBe(first.state)
  })

  it('keeps the same notificationId under a new epoch as a distinct item', () => {
    const first = receive(EMPTY_NOTIFICATION_INBOX, notification({ notificationEpoch: 'epoch-1' }))
    const next = receive(first.state, notification({ notificationEpoch: 'epoch-2' }))

    expect(next.added).not.toBeNull()
    expect(next.state.itemsByHost.get('host-a')).toHaveLength(2)
  })

  it('falls back to seq when the epoch is missing', () => {
    const first = receive(
      EMPTY_NOTIFICATION_INBOX,
      notification({ notificationEpoch: undefined, notificationSeq: 3 })
    )
    const repeat = receive(
      first.state,
      notification({ notificationEpoch: undefined, notificationSeq: 3 })
    )
    const later = receive(
      first.state,
      notification({ notificationEpoch: undefined, notificationSeq: 4 })
    )

    expect(repeat.added).toBeNull()
    expect(later.added).not.toBeNull()
  })

  it('does not dedupe frames that carry no identity', () => {
    const first = receive(
      EMPTY_NOTIFICATION_INBOX,
      notification({ notificationId: undefined, notificationEpoch: undefined, notificationSeq: undefined })
    )
    const second = receive(
      first.state,
      notification({ notificationId: undefined, notificationEpoch: undefined, notificationSeq: undefined })
    )

    const items = second.state.itemsByHost.get('host-a') ?? []
    expect(items).toHaveLength(2)
    expect(items[0]?.key).not.toBe(items[1]?.key)
  })
})

describe('reduceNotificationInbox: cap', () => {
  it('keeps the newest 200 items per host and drops the oldest', () => {
    let state = EMPTY_NOTIFICATION_INBOX
    for (let seq = 1; seq <= NOTIFICATION_INBOX_CAP + 5; seq += 1) {
      state = receive(state, notification({ notificationId: `n-${seq}`, notificationSeq: seq })).state
    }

    const items = state.itemsByHost.get('host-a') ?? []
    expect(items).toHaveLength(NOTIFICATION_INBOX_CAP)
    expect(items[0]?.notificationId).toBe(`n-${NOTIFICATION_INBOX_CAP + 5}`)
    expect(items[items.length - 1]?.notificationId).toBe('n-6')
  })
})

describe('reduceNotificationInbox: dismiss', () => {
  it('removes every item with the dismissed notificationId when unfenced', () => {
    const first = receive(EMPTY_NOTIFICATION_INBOX, notification({ notificationId: 'n-1' }))
    const second = receive(first.state, notification({ notificationId: 'n-2', notificationEpoch: 'epoch-1' }))

    const result = reduceNotificationInbox(second.state, {
      type: 'dismissed',
      hostId: 'host-a',
      frame: dismissal({ notificationId: 'n-1' })
    })

    expect(result.removed.map((item) => item.notificationId)).toEqual(['n-1'])
    expect(result.state.itemsByHost.get('host-a')?.map((item) => item.notificationId)).toEqual([
      'n-2'
    ])
    expect(result.added).toBeNull()
  })

  it('fences by epoch and seq so a stale dismissal keeps a newer notification', () => {
    const stored = receive(
      EMPTY_NOTIFICATION_INBOX,
      notification({ notificationId: 'n-1', notificationEpoch: 'epoch-1', notificationSeq: 4 })
    )

    const stale = reduceNotificationInbox(stored.state, {
      type: 'dismissed',
      hostId: 'host-a',
      frame: dismissal({ notificationId: 'n-1', notificationEpoch: 'epoch-1', notificationSeq: 2 })
    })
    expect(stale.removed).toEqual([])
    expect(stale.state).toBe(stored.state)

    const current = reduceNotificationInbox(stored.state, {
      type: 'dismissed',
      hostId: 'host-a',
      frame: dismissal({ notificationId: 'n-1', notificationEpoch: 'epoch-1', notificationSeq: 4 })
    })
    expect(current.removed.map((item) => item.notificationSeq)).toEqual([4])
    expect(current.state.itemsByHost.get('host-a')).toHaveLength(0)
  })

  it('leaves items from a different epoch alone', () => {
    const first = receive(EMPTY_NOTIFICATION_INBOX, notification({ notificationEpoch: 'epoch-2' }))

    const result = reduceNotificationInbox(first.state, {
      type: 'dismissed',
      hostId: 'host-a',
      frame: dismissal({ notificationEpoch: 'epoch-1', notificationSeq: 9 })
    })

    expect(result.removed).toEqual([])
    expect(result.state).toBe(first.state)
  })

  it('names the delivery to remove through dismissedDelivery', () => {
    const first = receive(EMPTY_NOTIFICATION_INBOX, notification({ notificationId: 'n-1', notificationSeq: 4 }))

    const result = reduceNotificationInbox(first.state, {
      type: 'dismissed',
      hostId: 'host-a',
      frame: dismissal({
        notificationId: 'other',
        dismissedDelivery: { notificationId: 'n-1', notificationEpoch: 'epoch-1', notificationSeq: 4 }
      })
    })

    expect(result.removed).toHaveLength(1)
    expect(result.state.itemsByHost.get('host-a')).toHaveLength(0)
  })

  it('returns the same state when the host has nothing to dismiss', () => {
    const result = reduceNotificationInbox(EMPTY_NOTIFICATION_INBOX, {
      type: 'dismissed',
      hostId: 'host-a',
      frame: dismissal()
    })
    expect(result.state).toBe(EMPTY_NOTIFICATION_INBOX)
    expect(result.removed).toEqual([])
  })
})
