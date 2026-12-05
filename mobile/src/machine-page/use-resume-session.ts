import { useCallback, useState } from 'react'
import { isTuiAgent } from '../../../src/shared/tui-agent-config'
import { requestMobileSessionTerminalCreate } from '../session/mobile-session-terminal-create-request'
import { sessionTabCreateTerminal } from '../session/mobile-session-write-operations'
import { useHostClient } from '../transport/host-client-hooks'
import { harnessLabel } from './machine-harness-label'
import type { HistorySession } from './machine-history'

export type ResumeResult = { ok: true; handle: string } | { ok: false; error: string }

// Resuming opens the conversation's own worktree with its harness, the same create the app's empty session screen sends.
export function useResumeSession(hostId: string | undefined): {
  resume: (session: HistorySession) => Promise<ResumeResult>
  resumingWorktreeId: string | null
} {
  const { client, state: connState } = useHostClient(hostId)
  const [resumingWorktreeId, setResumingWorktreeId] = useState<string | null>(null)

  const resume = useCallback(
    async (session: HistorySession): Promise<ResumeResult> => {
      if (!client || connState !== 'connected') {
        return { ok: false, error: 'This machine is offline.' }
      }
      if (!isTuiAgent(session.harness)) {
        return {
          ok: false,
          error: `${harnessLabel(session.harness)} sessions cannot be resumed from the phone yet.`
        }
      }
      setResumingWorktreeId(session.worktreeId)
      try {
        const clientMutationId = `machine-resume:${Date.now().toString(36)}-${Math.random()
          .toString(36)
          .slice(2, 10)}`
        const tab = sessionTabCreateTerminal.interpret(
          await requestMobileSessionTerminalCreate({
            client,
            worktreeId: session.worktreeId,
            clientMutationId,
            agent: session.harness
          })
        )
        return { ok: true, handle: tab.terminal ?? tab.id }
      } catch (error) {
        return {
          ok: false,
          error: error instanceof Error ? error.message : 'Could not resume the session.'
        }
      } finally {
        setResumingWorktreeId(null)
      }
    },
    [client, connState]
  )

  return { resume, resumingWorktreeId }
}
