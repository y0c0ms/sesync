const { execSync } = require('child_process')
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

describe('notifications', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'chat' })
    grantNotificationPermission()
  })

  it('lists the finished-turn notification in the inbox and posts an OS notification', async () => {
    const replyText = requireEnv('E2E_REPLY_TEXT')
    const notifyText = requireEnv('E2E_NOTIFY_TEXT')

    // Finish a turn first: the inbox only lists notifications that the app received.
    await openConversation(E2E_CONVERSATION)
    await waitFor(element(by.id('native-chat-input')))
      .toBeVisible()
      .withTimeout(60000)
    await element(by.id('native-chat-input')).typeText(TURN_PROMPT)
    await element(by.id('native-chat-send')).tap()
    await waitFor(element(by.text(replyText)).atIndex(0))
      .toBeVisible()
      .withTimeout(90000)

    // Back to the host list, where the inbox button lives.
    await device.pressBack()
    await waitFor(element(by.id('e2e-host-list')))
      .toBeVisible()
      .withTimeout(30000)
    await element(by.id('open-inbox')).tap()

    // The row's body is the conversation title (the first prompt); its state label tells the row apart. Detox cannot
    // relate a row's text to its testID on this layout, so the first row carrying that label is the one checked.
    await waitFor(element(by.text(FINISHED_LABEL)).atIndex(0))
      .toBeVisible()
      .withTimeout(90000)
    await waitForOsNotification([FINISHED_LABEL, notifyText], 60000)
    await shot('09-notification')
  })
})
