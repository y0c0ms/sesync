import { z } from 'zod'
import { AGENT_STATUS_STATES } from '../../../src/shared/agent-status-types'
import { salvagingArray } from '../../../src/shared/zod-salvage'

// Rows are salvaged one by one: a malformed conversation or pane drops itself, not the whole machine list.
const machineTerminalRowSchema = z.looseObject({
  handle: z.string().min(1),
  title: z.string(),
  worktreeId: z.string().min(1),
  worktreePath: z.string(),
  agentIdentity: z.string().min(1).optional()
})

export const machineTerminalListSchema = z.looseObject({
  terminals: salvagingArray(machineTerminalRowSchema)
})

const machineAgentRowSchema = z.looseObject({
  paneKey: z.string().min(1),
  state: z.enum(AGENT_STATUS_STATES),
  interrupted: z.boolean().catch(false),
  workingMode: z.literal('monitoring').optional().catch(undefined),
  stateStartedAt: z.number(),
  updatedAt: z.number()
})

const machineCatalogRowSchema = z.looseObject({
  worktreeId: z.string().min(1),
  repoId: z.string(),
  path: z.string(),
  displayName: z.string(),
  isArchived: z.boolean().catch(false),
  lastActivityAt: z.number().optional().catch(undefined),
  liveTerminalCount: z.number().catch(0),
  conversationAgent: z.string().nullable().optional().catch(undefined),
  // Read when the host omits conversationAgent; the harness id the conversation resumes in.
  harness: z.string().nullable().optional().catch(undefined),
  agents: salvagingArray(machineAgentRowSchema).catch([])
})

// Only terminal tabs name a pane; a tab with no leaf cannot be selected by pane key.
const machineSessionTabSchema = z.looseObject({
  type: z.string(),
  id: z.string().min(1),
  parentTabId: z.string().optional().catch(undefined),
  leafId: z.string().optional().catch(undefined),
  terminal: z.string().nullable().catch(null),
  isActive: z.boolean().catch(false)
})

export const machineSessionTabsSchema = z.looseObject({
  tabs: salvagingArray(machineSessionTabSchema)
})

const machineRepoRowSchema = z.looseObject({
  id: z.string().min(1),
  displayName: z.string(),
  path: z.string()
})

export const machineRepoListSchema = z.looseObject({
  repos: salvagingArray(machineRepoRowSchema)
})

export const machineCatalogSchema = z.looseObject({
  worktrees: salvagingArray(machineCatalogRowSchema)
})

export type MachineCatalogRow = z.output<typeof machineCatalogRowSchema>
export type MachineAgentRow = z.output<typeof machineAgentRowSchema>
export type MachineTerminalRow = z.output<typeof machineTerminalRowSchema>
export type MachineRepoRow = z.output<typeof machineRepoRowSchema>
export type MachineSessionTabRow = z.output<typeof machineSessionTabSchema>
