import type { MachineCatalogRow } from './machine-page-reply-schema'

export const AGENT_READY_TIMEOUT_MS = 20_000
export const AGENT_READY_POLL_MS = 1_000

// The host reports an agent it cannot classify as waiting, so a settled agent in a pane reads waiting; working or blocked is not ready.
export function paneAgentReady(rows: readonly MachineCatalogRow[], handle: string): boolean {
  return rows.some((row) =>
    row.agents.some((agent) => agent.paneKey === handle && agent.state === 'waiting')
  )
}

// Polls the host's catalog until the pane's agent is ready; false when it is still not ready at the timeout.
export async function waitForPaneAgentReady(args: {
  readRows: () => Promise<readonly MachineCatalogRow[]>
  handle: string
  timeoutMs?: number
  pollMs?: number
  now?: () => number
  sleep?: (ms: number) => Promise<void>
}): Promise<boolean> {
  const timeoutMs = args.timeoutMs ?? AGENT_READY_TIMEOUT_MS
  const pollMs = args.pollMs ?? AGENT_READY_POLL_MS
  const now = args.now ?? Date.now
  const sleep = args.sleep ?? defaultSleep
  const started = now()
  let rows = await args.readRows()
  while (!paneAgentReady(rows, args.handle)) {
    if (now() - started >= timeoutMs) {
      return false
    }
    await sleep(pollMs)
    rows = await args.readRows()
  }
  return true
}

function defaultSleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms))
}
