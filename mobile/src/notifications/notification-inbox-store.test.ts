import { describe, expect, it, vi } from 'vitest'
import { createNotificationInboxStore } from './notification-inbox-store'

const notificationFrame = {
  type: 'notification',
  source: 'agent-task-complete',
  title: 'Agent finished',
  body: 'Refactor done',
  worktreeId: 'repo-1::/work/a',
  notificationId: 'n-1',
  notificationEpoch: 'epoch-1',
  notificationSeq: 1,
  agentState: 'done'
}

describe('notification inbox store', () => {
  it('appends a valid notification frame once and notifies subscribers', () => {
    const store = createNotificationInboxStore()
    const listener = vi.fn()
    store.subscribe(listener)

    const added = store.receiveNotification('host-a', notificationFrame, 1000)
    const repeat = store.receiveNotification('host-a', notificationFrame, 2000)

    expect(added?.title).toBe('Agent finished')
    expect(added?.receivedAt).toBe(1000)
    expect(repeat).toBeNull()
    expect(store.getItems('host-a')).toHaveLength(1)
    expect(listener).toHaveBeenCalledTimes(1)
  })

  it('ignores an invalid frame without touching state or subscribers', () => {
    const store = createNotificationInboxStore()
    const listener = vi.fn()
    store.subscribe(listener)

    expect(store.receiveNotification('host-a', { ...notificationFrame, title: 7 }, 1000)).toBeNull()
    expect(store.getItems('host-a')).toEqual([])
    expect(listener).not.toHaveBeenCalled()
  })

  it('removes the matching item on a dismiss frame and returns what it removed', () => {
    const store = createNotificationInboxStore()
    store.receiveNotification('host-a', notificationFrame, 1000)
    const listener = vi.fn()
    store.subscribe(listener)

    const removed = store.receiveDismissal('host-a', {
      type: 'dismiss',
      notificationId: 'n-1',
      notificationEpoch: 'epoch-1',
      notificationSeq: 1
    })

    expect(removed.map((item) => item.notificationId)).toEqual(['n-1'])
    expect(store.getItems('host-a')).toEqual([])
    expect(listener).toHaveBeenCalledTimes(1)
  })

  it('keeps items on a dismiss frame that matches nothing', () => {
    const store = createNotificationInboxStore()
    store.receiveNotification('host-a', notificationFrame, 1000)
    const listener = vi.fn()
    store.subscribe(listener)

    const removed = store.receiveDismissal('host-b', { type: 'dismiss', notificationId: 'n-1' })

    expect(removed).toEqual([])
    expect(store.getItems('host-a')).toHaveLength(1)
    expect(listener).not.toHaveBeenCalled()
  })

  it('returns no removals for an invalid dismiss frame', () => {
    const store = createNotificationInboxStore()
    store.receiveNotification('host-a', notificationFrame, 1000)

    expect(store.receiveDismissal('host-a', { type: 'dismiss' })).toEqual([])
    expect(store.getItems('host-a')).toHaveLength(1)
  })

  it('stops notifying a subscriber after unsubscribe', () => {
    const store = createNotificationInboxStore()
    const listener = vi.fn()
    const unsubscribe = store.subscribe(listener)
    unsubscribe()

    store.receiveNotification('host-a', notificationFrame, 1000)

    expect(listener).not.toHaveBeenCalled()
  })
})
