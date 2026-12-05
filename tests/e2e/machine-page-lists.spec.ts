// The phone's machine page lists a paired desktop's live panes and not-running sessions, apart and agents first.
import { test, expect } from './helpers/orca-app'
import { waitForActiveWorktree, waitForSessionReady } from './helpers/store'
import { createDesktopMobilePairingOffer } from './helpers/paired-electron-client'
import { pairMobileClient } from './helpers/paired-mobile-client'
import {
  expectAgentsSorted,
  expectListsApart,
  readMachinePageLists
} from './helpers/machine-page-lists'

test.describe('machine page lists', () => {
  test('live panes and not-running sessions stay apart, with agents first', async ({
    orcaPage
  }) => {
    // Why: a paired desktop launch and its first sessions settle within this budget.
    test.setTimeout(180_000)
    await waitForSessionReady(orcaPage)
    await waitForActiveWorktree(orcaPage)
    const phone = pairMobileClient(await createDesktopMobilePairingOffer(orcaPage))
    const lists = await readMachinePageLists(phone)
    expect(
      lists.live.agents.length + lists.live.shells.length + lists.notRunning.length
    ).toBeGreaterThan(0)
    expectListsApart(lists)
    expectAgentsSorted(lists)
    // Every not-running session is counted under exactly one harness chip.
    expect(lists.chips.reduce((total, chip) => total + chip.count, 0)).toBe(lists.notRunning.length)
  })
})
