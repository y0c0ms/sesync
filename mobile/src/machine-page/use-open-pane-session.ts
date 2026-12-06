import { useCallback } from 'react'
import { mobileSessionRouteTarget } from '../session/mobile-session-route'
import { useHostClient } from '../transport/host-client-hooks'
import { livePaneTab } from './machine-live-panes'
import { machineSessionTabsRead } from './machine-page-operations'
import { useOpenMachineRoute } from './use-open-machine-route'

export type OpenPaneSessionResult = { ok: true } | { ok: false; error: string }

// Opens the session on the pane's own tab: the pane key names the tab, and the session screen selects it.
export function useOpenPaneSession(
  hostId: string
): (worktreeId: string, handle: string, warning?: string) => Promise<OpenPaneSessionResult> {
  const { client, state: connState } = useHostClient(hostId)
  const openMachineRoute = useOpenMachineRoute()

  return useCallback(
    async (
      worktreeId: string,
      handle: string,
      warning?: string
    ): Promise<OpenPaneSessionResult> => {
      if (!client || connState !== 'connected') {
        return { ok: false, error: 'This machine is offline.' }
      }
      try {
        const tabs = machineSessionTabsRead.interpret(
          await machineSessionTabsRead.request(client, { worktree: `id:${worktreeId}` })
        ).tabs
        const pane = livePaneTab(tabs, handle)
        if (pane === null) {
          return { ok: false, error: 'That pane has closed.' }
        }
        openMachineRoute(
          mobileSessionRouteTarget({
            hostId,
            worktreeId,
            paneKey: pane.paneKey,
            ...(warning === undefined ? {} : { warning })
          })
        )
        return { ok: true }
      } catch (error) {
        return {
          ok: false,
          error: error instanceof Error ? error.message : 'Could not open the pane.'
        }
      }
    },
    [client, connState, hostId, openMachineRoute]
  )
}
