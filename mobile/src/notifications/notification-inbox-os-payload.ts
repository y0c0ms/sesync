import type { NotificationInboxItem } from './notification-inbox-reducer'

export type DesktopOsNotificationContent = Readonly<{
  title: string
  body: string
  // Keys match getNotificationNavigationTarget, so a tap on the OS notification routes like an inbox tap.
  data: Readonly<Record<string, string>>
}>

// Null when there is nothing to show: an empty OS notification would be a blank tray row.
export function desktopOsNotificationContent(
  hostId: string,
  item: NotificationInboxItem
): DesktopOsNotificationContent | null {
  if (item.title.length === 0 && item.body.length === 0) {
    return null
  }
  const data: Record<string, string> = { hostId }
  if (item.worktreeId) {
    data.worktreeId = item.worktreeId
  }
  if (item.paneKey) {
    data.paneKey = item.paneKey
  }
  if (item.executionHost) {
    data.executionHost = item.executionHost
  }
  return { title: item.title, body: item.body, data }
}

// Stable per host and item key, so a later dismissal can find the OS copy it scheduled.
export function desktopOsNotificationIdentifier(hostId: string, itemKey: string): string {
  return `orca-desktop:${hostId}:${itemKey}`
}
