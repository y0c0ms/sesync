import { useSyncExternalStore } from 'react'
import { notificationInbox } from './notification-inbox-store'

export function useNotificationInboxItems(hostId: string) {
  return useSyncExternalStore(notificationInbox.subscribe, () => notificationInbox.getItems(hostId))
}
