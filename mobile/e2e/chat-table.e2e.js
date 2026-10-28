const { pairFromEnv, openConversation, shot, E2E_CONVERSATION } = require('./helpers')

function requireEnv(name) {
  const value = process.env[name]
  if (!value) {
    throw new Error(`${name} is not set`)
  }
  return value
}

describe('chat table', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'chat' })
    await openConversation(E2E_CONVERSATION)
  })

  it('shows the second column of a wide table on screen without scrolling', async () => {
    const cell = requireEnv('E2E_TABLE_CELL')
    await waitFor(element(by.id('native-chat-input')))
      .toBeVisible()
      .withTimeout(60000)
    await element(by.id('native-chat-input')).typeText(requireEnv('E2E_TABLE_PROMPT'))
    await element(by.id('native-chat-send')).tap()

    // Fit mode: the long second-column cell and its header are entirely on screen, not cut off at the edge.
    await waitFor(element(by.text(cell)).atIndex(0))
      .toBeVisible(100)
      .withTimeout(90000)
    await expect(element(by.text('Description')).atIndex(0)).toBeVisible(100)
    await shot('chat-table-fit')
  })

  it('opens the table full screen on long press', async () => {
    await element(by.text(requireEnv('E2E_TABLE_CELL')).atIndex(0)).longPress()
    await waitFor(element(by.label('Close table')))
      .toBeVisible()
      .withTimeout(15000)
    await shot('chat-table-viewer')
    await element(by.label('Close table')).tap()
    await waitFor(element(by.label('Close table')))
      .toNotExist()
      .withTimeout(15000)
  })
})
