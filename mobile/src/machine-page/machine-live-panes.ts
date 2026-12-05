import type { AgentDotState } from '../worktree/agent-row-display'
import { agentDotState } from '../worktree/agent-row-display'
import { folderLabel } from './machine-folder-label'
import type { MachineCatalogRow, MachineTerminalRow } from './machine-page-reply-schema'

export type LivePaneState = 'working' | 'waiting' | 'idle'

export type LiveAgentPane = {
  handle: string
  harness: string
  title: string
  folder: string
  folderPath: string
  state: LivePaneState
}

export type LiveShellPane = {
  handle: string
  title: string
  folder: string
  folderPath: string
}

export type LivePanes = {
  agents: LiveAgentPane[]
  shells: LiveShellPane[]
}

const STATE_RANK: Record<LivePaneState, number> = { working: 0, waiting: 1, idle: 2 }

// Blocked and waiting both need the operator's attention; every other settled state reads as idle.
export function livePaneState(dot: AgentDotState): LivePaneState {
  switch (dot) {
    case 'working':
    case 'monitoring':
      return 'working'
    case 'blocked':
    case 'waiting':
      return 'waiting'
    case 'done':
    case 'idle':
    case 'interrupted':
    case 'failed':
    case 'unconfirmed':
      return 'idle'
  }
}

// A pane's agent dot state comes from its agent row in the conversation catalog, keyed by the pane handle.
export function paneDotStates(
  rows: readonly MachineCatalogRow[],
  now: number
): Map<string, AgentDotState> {
  const states = new Map<string, AgentDotState>()
  for (const row of rows) {
    for (const agent of row.agents) {
      states.set(agent.paneKey, agentDotState(agent, now))
    }
  }
  return states
}
// A pane without an agent identity is a plain shell; those fold into one row on the page.
export function buildLivePanes(
  terminals: readonly MachineTerminalRow[],
  dotStateByHandle: ReadonlyMap<string, AgentDotState>
): LivePanes {
  const agents: LiveAgentPane[] = []
  const shells: LiveShellPane[] = []
  for (const terminal of terminals) {
    const folder = folderLabel(terminal.worktreePath)
    if (terminal.agentIdentity === undefined) {
      shells.push({
        handle: terminal.handle,
        title: terminal.title,
        folder,
        folderPath: terminal.worktreePath
      })
      continue
    }
    agents.push({
      handle: terminal.handle,
      harness: terminal.agentIdentity,
      title: terminal.title,
      folder,
      folderPath: terminal.worktreePath,
      state: livePaneState(dotStateByHandle.get(terminal.handle) ?? 'idle')
    })
  }
  agents.sort(
    (a, b) =>
      STATE_RANK[a.state] - STATE_RANK[b.state] ||
      a.title.localeCompare(b.title) ||
      a.handle.localeCompare(b.handle)
  )
  shells.sort(
    (a, b) => a.folderPath.localeCompare(b.folderPath) || a.handle.localeCompare(b.handle)
  )
  return { agents, shells }
}
