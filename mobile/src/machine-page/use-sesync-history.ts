import { useMemo } from 'react'
import { useNow } from '../hooks/use-now'
import type { RpcClient } from '../transport/rpc-client'
import { machineCatalogRead } from './machine-page-operations'
import type { MachineCatalogRow } from './machine-page-reply-schema'
import {
  filterHistory,
  harnessChips,
  historyListItems,
  historySessions,
  type HarnessChip,
  type HistoryListItem,
  type HistorySession
} from './machine-history'
import { useMachinePoll, type MachinePollState } from './use-machine-poll'

async function loadCatalogRows(client: RpcClient): Promise<MachineCatalogRow[]> {
  const reply = await machineCatalogRead.request(client, { limit: 10000 })
  return machineCatalogRead.interpret(reply).worktrees
}

export type SesyncHistoryState = Omit<MachinePollState<MachineCatalogRow[]>, 'value'> & {
  /** Chips for every harness with not-live sessions, counted before the harness and query filters. */
  chips: HarnessChip[]
  /** The harness shown: the requested one when it has sessions, else the first chip. */
  selectedHarness: string | null
  sessions: HistorySession[]
  items: HistoryListItem[]
}

// Not-live conversations of this machine, newest first, filtered by harness and a title/folder query.
export function useSesyncHistory(
  hostId: string | undefined,
  harness: string | null,
  query: string
): SesyncHistoryState {
  const poll = useMachinePoll(hostId, loadCatalogRows)
  const now = useNow(60_000)
  const all = useMemo(() => (poll.value ? historySessions(poll.value) : null), [poll.value])
  const chips = useMemo(() => (all ? harnessChips(all) : []), [all])
  const selectedHarness =
    harness !== null && chips.some((chip) => chip.harness === harness)
      ? harness
      : (chips[0]?.harness ?? null)
  const sessions = useMemo(
    () =>
      all && selectedHarness !== null
        ? filterHistory(all, { harness: selectedHarness, query })
        : [],
    [all, selectedHarness, query]
  )
  const items = useMemo(() => historyListItems(sessions, new Date(now)), [sessions, now])
  return {
    status: poll.status,
    syncedAt: poll.syncedAt,
    errorMessage: poll.errorMessage,
    refresh: poll.refresh,
    chips,
    selectedHarness,
    sessions,
    items
  }
}
