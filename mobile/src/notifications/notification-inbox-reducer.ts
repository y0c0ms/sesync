import type { AgentStatusState } from '../../../src/shared/agent-status-types'
import type { DesktopDismissFrame, DesktopNotificationFrame } from './notification-inbox-frame'

export const NOTIFICATION_INBOX_CAP = 200

export type NotificationInboxItem = Readonly<{
  // Dedupe identity (or a local fallback for frames with no identity); also the React list key.
  key: string
  notificationId: string | undefined
  notificationEpoch: string | undefined
  notificationSeq: number | undefined
  source: string
  title: string
  body: string
  worktreeId: string | undefined
  paneKey: string | undefined
  executionHost: string | undefined
  agentState: AgentStatusState | undefined
  receivedAt: number
}>

export type NotificationInboxState = Readonly<{
  itemsByHost: ReadonlyMap<string, readonly NotificationInboxItem[]>
  unkeyedCount: number
}>

export const EMPTY_NOTIFICATION_INBOX: NotificationInboxState = {
  itemsByHost: new Map(),
  unkeyedCount: 0
}

export type NotificationInboxAction =
  | { type: 'received'; hostId: string; frame: DesktopNotificationFrame; receivedAt: number }
  | { type: 'dismissed'; hostId: string; frame: DesktopDismissFrame }

export type NotificationInboxReduction = Readonly<{
  state: NotificationInboxState
  // The item this action appended, or null when it was a duplicate or not an append.
  added: NotificationInboxItem | null
  removed: readonly NotificationInboxItem[]
}>

type DedupeIdentity = Readonly<{
  notificationId?: string
  notificationEpoch?: string
  notificationSeq?: number
}>

// Prefer notificationId+epoch; fall back to seq when either is missing. Frames with neither stay unkeyed and are never deduped.
export function notificationInboxIdentity(frame: DedupeIdentity): string | null {
  if (frame.notificationId !== undefined && frame.notificationEpoch !== undefined) {
    return JSON.stringify(['id', frame.notificationId, frame.notificationEpoch])
  }
  if (frame.notificationSeq !== undefined) {
    return JSON.stringify(['seq', frame.notificationEpoch ?? null, frame.notificationSeq])
  }
  return null
}

type DismissTarget = Readonly<{
  notificationId: string
  notificationEpoch?: string
  notificationSeq?: number
}>

// Without an epoch the dismissal names the notification alone. With an epoch and seq it fences: only the same epoch's items at or below that seq are removed, so a stale dismissal cannot remove a newer notification.
function dismissalMatches(item: NotificationInboxItem, target: DismissTarget): boolean {
  if (item.notificationId !== target.notificationId) {
    return false
  }
  if (target.notificationEpoch === undefined) {
    return true
  }
  if (item.notificationEpoch !== target.notificationEpoch) {
    return false
  }
  if (target.notificationSeq === undefined) {
    return true
  }
  return item.notificationSeq !== undefined && item.notificationSeq <= target.notificationSeq
}

function receive(
  state: NotificationInboxState,
  action: Extract<NotificationInboxAction, { type: 'received' }>
): NotificationInboxReduction {
  const { frame, hostId, receivedAt } = action
  const current = state.itemsByHost.get(hostId) ?? []
  const identity = notificationInboxIdentity(frame)
  if (identity !== null && current.some((item) => item.key === identity)) {
    return { state, added: null, removed: [] }
  }

  const item: NotificationInboxItem = {
    key: identity ?? `unkeyed:${state.unkeyedCount}`,
    notificationId: frame.notificationId,
    notificationEpoch: frame.notificationEpoch,
    notificationSeq: frame.notificationSeq,
    source: frame.source,
    title: frame.title,
    body: frame.body,
    worktreeId: frame.worktreeId,
    paneKey: frame.paneKey,
    executionHost: frame.executionHost,
    agentState: frame.agentState,
    receivedAt
  }
  const itemsByHost = new Map(state.itemsByHost)
  itemsByHost.set(hostId, [item, ...current].slice(0, NOTIFICATION_INBOX_CAP))
  return {
    state: {
      itemsByHost,
      unkeyedCount: identity === null ? state.unkeyedCount + 1 : state.unkeyedCount
    },
    added: item,
    removed: []
  }
}

function dismiss(
  state: NotificationInboxState,
  action: Extract<NotificationInboxAction, { type: 'dismissed' }>
): NotificationInboxReduction {
  const current = state.itemsByHost.get(action.hostId)
  if (!current || current.length === 0) {
    return { state, added: null, removed: [] }
  }
  // Mirror push dismissal: a dismissedDelivery, when present, names the delivery to remove.
  const target: DismissTarget = action.frame.dismissedDelivery ?? action.frame
  const removed = current.filter((item) => dismissalMatches(item, target))
  if (removed.length === 0) {
    return { state, added: null, removed }
  }
  const itemsByHost = new Map(state.itemsByHost)
  itemsByHost.set(
    action.hostId,
    current.filter((item) => !dismissalMatches(item, target))
  )
  return { state: { ...state, itemsByHost }, added: null, removed }
}

// Pure: returns the next state plus what changed, so callers schedule OS delivery only for real appends.
export function reduceNotificationInbox(
  state: NotificationInboxState,
  action: NotificationInboxAction
): NotificationInboxReduction {
  return action.type === 'received' ? receive(state, action) : dismiss(state, action)
}
