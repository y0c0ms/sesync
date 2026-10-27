export type SourceControlHubTab = 'changes' | 'pr' | 'history'

export const SOURCE_CONTROL_HUB_TABS: readonly SourceControlHubTab[] = [
  'changes',
  'pr',
  'history'
] as const

// Agent Hub serves no PR (github.*) methods and no write verbs: its source control shows Changes and Commits only.
export const SOURCE_CONTROL_READ_ONLY_HUB_TABS: readonly SourceControlHubTab[] = [
  'changes',
  'history'
] as const

export const SOURCE_CONTROL_HUB_TAB_LABELS: Record<SourceControlHubTab, string> = {
  changes: 'Changes',
  pr: 'Pull Request',
  history: 'Commits'
}

export function parseSourceControlHubTab(
  value: string | string[] | undefined | null
): SourceControlHubTab {
  const first = Array.isArray(value) ? value[0] : value
  return SOURCE_CONTROL_HUB_TABS.includes(first as SourceControlHubTab)
    ? (first as SourceControlHubTab)
    : 'changes'
}
