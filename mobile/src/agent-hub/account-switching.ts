// Agent Hub fork decision: account switching is OFF. The bridge serves accounts.list / accounts.subscribe /
// accounts.unsubscribe only; accounts.selectClaude, accounts.selectCodex and accounts.selectCodexForTarget
// return method_not_found. Account rows render read-only (usage bars still shown) until the bridge serves them.
export const AGENT_HUB_ACCOUNT_SWITCHING = false

export function accountSwitchingEnabled(flag: boolean = AGENT_HUB_ACCOUNT_SWITCHING): boolean {
  return flag
}
