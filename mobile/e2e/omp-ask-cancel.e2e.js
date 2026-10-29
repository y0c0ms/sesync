const { pairFromEnv, openConversation, shot, E2E_CONVERSATION } = require('./helpers')
const { requireEnv, waitForAskResult, armAsk } = require('./omp-ask-helpers')

// NATIVE_CHAT_INTERRUPTED_STATUS_TEXT in src/shared/native-chat-types.ts.
const INTERRUPTED_TEXT = 'Conversation interrupted'
const CANCELLED_RESULT = 'Ask tool was cancelled by the user'

// Runs after conversation-resume (sequencer.js): cancelling aborts omp's turn, which would leave that spec's session interrupted.
describe('omp ask cancel', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'chat' })
    await openConversation(E2E_CONVERSATION)
  })

  it('cancel sends Escape: omp records the ask cancelled and the chat shows the turn interrupted', async () => {
    await armAsk(requireEnv('E2E_ASK_PROMPT'))
    await element(by.id('native-chat-ask-cancel')).tap()
    await waitFor(element(by.id('native-chat-ask')))
      .not.toBeVisible()
      .withTimeout(30000)
    await waitForAskResult(CANCELLED_RESULT, 60000)
    await waitFor(element(by.text(INTERRUPTED_TEXT)))
      .toBeVisible()
      .withTimeout(60000)
    await shot('09-omp-ask-cancelled')
  })
})
