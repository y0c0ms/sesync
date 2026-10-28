import type { TuiAgent } from '../../../src/shared/tui-agent'
import type { ConnectionState } from '../transport/types'

export type MobileSessionEmptyStateAction =
  | { kind: 'resume'; agent: TuiAgent; disabled: boolean }
  | { kind: 'picker'; disabled: boolean }

// A conversation's harness resumes in herdr; without one (older host, project-level) the new-tab picker stays.
export function resolveMobileSessionEmptyStateAction(args: {
  conversationAgent: string | null | undefined
  connState: ConnectionState
  createTabBusy: boolean
}): MobileSessionEmptyStateAction {
  const disabled = args.createTabBusy || args.connState !== 'connected'
  const agent = args.conversationAgent?.trim()
  if (!agent) {
    return { kind: 'picker', disabled }
  }
  // oxlint-disable-next-line typescript/consistent-type-assertions -- SAFETY: the host resolves this id against the conversation's own harness; the resume path forwards it and never reads it as a built-in TuiAgent.
  return { kind: 'resume', agent: agent as TuiAgent, disabled }
}
