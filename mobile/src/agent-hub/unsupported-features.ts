// Agent Hub: Orca features this bridge cannot serve. Their entry points are hidden, so a tap never ends in a
// wall, a refusal toast or a silent no-op. Set AGENT_HUB_HIDE_UNSUPPORTED to false to restore upstream entry points.
// A feature moves to AGENT_HUB_IMPLEMENTED_FEATURES once the bridge serves its methods; it then stays visible.
// Audit with the bridge method(s) behind each id: agent-hub-notes/orca-feature-audit.md.
export const AGENT_HUB_HIDE_UNSUPPORTED = true

export const AGENT_HUB_FEATURE_IDS = [
  // Host list
  'host.accounts',
  'host.tasks',
  'host.sourceControl',
  'host.cardLayout',
  'worktree.sleep',
  'worktree.pin',
  'worktree.delete',
  'workspace.create',
  // Session
  'session.files',
  'session.sourceControl',
  'session.quickCommands',
  'session.browserTab',
  'session.markdownNote',
  'tab.rename',
  'tab.close',
  'terminal.displayMode',
  'terminal.clear',
  'terminal.fileLinks',
  'dictation',
  'chat.mentionSuggestions',
  // Settings and diagnostics
  'settings.voice',
  'settings.remotePush',
  'settings.testPush',
  'settings.terminalAutoRestore',
  'settings.orcaBrowserMode',
  'diagnostics.upload',
  'troubleshoot.bundleProbe'
] as const

export type AgentHubFeatureId = (typeof AGENT_HUB_FEATURE_IDS)[number]

// Features whose bridge methods are served. Empty today: every id above is refused by the bridge.
export const AGENT_HUB_IMPLEMENTED_FEATURES: Partial<Record<AgentHubFeatureId, true>> = {}

export function agentHubFeatureShown(
  id: AgentHubFeatureId,
  options: {
    hide?: boolean
    implemented?: Partial<Record<AgentHubFeatureId, true>>
  } = {}
): boolean {
  const hide = options.hide ?? AGENT_HUB_HIDE_UNSUPPORTED
  const implemented = options.implemented ?? AGENT_HUB_IMPLEMENTED_FEATURES
  return !hide || implemented[id] === true
}
