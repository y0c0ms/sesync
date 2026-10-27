/* global describe, it, expect, element, by */
const { confirmPairing, launchPairing, shot } = require('./helpers')

describe('pairing', () => {
  it('pairs from the deep link and lands on the host list', async () => {
    await launchPairing()
    await shot('01-pair')
    await confirmPairing()
    await expect(element(by.id('e2e-host-list'))).toBeVisible()
  })
})
