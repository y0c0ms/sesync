import type { TuiAgent } from '../../../src/shared/tui-agent'
import type { ConnectionState } from '../transport/types'

export const MOBILE_SESSION_NOT_RUNNING_TITLE = 'Not running in herdr'
export const MOBILE_SESSION_NO_TABS_TITLE = 'No tabs in this session'

export type MobileSessionEmptyStateAction =
  | { kind: 'resume'; agent: TuiAgent; disabled: boolean; title: string }
  | { kind: 'picker'; disabled: boolean; title: string }

// The empty screen (terminal and chat views alike) shows once the host's tab list has loaded with no tabs and the
// screen holds no live handle. A conversation whose herdr tab was closed reaches this once the handle is dropped.
export function showsMobileSessionEmptyState(args: {
  connState: ConnectionState
  terminalsLoaded: boolean
  visibleTabCount: number
  activeHandle: string | null
}): boolean {
  return (
    args.connState === 'connected' &&
    args.terminalsLoaded &&
    args.visibleTabCount === 0 &&
    !args.activeHandle
  )
}

// A conversation's harness resumes in herdr; without one (older host, project-level) the new-tab picker stays.
export function resolveMobileSessionEmptyStateAction(args: {
  conversationAgent: string | null | undefined
  connState: ConnectionState
  createTabBusy: boolean
}): MobileSessionEmptyStateAction {
  const disabled = args.createTabBusy || args.connState !== 'connected'
  const agent = args.conversationAgent?.trim()
  if (!agent) {
    return { kind: 'picker', disabled, title: MOBILE_SESSION_NO_TABS_TITLE }
  }
  // oxlint-disable-next-line typescript/consistent-type-assertions -- SAFETY: the host resolves this id against the conversation's own harness; the resume path forwards it and never reads it as a built-in TuiAgent.
  return {
    kind: 'resume',
    agent: agent as TuiAgent,
    disabled,
    title: MOBILE_SESSION_NOT_RUNNING_TITLE
  }
}
