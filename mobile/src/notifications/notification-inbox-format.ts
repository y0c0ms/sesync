import type { AgentStatusState } from '../../../src/shared/agent-status-types'

// Only done and blocked are desktop notification states; any other state gets no label rather than a guessed one.
export function notificationAgentStateLabel(state: AgentStatusState | undefined): string | null {
  if (state === 'done') {
    return 'Finished'
  }
  if (state === 'blocked') {
    return 'Needs input'
  }
  return null
}

// Measure against the phone's own clock: the host's emittedAt is on another clock and may be skewed.
export function formatInboxRelativeTime(receivedAt: number, now: number): string {
  const seconds = Math.max(0, Math.floor((now - receivedAt) / 1000))
  if (seconds < 60) {
    return 'just now'
  }
  const minutes = Math.floor(seconds / 60)
  if (minutes < 60) {
    return `${minutes}m ago`
  }
  const hours = Math.floor(minutes / 60)
  if (hours < 24) {
    return `${hours}h ago`
  }
  return `${Math.floor(hours / 24)}d ago`
}
