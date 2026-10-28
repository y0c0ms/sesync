// Agent Hub: Orca features this bridge cannot serve. Their entry points are hidden, so a tap never ends in a
// wall, a refusal toast or a silent no-op. Set AGENT_HUB_HIDE_UNSUPPORTED to false to restore upstream entry points.
// A feature sits in AGENT_HUB_IMPLEMENTED_FEATURES once the bridge serves its methods and its native screen is wired;
// it then stays visible. Ids not listed there stay hidden.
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

// Features whose bridge methods are served and whose native screens are wired. Read-only surfaces only: the bridge
// serves no write verb, so every write affordance inside these features stays hidden or read-only. Dictation is the
// exception: it returns a transcript the phone inserts into the draft, and never sends it.
export const AGENT_HUB_IMPLEMENTED_FEATURES: Partial<Record<AgentHubFeatureId, true>> = {
  'host.accounts': true,
  'host.sourceControl': true,
  'session.files': true,
  'session.sourceControl': true,
  'terminal.fileLinks': true,
  'chat.mentionSuggestions': true,
  'worktree.pin': true,
  'settings.testPush': true,
  'terminal.clear': true,
  dictation: true
}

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
