const { pairFromEnv, openConversation, shot, waitForTerminalText, E2E_CONVERSATION } = require('./helpers')

function requireEnv(name) {
  const value = process.env[name]
  if (!value) {
    throw new Error(`${name} is not set`)
  }
  return value
}

describe('new session', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'terminal' })
    await openConversation(E2E_CONVERSATION)
  })

  it('creates an omp terminal tab from the new-tab sheet and shows its output', async () => {
    // Fixture-owned marker the new omp tab prints on start; terminal text is OCR-only.
    const outputText = requireEnv('E2E_NEW_TAB_TEXT')

    await waitFor(element(by.label('New tab')))
      .toBeVisible()
      .withTimeout(60000)
    await element(by.label('New tab')).tap()

    await waitFor(element(by.text('New Tab')))
      .toBeVisible()
      .withTimeout(15000)
    // Agent rows use the display name from TUI_AGENT_DISPLAY_NAMES: omp -> OMP.
    await element(by.text('OMP')).atIndex(0).tap()

    await waitFor(element(by.text('New Tab')))
      .not.toBeVisible()
      .withTimeout(15000)

    await waitForTerminalText(outputText, 90000)
    await shot('08-new-session')
  })
})
