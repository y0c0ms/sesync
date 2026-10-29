const { pairFromEnv, openConversation, shot, E2E_CONVERSATION } = require('./helpers')
const { QUESTION, requireEnv, waitForAskResult, armAsk } = require('./omp-ask-helpers')

describe('omp ask card', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'chat' })
    await openConversation(E2E_CONVERSATION)
  })

  it('shows omp question and options, and tapping one makes omp continue with it', async () => {
    await armAsk(requireEnv('E2E_ASK_PROMPT'))
    await expect(element(by.id('native-chat-ask-question'))).toHaveText(QUESTION)
    await expect(element(by.id('native-chat-ask-option-Red'))).toBeVisible()
    await expect(element(by.id('native-chat-ask-option-Green'))).toBeVisible()
    await expect(element(by.id('native-chat-ask-option-Blue'))).toBeVisible()
    await shot('07-omp-ask-card')

    await element(by.id('native-chat-ask-option-Blue')).tap()
    await waitFor(element(by.id('native-chat-ask')))
      .not.toBeVisible()
      .withTimeout(30000)
    await waitForAskResult('User selected: Blue', 60000)
    await waitFor(element(by.text(requireEnv('E2E_ASK_REPLY'))))
      .toBeVisible()
      .withTimeout(90000)
    await shot('08-omp-ask-answered')
  })
})
