// The phone's machine page shows a managed SSH workspace once, as live or as not running, never both.
import { expect, test } from './helpers/orca-app'
import {
  launchManagedWorkspace,
  skipUnlessManagedDockerHost,
  withManagedHost
} from './helpers/orcad-managed-workspace'
import { createDesktopMobilePairingOffer } from './helpers/paired-electron-client'
import { pairMobileClient } from './helpers/paired-mobile-client'
import {
  expectListsApart,
  readMachinePageLists,
  type MachinePageLists
} from './helpers/machine-page-lists'

skipUnlessManagedDockerHost()

function folderShownIn(lists: MachinePageLists, folder: string): number {
  const live = [...lists.live.agents, ...lists.live.shells].filter(
    (pane) => pane.folderPath === folder
  )
  const notRunning = lists.notRunning.filter((session) => session.folderPath === folder)
  return live.length + notRunning.length
}

test('the machine page shows the managed SSH workspace once, live or not running', async (// oxlint-disable-next-line no-empty-pattern -- This exercise owns its app launch.
{}, testInfo) => {
  // Why: a managed Docker host and its SSH workspace take minutes to come up.
  test.setTimeout(12 * 60_000)
  await withManagedHost(testInfo, async (fixture) => {
    const { page, seeded } = await launchManagedWorkspace(fixture)
    const phone = pairMobileClient(await createDesktopMobilePairingOffer(page))
    await expect
      .poll(async () => folderShownIn(await readMachinePageLists(phone), seeded.repoPath), {
        timeout: 120_000
      })
      .toBeGreaterThan(0)
    const lists = await readMachinePageLists(phone)
    expectListsApart(lists)
    expect(folderShownIn(lists, seeded.repoPath)).toBe(1)
  })
})
