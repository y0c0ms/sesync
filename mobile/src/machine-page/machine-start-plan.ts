import { MAX_PROMPT_BYTES } from '../../../src/shared/rpc-contract/agent-session-params'
import type { TuiAgent } from '../../../src/shared/tui-agent'

export const START_HARNESSES = ['spidair', 'opencode', 'omp', 'claude', 'pi', 'shell'] as const
export type StartHarness = (typeof START_HARNESSES)[number]

export type StartFolder = { worktreeId: string; path: string }

export type StartAgentInput = {
  harness: StartHarness
  folder: StartFolder
  prompt: string
}

export type StartAgentPlan = {
  /** The folder's worktree id, as the host names it. */
  worktreeId: string
  /** The host agent kind to start; absent for a shell, which takes typed lines instead. */
  agent?: TuiAgent
  /** Typed into the new pane as soon as it opens, one line each, in order. */
  startupLines: string[]
  /** Typed once the agent in the pane reports ready; null when there is no first prompt. */
  promptLine: string | null
}

export type StartAgentPlanResult = { ok: true; plan: StartAgentPlan } | { ok: false; error: string }

// The host starts these as agents; spidair has no host agent kind yet, so a shell types its command.
const HOST_AGENT_BY_HARNESS: Partial<Record<StartHarness, TuiAgent>> = {
  opencode: 'opencode',
  omp: 'omp',
  claude: 'claude',
  pi: 'pi'
}

const SPIDAIR_COMMAND = 'spidair'

// A folder is a project the host lists; the path must be absolute so the host never resolves it against its own cwd.
export function planStartAgent(input: StartAgentInput): StartAgentPlanResult {
  const worktreeId = input.folder.worktreeId.trim()
  if (worktreeId === '') {
    return { ok: false, error: 'Choose a folder on this machine.' }
  }
  if (!/^(\/|[A-Za-z]:[\\/])/.test(input.folder.path)) {
    return { ok: false, error: 'The folder path must be absolute.' }
  }
  const prompt = input.prompt.trim()
  if (prompt !== '' && input.harness === 'shell') {
    return { ok: false, error: 'A shell takes no first prompt.' }
  }
  if (/\p{Cc}/u.test(prompt)) {
    return { ok: false, error: 'The first prompt must be one line.' }
  }
  // Hermes has no Buffer; TextEncoder is the byte count the phone runtime provides.
  if (new TextEncoder().encode(prompt).byteLength > MAX_PROMPT_BYTES) {
    return { ok: false, error: 'The first prompt is too large.' }
  }
  const agent = HOST_AGENT_BY_HARNESS[input.harness]
  const startupLines = input.harness === 'spidair' ? [SPIDAIR_COMMAND] : []
  return {
    ok: true,
    plan: {
      worktreeId,
      ...(agent === undefined ? {} : { agent }),
      startupLines,
      promptLine: prompt === '' ? null : prompt
    }
  }
}
