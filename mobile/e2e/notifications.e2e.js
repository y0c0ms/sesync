const { execSync } = require('child_process')
const fs = require('fs')
const path = require('path')
const { pairFromEnv, openConversation, shot, E2E_CONVERSATION } = require('./helpers')

const APP_PACKAGE = 'dev.yocoms.agenthub'
const serialArg = process.env.ANDROID_SERIAL ? `-s ${process.env.ANDROID_SERIAL}` : ''
// Any chat prompt finishes a fake-model turn; the finished turn is what raises the notification.
const TURN_PROMPT = 'e2e notify ping'
// Label the inbox row shows for a done agent state (notificationAgentStateLabel).
const FINISHED_LABEL = 'Finished'

function requireEnv(name) {
  const value = process.env[name]
  if (!value) {
    throw new Error(`${name} is not set`)
  }
  return value
}

// Pairing runs `pm clear`, which resets runtime permissions, and the onboarding answers "Not now". Granting
// POST_NOTIFICATIONS is what accepting the OS prompt does; the app posts OS notifications only once it is granted.
function grantNotificationPermission() {
  execSync(`adb ${serialArg} shell pm grant ${APP_PACKAGE} android.permission.POST_NOTIFICATIONS`)
}

// OS-level local notification posted by the app for a `notification` frame.
function osNotificationDump() {
  return execSync(`adb ${serialArg} shell dumpsys notification --noredact`, {
    encoding: 'utf8',
    maxBuffer: 16 * 1024 * 1024
  })
}

// The OS record's body is the conversation title, so accept either the finished label or the notify text.
async function waitForOsNotification(texts, timeoutMs) {
  const deadline = Date.now() + timeoutMs
  for (;;) {
    const dump = osNotificationDump()
    const records = dump
      .split(/\n\s*NotificationRecord\(/)
      .filter((record) => record.includes(APP_PACKAGE))
    if (records.some((record) => texts.some((text) => record.includes(text)))) {
      return
    }
    if (Date.now() > deadline) {
      throw new Error(`OS notification for ${APP_PACKAGE} not posted (wanted one of ${texts.join(', ')})`)
    }
    await new Promise((resolve) => setTimeout(resolve, 2000))
  }
}

// The fixture model logs each request after answering it. An entry logged after `fromLine` that carries the prompt
// means the turn has its reply; the spec leaves the session only then, so the back press is not lost to a live send.
function fixtureRequests() {
  const file = path.join(requireEnv('E2E_STATE_DIR'), 'requests.jsonl')
  return fs.existsSync(file) ? fs.readFileSync(file, 'utf8').split('\n').filter(Boolean) : []
}

async function waitForFixtureReply(prompt, fromLine, timeoutMs) {
  const deadline = Date.now() + timeoutMs
  while (!fixtureRequests().slice(fromLine).some((line) => line.includes(prompt))) {
    if (Date.now() > deadline) {
      throw new Error(`the fixture model never answered "${prompt}"`)
    }
    await new Promise((resolve) => setTimeout(resolve, 1000))
  }
}

// The OS banner for the finished turn is drawn over the host header until Android retires it.
async function waitForHeadsUpToLeave(timeoutMs = 60000) {
  const deadline = Date.now() + timeoutMs
  for (;;) {
    const xml = execSync(`adb ${serialArg} exec-out uiautomator dump /dev/tty`, { encoding: 'utf8' })
    if (xml.includes('<hierarchy') && !xml.includes('Agent finished')) {
      return
    }
    if (Date.now() > deadline) {
      throw new Error('the OS notification banner never left the host header')
    }
    await new Promise((resolve) => setTimeout(resolve, 1000))
  }
}

describe('notifications', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'chat' })
    grantNotificationPermission()
  })

  it('lists the finished-turn notification in the inbox and posts an OS notification', async () => {
    const notifyText = requireEnv('E2E_NOTIFY_TEXT')

    // The inbox starts empty (pairing clears app data), so the Finished row below can only come from this turn.
    await openConversation(E2E_CONVERSATION)
    await waitFor(element(by.id('native-chat-input')))
      .toBeVisible()
      .withTimeout(60000)
    const requestsBefore = fixtureRequests().length
    await element(by.id('native-chat-input')).typeText(TURN_PROMPT)
    await element(by.id('native-chat-send')).tap()

    // The turn's reply is logged by the fixture model; leave the session only after that.
    await waitForFixtureReply(TURN_PROMPT, requestsBefore, 90000)
    await device.pressBack()
    await waitFor(element(by.id('native-chat-input'))).not.toBeVisible().withTimeout(30000)
    // Back to the host list, where the inbox button lives.
    await waitFor(element(by.id('e2e-host-list')))
      .toBeVisible()
      .withTimeout(30000)
    // The OS notification is posted when the frame arrives; its heads-up banner covers the header's inbox button, and a
    // tap there opens the conversation instead, so the banner must leave before the inbox is opened.
    await waitForOsNotification([FINISHED_LABEL, notifyText], 60000)
    await waitForHeadsUpToLeave()
    await element(by.id('open-inbox')).tap()

    // The row's body is the conversation title (the first prompt); its state label tells the row apart. Detox cannot
    // relate a row's text to its testID on this layout, so the first row carrying that label is the one checked.
    await waitFor(element(by.text(FINISHED_LABEL)).atIndex(0))
      .toBeVisible()
      .withTimeout(90000)
    await shot('09-notification')
  })
})
