import { useMemo } from 'react'
import { useNow } from '../hooks/use-now'
import type { RpcClient } from '../transport/rpc-client'
import { machineCatalogRead, machineTerminalListRead } from './machine-page-operations'
import { buildLivePanes, paneDotStates, type LivePanes } from './machine-live-panes'
import type { MachineTerminalRow, MachineCatalogRow } from './machine-page-reply-schema'
import { useMachinePoll, type MachinePollState } from './use-machine-poll'

type LiveSnapshot = { terminals: MachineTerminalRow[]; catalogRows: MachineCatalogRow[] }

async function loadLiveSnapshot(client: RpcClient): Promise<LiveSnapshot> {
  const [terminalReply, catalogReply] = await Promise.all([
    machineTerminalListRead.request(client, {}),
    machineCatalogRead.request(client, { limit: 10000 })
  ])
  return {
    terminals: machineTerminalListRead.interpret(terminalReply).terminals,
    catalogRows: machineCatalogRead.interpret(catalogReply).worktrees
  }
}

// The machine's live herdr panes: every pane that runs a conversation on this host, agents first.
export function useHerdrPanes(
  hostId: string | undefined
): Omit<MachinePollState<LiveSnapshot>, 'value'> & { panes: LivePanes | null } {
  const poll = useMachinePoll(hostId, loadLiveSnapshot)
  const now = useNow(10_000)
  const panes = useMemo(
    () =>
      poll.value
        ? buildLivePanes(poll.value.terminals, paneDotStates(poll.value.catalogRows, now))
        : null,
    [poll.value, now]
  )
  return {
    status: poll.status,
    syncedAt: poll.syncedAt,
    errorMessage: poll.errorMessage,
    refresh: poll.refresh,
    panes
  }
}
