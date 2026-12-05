import { useCallback, useState } from 'react'
import { useHostClient } from '../transport/host-client-hooks'
import { requestMobileSessionTerminalCreate } from '../session/mobile-session-terminal-create-request'
import { sessionTabCreateTerminal } from '../session/mobile-session-write-operations'
import { machineTerminalSend } from './machine-page-operations'
import { planStartAgent, type StartAgentInput } from './machine-start-plan'

export type StartAgentResult = { ok: true; handle: string } | { ok: false; error: string }

// Opens a host terminal tab in the folder, starts the agent there, then types any lines the plan names.
export function useStartAgent(hostId: string | undefined): {
  start: (input: StartAgentInput) => Promise<StartAgentResult>
  busy: boolean
} {
  const { client, state: connState } = useHostClient(hostId)
  const [busy, setBusy] = useState(false)

  const start = useCallback(
    async (input: StartAgentInput): Promise<StartAgentResult> => {
      if (!client || connState !== 'connected') {
        return { ok: false, error: 'This machine is offline.' }
      }
      const planned = planStartAgent(input)
      if (!planned.ok) {
        return planned
      }
      const { worktreeId, agent, typedLines } = planned.plan
      setBusy(true)
      try {
        const clientMutationId = `machine-start:${Date.now().toString(36)}-${Math.random()
          .toString(36)
          .slice(2, 10)}`
        const created = sessionTabCreateTerminal.interpret(
          await requestMobileSessionTerminalCreate({
            client,
            worktreeId,
            clientMutationId,
            ...(agent === undefined ? {} : { agent })
          })
        )
        const handle = created.terminal ?? created.id
        for (const line of typedLines) {
          machineTerminalSend.interpret(
            await machineTerminalSend.request(client, { terminal: handle, text: line, enter: true })
          )
        }
        return { ok: true, handle }
      } catch (error) {
        return {
          ok: false,
          error: error instanceof Error ? error.message : 'Could not start the agent.'
        }
      } finally {
        setBusy(false)
      }
    },
    [client, connState]
  )

  return { start, busy }
}
