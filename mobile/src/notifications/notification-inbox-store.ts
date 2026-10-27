import { parseDesktopDismissFrame, parseDesktopNotificationFrame } from './notification-inbox-frame'
import {
  EMPTY_NOTIFICATION_INBOX,
  reduceNotificationInbox,
  type NotificationInboxItem,
  type NotificationInboxState
} from './notification-inbox-reducer'

const EMPTY_ITEMS: readonly NotificationInboxItem[] = []

export type NotificationInboxStore = Readonly<{
  subscribe: (listener: () => void) => () => void
  getItems: (hostId: string) => readonly NotificationInboxItem[]
  // Returns the appended item, or null when the frame was invalid or a duplicate.
  receiveNotification: (
    hostId: string,
    raw: unknown,
    receivedAt: number
  ) => NotificationInboxItem | null
  // Returns the items the dismissal removed; callers use them to retire OS copies.
  receiveDismissal: (hostId: string, raw: unknown) => readonly NotificationInboxItem[]
}>

// Process-lifetime, in memory: the inbox is a session view, not a persisted history.
export function createNotificationInboxStore(): NotificationInboxStore {
  let state: NotificationInboxState = EMPTY_NOTIFICATION_INBOX
  const listeners = new Set<() => void>()

  function commit(next: NotificationInboxState): void {
    state = next
    for (const listener of [...listeners]) {
      listener()
    }
  }

  return {
    subscribe(listener) {
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
      }
    },
    getItems(hostId) {
      return state.itemsByHost.get(hostId) ?? EMPTY_ITEMS
    },
    receiveNotification(hostId, raw, receivedAt) {
      const frame = parseDesktopNotificationFrame(raw)
      if (frame === null) {
        return null
      }
      const reduction = reduceNotificationInbox(state, {
        type: 'received',
        hostId,
        frame,
        receivedAt
      })
      if (reduction.state !== state) {
        commit(reduction.state)
      }
      return reduction.added
    },
    receiveDismissal(hostId, raw) {
      const frame = parseDesktopDismissFrame(raw)
      if (frame === null) {
        return EMPTY_ITEMS
      }
      const reduction = reduceNotificationInbox(state, { type: 'dismissed', hostId, frame })
      if (reduction.state !== state) {
        commit(reduction.state)
      }
      return reduction.removed
    }
  }
}

export const notificationInbox = createNotificationInboxStore()
