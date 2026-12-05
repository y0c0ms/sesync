import { terminalTabPaneKey } from './terminal-pane-key'
import { parsePaneKey } from '../../../src/shared/stable-pane-id'
import {
  structuredAgentSessionPaneKey,
  structuredAgentSessionTabId
} from '../../../src/shared/structured-agent-session-projection'
import type { MobileSessionTab } from './mobile-session-route-types'

// Keep native/web navigation’s pane lookup separate: importing the native sibling by name on web resolves back to the web file itself.
export function notificationPaneTab(tabs: readonly MobileSessionTab[], paneKey: string) {
  // Terminal leaves match by their exact key: parsePaneKey insists on a UUID leaf, which herdr terminal ids are not.
  const pane = parsePaneKey(paneKey)
  return tabs.find((tab) =>
    tab.type === 'terminal'
      ? terminalTabPaneKey(tab) === paneKey
      : pane !== null &&
        tab.type === 'agent-session' &&
        (tab.id === pane.tabId ||
          structuredAgentSessionPaneKey(
            structuredAgentSessionTabId(tab.sessionId),
            tab.sessionId
          ) === paneKey)
  )
}
