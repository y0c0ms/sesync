import { describe, expect, it } from 'vitest'
import { parseDesktopDismissFrame, parseDesktopNotificationFrame } from './notification-inbox-frame'

const validNotification = {
  type: 'notification',
  source: 'agent-task-complete',
  title: 'Agent finished',
  body: 'Refactor done',
  worktreeId: 'repo-1::/work/a',
  paneKey: 'pane-1',
  notificationId: 'n-1',
  notificationSeq: 4,
  notificationEpoch: 'epoch-1',
  agentState: 'done',
  emittedAt: 1_700_000_000_000
}

describe('parseDesktopNotificationFrame', () => {
  it('accepts a desktop notification frame and keeps its known fields', () => {
    const frame = parseDesktopNotificationFrame(validNotification)
    expect(frame).toMatchObject({
      title: 'Agent finished',
      body: 'Refactor done',
      worktreeId: 'repo-1::/work/a',
      notificationId: 'n-1',
      notificationSeq: 4,
      notificationEpoch: 'epoch-1',
      agentState: 'done'
    })
  })

  it('accepts additive fields the desktop sends that the inbox does not store', () => {
    const frame = parseDesktopNotificationFrame({
      ...validNotification,
      legacySocketAllowed: true,
      desktopAway: false
    })
    expect(frame).not.toBeNull()
  })

  it('accepts a minimal frame with no identity or worktree', () => {
    const frame = parseDesktopNotificationFrame({
      type: 'notification',
      source: 'test',
      title: 'Hello',
      body: ''
    })
    expect(frame).toMatchObject({ title: 'Hello', body: '' })
    expect(frame?.notificationId).toBeUndefined()
  })

  it.each([
    ['a non-object', 'notification'],
    ['a different type', { ...validNotification, type: 'dismiss' }],
    ['a missing title', { ...validNotification, title: undefined }],
    ['a non-string body', { ...validNotification, body: 42 }],
    ['a non-integer seq', { ...validNotification, notificationSeq: 1.5 }],
    ['a negative seq', { ...validNotification, notificationSeq: -1 }],
    ['a non-string epoch', { ...validNotification, notificationEpoch: 7 }],
    ['an unknown agent state', { ...validNotification, agentState: 'exploded' }],
    ['a non-finite emittedAt', { ...validNotification, emittedAt: Number.NaN }]
  ])('drops a frame with %s', (_label, raw) => {
    expect(parseDesktopNotificationFrame(raw)).toBeNull()
  })
})

describe('parseDesktopDismissFrame', () => {
  it('accepts a dismiss frame with a fence and a dismissedDelivery', () => {
    const frame = parseDesktopDismissFrame({
      type: 'dismiss',
      notificationId: 'n-1',
      notificationSeq: 5,
      notificationEpoch: 'epoch-1',
      dismissedDelivery: { notificationId: 'n-1', notificationEpoch: 'epoch-1', notificationSeq: 4 }
    })
    expect(frame?.dismissedDelivery?.notificationSeq).toBe(4)
  })

  it('drops a dismiss frame without a notificationId', () => {
    expect(parseDesktopDismissFrame({ type: 'dismiss' })).toBeNull()
  })

  it('drops a notification frame passed as a dismiss', () => {
    expect(parseDesktopDismissFrame(validNotification)).toBeNull()
  })
})
