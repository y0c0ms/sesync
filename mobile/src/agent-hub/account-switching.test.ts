import { describe, expect, it } from 'vitest'
import { AGENT_HUB_ACCOUNT_SWITCHING, accountSwitchingEnabled } from './account-switching'

describe('accountSwitchingEnabled', () => {
  it('ships with switching off, because the bridge does not serve accounts.select*', () => {
    expect(AGENT_HUB_ACCOUNT_SWITCHING).toBe(false)
    expect(accountSwitchingEnabled()).toBe(false)
  })

  it('returns the flag it is given', () => {
    expect(accountSwitchingEnabled(true)).toBe(true)
    expect(accountSwitchingEnabled(false)).toBe(false)
  })
})
