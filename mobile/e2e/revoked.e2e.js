const { execSync } = require('child_process')
const { pairFromEnv, shot } = require('./helpers')

// Home host card label for an auth-failed verdict (mobile/src/transport/connection-health.ts, rendered by
// MobileHostCard). Detox text matching is exact, so this is the whole label.
const CARD_STATUS_TEXT = 'Pairing invalid — re-pair with your desktop'
// Exact copy of AuthFailedBanner (mobile/src/components/AuthFailedBanner.tsx), rendered on the host screen
// (host-workspace-list.tsx) when the connection state is auth-failed.
const AUTH_FAILED_TEXT =
  'Authentication failed — try reconnecting first; if it keeps failing, re-pair from desktop.'
// Pairing plus the revoke, relaunch and two 120s waits; the default Jest timeout is too short for that.
const SPEC_TIMEOUT_MS = 300000

function requireEnv(name) {
  const value = process.env[name]
  if (!value) {
    throw new Error(`${name} is not set`)
  }
  return value
}

describe('revoked device', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'terminal' })
  }, SPEC_TIMEOUT_MS)

  it(
    'refuses to connect after the bridge revokes this device',
    async () => {
      const revokeCmd = requireEnv('E2E_REVOKE_CMD')
      // The fixture's sandboxed env (SESYNC_CONFIG_DIR, HOME, PATH) is baked into the command.
      execSync(revokeCmd, { shell: '/bin/sh', stdio: 'inherit' })

      // A plain relaunch opens home (the host list of paired hosts), not the host screen.
      await device.terminateApp()
      await device.launchApp({ newInstance: true })
      await waitFor(element(by.text(CARD_STATUS_TEXT)).atIndex(0))
        .toBeVisible()
        .withTimeout(120000)

      // Open the host; its screen carries the AuthFailedBanner.
      await element(by.text(CARD_STATUS_TEXT)).atIndex(0).tap()
      await waitFor(element(by.text(AUTH_FAILED_TEXT)).atIndex(0))
        .toBeVisible()
        .withTimeout(120000)
      await shot('11-revoked')
    },
    SPEC_TIMEOUT_MS
  )
})
