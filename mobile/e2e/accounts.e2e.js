const fs = require('fs')
const path = require('path')
const { pairFromEnv, shot, E2E_STATE_DIR } = require('./helpers')

// Percentages come from the same report the bridge serves (fork/e2e/backend.sh write_usage).
const CLAUDE_SESSION_WINDOW = 'anthropic:5h'
const CLAUDE_WEEKLY_WINDOW = 'anthropic:7d'

function usedPercent(limit) {
  const amount = limit.amount
  if (typeof amount.usedFraction === 'number') {
    return Math.round(amount.usedFraction * 100)
  }
  return Math.round((amount.used / amount.limit) * 100)
}

function fixtureUsage() {
  const report = JSON.parse(fs.readFileSync(path.join(E2E_STATE_DIR, 'usage.json'), 'utf8'))
  const claude = report.reports.find((entry) => entry.provider === 'anthropic')
  if (!claude) {
    throw new Error('usage.json has no anthropic report')
  }
  const byId = new Map(claude.limits.map((limit) => [limit.id, limit]))
  const session = byId.get(CLAUDE_SESSION_WINDOW)
  const weekly = byId.get(CLAUDE_WEEKLY_WINDOW)
  if (!session || !weekly) {
    throw new Error('usage.json is missing the 5h or 7d anthropic window')
  }
  return { session: usedPercent(session), weekly: usedPercent(weekly) }
}

describe('accounts', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'terminal' })
  })

  it('shows the fixture usage percentages on the accounts screen', async () => {
    const usage = fixtureUsage()
    await waitFor(element(by.label('Accounts')).atIndex(0))
      .toBeVisible()
      .withTimeout(60000)
    await element(by.label('Accounts')).atIndex(0).tap()

    await waitFor(element(by.id('accounts-screen')))
      .toBeVisible()
      .withTimeout(30000)

    // Each usage bar carries its own percentage text; match the value inside that bar.
    await waitFor(element(by.text(`${usage.session}%`).withAncestor(by.id('usage-bar-claude-session'))))
      .toBeVisible()
      .withTimeout(60000)
    await waitFor(element(by.text(`${usage.weekly}%`).withAncestor(by.id('usage-bar-claude-weekly'))))
      .toBeVisible()
      .withTimeout(60000)
    await shot('10-accounts')
  })
})
