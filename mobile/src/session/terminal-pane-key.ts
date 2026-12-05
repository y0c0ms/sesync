// The session route's paneKey for a terminal tab: its parent tab id and leaf id, as the host reports them.
export function terminalTabPaneKey(tab: {
  id: string
  parentTabId?: string
  leafId?: string
}): string | null {
  return tab.leafId === undefined ? null : `${tab.parentTabId ?? tab.id}:${tab.leafId}`
}
