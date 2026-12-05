import { expect } from '@stablyai/playwright-test'
import type { PairedMobileClient, PairedMobileSocket } from './paired-mobile-client'
import {
  buildLivePanes,
  paneDotStates,
  type LivePanes
} from '../../../mobile/src/machine-page/machine-live-panes'
import {
  harnessChips,
  historySessions,
  type HarnessChip,
  type HistorySession
} from '../../../mobile/src/machine-page/machine-history'
import {
  machineCatalogSchema,
  machineTerminalListSchema
} from '../../../mobile/src/machine-page/machine-page-reply-schema'

export type MachinePageLists = {
  live: LivePanes
  notRunning: HistorySession[]
  chips: HarnessChip[]
}

async function request(
  socket: PairedMobileSocket,
  id: string,
  method: string,
  params: unknown
): Promise<unknown> {
  socket.send(id, method, params)
  await expect
    .poll(() => socket.frames.some((frame) => frame.id === id), { timeout: 30_000 })
    .toBe(true)
  const frame = socket.frames.find((candidate) => candidate.id === id)
  if (!frame?.ok) {
    throw new Error(`${method} was refused: ${frame?.error?.code ?? 'no reply'}`)
  }
  return frame.result
}

// The two lists the machine page shows, read the way the page reads them: terminal.list and worktree.ps over the phone's socket.
export async function readMachinePageLists(
  phone: PairedMobileClient,
  now = Date.now()
): Promise<MachinePageLists> {
  const socket = await phone.openSocket()
  try {
    const terminals = machineTerminalListSchema.parse(
      await request(socket, 'machine-terminals', 'terminal.list', {})
    ).terminals
    const rows = machineCatalogSchema.parse(
      await request(socket, 'machine-catalog', 'worktree.ps', { limit: 10000 })
    ).worktrees
    const notRunning = historySessions(rows)
    return {
      live: buildLivePanes(terminals, paneDotStates(rows, now)),
      notRunning,
      chips: harnessChips(notRunning)
    }
  } finally {
    socket.close()
  }
}

// A conversation with a live pane is listed live only; it never appears as not running.
export function expectListsApart(lists: MachinePageLists): void {
  const liveWorktrees = new Set(lists.live.agents.map((pane) => pane.worktreeId))
  for (const shell of lists.live.shells) {
    liveWorktrees.add(shell.worktreeId)
  }
  expect(lists.notRunning.filter((session) => liveWorktrees.has(session.worktreeId))).toEqual([])
}

// Agents come first, working before waiting before idle.
export function expectAgentsSorted(lists: MachinePageLists): void {
  const rank = { working: 0, waiting: 1, idle: 2 } as const
  const ranks = lists.live.agents.map((pane) => rank[pane.state])
  expect([...ranks].sort((a, b) => a - b)).toEqual(ranks)
}
