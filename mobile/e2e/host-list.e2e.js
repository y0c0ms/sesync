/* global describe, it, beforeAll, expect, element, by */
const { E2E_CONVERSATION, pairFromEnv, shot, waitForText } = require('./helpers')

describe('host list', () => {
  beforeAll(async () => {
    await pairFromEnv()
  })

  it('shows the e2e-chat conversation row', async () => {
    await waitForText(E2E_CONVERSATION)
    await expect(element(by.text(E2E_CONVERSATION))).toBeVisible()
    await shot('02-host-list')
  })
})
