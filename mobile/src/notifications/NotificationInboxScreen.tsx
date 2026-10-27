import { useEffect, useState } from 'react'
import { FlatList, Pressable, StyleSheet, Text, View } from 'react-native'
import { colors, radii, spacing, typography } from '../theme/mobile-theme'
import { formatInboxRelativeTime, notificationAgentStateLabel } from './notification-inbox-format'
import type { NotificationInboxItem } from './notification-inbox-reducer'
import { getNotificationNavigationTarget } from './notification-routing'
import { useOpenNotificationRoute } from './use-open-notification-route'
import { useNotificationInboxItems } from './use-notification-inbox-items'

const RELATIVE_TIME_REFRESH_MS = 30_000

export function NotificationInboxScreen({ hostId }: { hostId: string }) {
  const items = useNotificationInboxItems(hostId)
  const openNotificationRoute = useOpenNotificationRoute()
  const [now, setNow] = useState(() => Date.now())

  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), RELATIVE_TIME_REFRESH_MS)
    return () => clearInterval(timer)
  }, [])

  function openItem(item: NotificationInboxItem): void {
    // Items without a worktree have no session to open; they are shown but not tappable.
    if (!item.worktreeId) {
      return
    }
    const target = getNotificationNavigationTarget({
      hostId,
      worktreeId: item.worktreeId,
      paneKey: item.paneKey,
      executionHost: item.executionHost
    })
    if (target) {
      openNotificationRoute(target)
    }
  }

  return (
    <FlatList
      testID="inbox-list"
      data={items}
      keyExtractor={(item) => item.key}
      contentContainerStyle={styles.list}
      ListEmptyComponent={<Text style={styles.empty}>No notifications yet</Text>}
      renderItem={({ item }) => (
        <InboxRow item={item} now={now} onOpen={() => openItem(item)} />
      )}
    />
  )
}

function InboxRow({
  item,
  now,
  onOpen
}: {
  item: NotificationInboxItem
  now: number
  onOpen: () => void
}) {
  const label = notificationAgentStateLabel(item.agentState)
  const tappable = Boolean(item.worktreeId)
  return (
    <Pressable
      testID="inbox-item"
      accessibilityRole="button"
      disabled={!tappable}
      onPress={onOpen}
      style={({ pressed }) => [styles.row, pressed && tappable && styles.rowPressed]}
    >
      <View style={styles.rowHeader}>
        {label === null ? null : <Text style={styles.label}>{label}</Text>}
        <Text style={styles.time}>{formatInboxRelativeTime(item.receivedAt, now)}</Text>
      </View>
      <Text style={styles.title}>{item.title}</Text>
      {item.body.length > 0 ? <Text style={styles.body}>{item.body}</Text> : null}
    </Pressable>
  )
}

const styles = StyleSheet.create({
  list: {
    padding: spacing.md,
    gap: spacing.sm
  },
  empty: {
    marginTop: spacing.xl,
    textAlign: 'center',
    fontSize: typography.bodySize,
    color: colors.textMuted
  },
  row: {
    backgroundColor: colors.bgPanel,
    borderColor: colors.borderSubtle,
    borderWidth: 1,
    borderRadius: radii.row,
    padding: spacing.md,
    gap: spacing.xs
  },
  rowPressed: {
    opacity: 0.7
  },
  rowHeader: {
    flexDirection: 'row',
    justifyContent: 'space-between',
    alignItems: 'center'
  },
  label: {
    fontSize: typography.metaSize,
    fontWeight: '600',
    color: colors.statusAmber
  },
  time: {
    fontSize: typography.metaSize,
    color: colors.textMuted
  },
  title: {
    fontSize: typography.bodySize,
    fontWeight: '600',
    color: colors.textPrimary
  },
  body: {
    fontSize: typography.bodySize,
    color: colors.textSecondary
  }
})
