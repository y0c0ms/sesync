const { execSync } = require('child_process')
const { pairFromEnv, shot } = require('./helpers')

const APP_PACKAGE = 'dev.yocoms.agenthub'
const serialArg = process.env.ANDROID_SERIAL ? `-s ${process.env.ANDROID_SERIAL}` : ''

function requireEnv(name) {
  const value = process.env[name]
  if (!value) {
    throw new Error(`${name} is not set`)
  }
  return value
}

// OS-level local notification posted by the app for a `notification` frame.
function osNotificationDump() {
  return execSync(`adb ${serialArg} shell dumpsys notification --noredact`, {
    encoding: 'utf8',
    maxBuffer: 16 * 1024 * 1024
  })
}

async function waitForOsNotification(text, timeoutMs) {
  const deadline = Date.now() + timeoutMs
  for (;;) {
    const dump = osNotificationDump()
    // Each record of the app's package in the dump; the body must carry the fixture text.
    const records = dump
      .split(/\n\s*NotificationRecord\(/)
      .filter((record) => record.includes(APP_PACKAGE))
    if (records.some((record) => record.includes(text))) {
      return
    }
    if (Date.now() > deadline) {
      throw new Error(`OS notification for ${APP_PACKAGE} with fixture text not posted`)
    }
    await new Promise((resolve) => setTimeout(resolve, 2000))
  }
}

describe('notifications', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'chat' })
  })

  it('lists the finished-turn notification in the inbox and posts an OS notification', async () => {
    const notifyText = requireEnv('E2E_NOTIFY_TEXT')

    await waitFor(element(by.id('open-inbox')))
      .toBeVisible()
      .withTimeout(60000)
    await element(by.id('open-inbox')).tap()

    await waitFor(element(by.text(notifyText)).atIndex(0))
      .toBeVisible()
      .withTimeout(90000)
    await waitForOsNotification(notifyText, 60000)
    await shot('09-notification')
  })
})
