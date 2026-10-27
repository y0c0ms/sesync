const { pairFromEnv, shot } = require('./helpers')

// Fixture percentages (SESYNC_USAGE_FIXTURE) keyed by the usage-bar testID suffix.
const USAGE_BARS = [
  ['usage-bar-claude-session', 'E2E_USAGE_CLAUDE_SESSION'],
  ['usage-bar-claude-weekly', 'E2E_USAGE_CLAUDE_WEEKLY'],
  ['usage-bar-codex-session', 'E2E_USAGE_CODEX_SESSION'],
  ['usage-bar-codex-weekly', 'E2E_USAGE_CODEX_WEEKLY']
]

function requireEnv(name) {
  const value = process.env[name]
  if (!value) {
    throw new Error(`${name} is not set`)
  }
  return value
}

describe('accounts', () => {
  beforeAll(async () => {
    await pairFromEnv()
  })

  it('shows the fixture usage percentages on the accounts screen', async () => {
    await waitFor(element(by.label('Accounts')).atIndex(0))
      .toBeVisible()
      .withTimeout(60000)
    await element(by.label('Accounts')).atIndex(0).tap()

    await waitFor(element(by.id('accounts-screen')))
      .toBeVisible()
      .withTimeout(30000)

    for (const [testID, envName] of USAGE_BARS) {
      const percent = requireEnv(envName)
      await waitFor(element(by.text(`${percent}%`).withAncestor(by.id(testID))))
        .toBeVisible()
        .withTimeout(60000)
    }
    await shot('10-accounts')
  })
})
