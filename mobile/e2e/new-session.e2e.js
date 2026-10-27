const { pairFromEnv, openConversation, shot, E2E_CONVERSATION } = require('./helpers')

describe('new session', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'terminal' })
    await openConversation(E2E_CONVERSATION)
  })

  it('creates an omp terminal tab from the new-tab sheet', async () => {
    await waitFor(element(by.label('New tab')))
      .toBeVisible()
      .withTimeout(60000)
    await element(by.label('New tab')).tap()

    await waitFor(element(by.text('New Tab')))
      .toBeVisible()
      .withTimeout(15000)
    // Agent rows use the display name from TUI_AGENT_DISPLAY_NAMES: omp -> OMP.
    await element(by.text('OMP')).atIndex(0).tap()

    // The sheet closes once the agent is picked; the new omp tab title then shows in the tab strip.
    await waitFor(element(by.text('New Tab')))
      .not.toBeVisible()
      .withTimeout(15000)
    await waitFor(element(by.text('OMP')).atIndex(0))
      .toBeVisible()
      .withTimeout(60000)
    await shot('08-new-session')
  })
})
