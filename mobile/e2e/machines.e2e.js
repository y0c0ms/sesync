// Settings → Machines with one paired machine. A machine cannot see itself and the fixture backend pairs exactly
// one, so the screen must say a second paired machine is needed rather than show a switch.
const { pairFromEnv, shot } = require('./helpers')

describe('machines', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'terminal' })
  })

  it('explains that a second paired machine is needed when only one is paired', async () => {
    // Pairing lands on the host's screen; Settings is on the hosts list one level up.
    await waitFor(element(by.label('Back to hosts')).atIndex(0))
      .toBeVisible()
      .withTimeout(60000)
    await element(by.label('Back to hosts')).atIndex(0).tap()
    await waitFor(element(by.label('Settings')).atIndex(0))
      .toBeVisible()
      .withTimeout(30000)
    await element(by.label('Settings')).atIndex(0).tap()

    await waitFor(element(by.label('Machines')).atIndex(0))
      .toBeVisible()
      .withTimeout(30000)
    await element(by.label('Machines')).atIndex(0).tap()

    await waitFor(element(by.id('machines-screen')))
      .toBeVisible()
      .withTimeout(30000)
    await waitFor(element(by.text('Pair another machine to choose what this one can see.')))
      .toBeVisible()
      .withTimeout(30000)
    await shot('machines-single-host')
  })
})
