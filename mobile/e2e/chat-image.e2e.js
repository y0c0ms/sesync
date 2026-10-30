const { pairFromEnv, openConversation, shot, E2E_CONVERSATION } = require('./helpers')

function requireEnv(name) {
  const value = process.env[name]
  if (!value) {
    throw new Error(`${name} is not set`)
  }
  return value
}

describe('chat image', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'chat' })
    await openConversation(E2E_CONVERSATION)
  })

  it('shows the pictures a reply draws from host paths, and opens one full size', async () => {
    const [first, second] = requireEnv('E2E_DRAW_ALTS').split('|')
    await waitFor(element(by.id('native-chat-input')))
      .toBeVisible()
      .withTimeout(60000)
    await element(by.id('native-chat-input')).typeText(requireEnv('E2E_DRAW_PROMPT'))
    await element(by.id('native-chat-send')).tap()

    // Both images of the one paragraph load from the host; neither is left as a link to the path. The labelled
    // image button exists only once its picture loaded. The reply grows by both pictures at once, and the chat
    // must still follow it: the last picture is on screen without the reader scrolling.
    try {
      await waitFor(element(by.label(second)).atIndex(0))
        .toBeVisible()
        .withTimeout(90000)
      await waitFor(element(by.label(first)).atIndex(0))
        .toExist()
        .withTimeout(30000)
    } catch (error) {
      await shot('chat-image-missing')
      throw error
    }
    await shot('chat-image-inline')

    await element(by.label(second)).atIndex(0).tap()
    await waitFor(element(by.label('Close image')))
      .toBeVisible()
      .withTimeout(15000)
    await shot('chat-image-viewer')
    await element(by.label('Close image')).tap()
    await waitFor(element(by.label('Close image')))
      .toNotExist()
      .withTimeout(15000)
  })
})
