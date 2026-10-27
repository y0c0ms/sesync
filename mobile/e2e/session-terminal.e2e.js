/* global describe, it, beforeAll */
const {
  E2E_CONVERSATION,
  E2E_SEED_TEXT,
  openConversation,
  pairFromEnv,
  shot,
  waitForTerminalText
} = require('./helpers')

describe('session terminal', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'terminal' })
  })

  it('opens the conversation and shows the seeded pane output', async () => {
    await openConversation(E2E_CONVERSATION)
    await waitForTerminalText(E2E_SEED_TEXT, 60000)
    await shot('03-session-terminal')
  })
})
