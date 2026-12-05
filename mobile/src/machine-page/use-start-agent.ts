import { useCallback, useState } from 'react'
import type { RpcClient } from '../transport/rpc-client'
import { useHostClient } from '../transport/host-client-hooks'
import { requestMobileSessionTerminalCreate } from '../session/mobile-session-terminal-create-request'
import { sessionTabCreateTerminal } from '../session/mobile-session-write-operations'
import { machineCatalogRead, machineTerminalSend } from './machine-page-operations'
import { waitForPaneAgentReady } from './machine-agent-readiness'
import { planStartAgent, type StartAgentInput } from './machine-start-plan'

export type StartAgentResult = { ok: true; handle: string } | { ok: false; error: string }

// Opens a host terminal tab in the folder, starts the agent there, types its startup lines, then sends the first prompt once the agent is ready.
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
      const { worktreeId, agent, startupLines, promptLine } = planned.plan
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
        await typeLine(client, handle, startupLines)
        if (promptLine !== null) {
          const ready = await waitForPaneAgentReady({
            readRows: async () =>
              machineCatalogRead.interpret(
                await machineCatalogRead.request(client, { limit: 10000 })
              ).worktrees,
            handle
          })
          if (!ready) {
            return {
              ok: false,
              error:
                'The agent did not report ready within 20 seconds, so the first prompt was not sent. The pane is open.'
            }
          }
          await typeLine(client, handle, [promptLine])
        }
        return { ok: true, handle }
      } catch (error) {
        return {
          ok: false,
          error:
            error instanceof Error && error.message !== ''
              ? error.message
              : 'Could not start the agent.'
        }
      } finally {
        setBusy(false)
      }
    },
    [client, connState]
  )

  return { start, busy }
}

async function typeLine(
  client: RpcClient,
  handle: string,
  lines: readonly string[]
): Promise<void> {
  for (const line of lines) {
    machineTerminalSend.interpret(
      await machineTerminalSend.request(client, { terminal: handle, text: line, enter: true })
    )
  }
}
