import * as Notifications from 'expo-notifications'
import { DESKTOP_NOTIFICATION_CHANNEL_ID } from './desktop-notification-channel'
import { getNotificationPermissionState } from './notification-permissions'
import {
  desktopOsNotificationContent,
  desktopOsNotificationIdentifier
} from './notification-inbox-os-payload'
import type { NotificationInboxItem } from './notification-inbox-reducer'

// Socket frames must not prompt: presenting is allowed only when the user already granted permission.
export async function presentDesktopOsNotification(
  hostId: string,
  item: NotificationInboxItem
): Promise<void> {
  const permission = await getNotificationPermissionState()
  if (!permission.granted) {
    return
  }
  const content = desktopOsNotificationContent(hostId, item)
  if (content === null) {
    return
  }
  await Notifications.scheduleNotificationAsync({
    identifier: desktopOsNotificationIdentifier(hostId, item.key),
    content: { ...content, sound: 'default' },
    trigger: { channelId: DESKTOP_NOTIFICATION_CHANNEL_ID }
  })
}

export async function dismissDesktopOsNotification(
  hostId: string,
  item: NotificationInboxItem
): Promise<void> {
  await Notifications.dismissNotificationAsync(desktopOsNotificationIdentifier(hostId, item.key))
}
