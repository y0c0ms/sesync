const { pairFromEnv, openConversation, shot, E2E_CONVERSATION } = require('./helpers')

const PROMPT = 'e2e chat ping'

function requireEnv(name) {
  const value = process.env[name]
  if (!value) {
    throw new Error(`${name} is not set`)
  }
  return value
}

describe('chat send', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'chat' })
    await openConversation(E2E_CONVERSATION)
  })

  it('sends a prompt and shows the fake-model reply in the native chat', async () => {
    const replyText = requireEnv('E2E_REPLY_TEXT')

    await waitFor(element(by.id('native-chat-input')))
      .toBeVisible()
      .withTimeout(60000)
    await element(by.id('native-chat-input')).typeText(PROMPT)
    await element(by.id('native-chat-send')).tap()

    await waitFor(element(by.text(PROMPT)).atIndex(0))
      .toBeVisible()
      .withTimeout(30000)
    await waitFor(element(by.text(replyText)).atIndex(0))
      .toBeVisible()
      .withTimeout(90000)
    await shot('04-chat-send')
  })
})
