import { useCallback } from 'react'
import { activateMobileSessionTab } from '../session/mobile-session-tab-activation'
import { mobileSessionRouteTarget } from '../session/mobile-session-route'
import { useHostClient } from '../transport/host-client-hooks'
import { livePaneTab } from './machine-live-panes'
import { machineSessionTabsRead } from './machine-page-operations'
import { useOpenMachineRoute } from './use-open-machine-route'
import type { LivePaneTarget } from './machine-live-section'

export type OpenLivePaneResult = { ok: true } | { ok: false; error: string }

// Selects the pane's tab on the host before opening the session: the session screen shows the host's active tab.
export function useOpenLivePane(
  hostId: string
): (target: LivePaneTarget) => Promise<OpenLivePaneResult> {
  const { client, state: connState } = useHostClient(hostId)
  const openMachineRoute = useOpenMachineRoute()

  return useCallback(
    async (target: LivePaneTarget): Promise<OpenLivePaneResult> => {
      if (!client || connState !== 'connected') {
        return { ok: false, error: 'This machine is offline.' }
      }
      const worktree = `id:${target.worktreeId}`
      try {
        const tabs = machineSessionTabsRead.interpret(
          await machineSessionTabsRead.request(client, { worktree })
        ).tabs
        const pane = livePaneTab(tabs, target.handle)
        if (pane === null) {
          return { ok: false, error: 'That pane has closed.' }
        }
        const activated = await activateMobileSessionTab(client, {
          worktree,
          tabId: pane.tabId,
          leafId: pane.leafId,
          notifyClients: false,
          navigation: 'caller',
          intent: 'user'
        })
        if (!activated.ok) {
          return { ok: false, error: activated.error.message }
        }
        openMachineRoute(
          mobileSessionRouteTarget({
            hostId,
            worktreeId: target.worktreeId,
            paneKey: pane.paneKey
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
