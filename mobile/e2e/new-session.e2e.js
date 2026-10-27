const fs = require('fs')
const path = require('path')
const { pairFromEnv, openConversation, shot, E2E_CONVERSATION, E2E_STATE_DIR } = require('./helpers')

// The fixture's omp wrapper appends to this file when a pane starts omp on a terminal (backend.sh).
const OMP_LAUNCHES = path.join(E2E_STATE_DIR, 'omp-launches')

async function waitForFile(file, timeoutMs) {
  const deadline = Date.now() + timeoutMs
  while (!fs.existsSync(file)) {
    if (Date.now() > deadline) {
      throw new Error(`omp was not launched: ${file} never written`)
    }
    await new Promise((resolve) => setTimeout(resolve, 1000))
  }
}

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
    // The sheet fills in once agent detection settles; the row is labelled from TUI_AGENT_DISPLAY_NAMES (omp -> OMP).
    await waitFor(element(by.text('OMP')).atIndex(0))
      .toBeVisible()
      .withTimeout(90000)
    await element(by.text('OMP')).atIndex(0).tap()

    await waitFor(element(by.text('New Tab')))
      .not.toBeVisible()
      .withTimeout(15000)
    await waitForFile(OMP_LAUNCHES, 90000)
    await shot('08-new-session')
  })
})
