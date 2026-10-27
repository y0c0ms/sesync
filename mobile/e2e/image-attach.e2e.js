const { execSync } = require('child_process')
const {
  pairFromEnv,
  openConversation,
  shot,
  waitForTerminalText,
  E2E_CONVERSATION
} = require('./helpers')

const APP_PACKAGE = 'dev.yocoms.agenthub'
const DEVICE_IMAGE = '/sdcard/Pictures/e2e-attach.png'
const serialArg = process.env.ANDROID_SERIAL ? `-s ${process.env.ANDROID_SERIAL}` : ''
// Media read permissions the picker path needs; which one exists depends on the Android release.
const MEDIA_PERMISSIONS = ['android.permission.READ_MEDIA_IMAGES', 'android.permission.READ_EXTERNAL_STORAGE']

function requireEnv(name) {
  const value = process.env[name]
  if (!value) {
    throw new Error(`${name} is not set`)
  }
  return value
}

function adb(args) {
  return execSync(`adb ${serialArg} ${args}`, { encoding: 'utf8' })
}

// Pairing runs `pm clear`, which resets runtime permissions, so grant after pairing.
function grantMediaAccess() {
  for (const permission of MEDIA_PERMISSIONS) {
    try {
      adb(`shell pm grant ${APP_PACKAGE} ${permission}`)
    } catch {
      // This release does not declare that permission; the other one covers it.
    }
  }
}

// The system picker is native UI, so its tiles are readable through uiautomator.
function pickerNodes() {
  const xml = adb('exec-out uiautomator dump /dev/tty')
  const nodes = []
  for (const match of xml.matchAll(/<node\s([^>]*?)\/?>/g)) {
    const attrs = {}
    for (const attr of match[1].matchAll(/([\w-]+)="([^"]*)"/g)) {
      attrs[attr[1]] = attr[2]
    }
    const bounds = /\[(\d+),(\d+)\]\[(\d+),(\d+)\]/.exec(attrs.bounds ?? '')
    if (bounds) {
      attrs.center = {
        x: Math.round((Number(bounds[1]) + Number(bounds[3])) / 2),
        y: Math.round((Number(bounds[2]) + Number(bounds[4])) / 2)
      }
    }
    nodes.push(attrs)
  }
  return nodes
}

// Prefer the tile that names the staged file; otherwise the first picker image tile.
function findPickerTile(nodes) {
  const picker = nodes.filter((node) => node.package !== APP_PACKAGE && node.clickable === 'true')
  const named = picker.find((node) =>
    `${node['content-desc'] ?? ''}${node.text ?? ''}`.includes('e2e-attach')
  )
  if (named) {
    return named
  }
  return picker.find(
    (node) =>
      String(node.class ?? '').includes('ImageView') ||
      /photo|image|picture/i.test(String(node['content-desc'] ?? ''))
  )
}

async function tapPickerImage(timeoutMs = 60000) {
  const deadline = Date.now() + timeoutMs
  for (;;) {
    const tile = findPickerTile(pickerNodes())
    if (tile) {
      adb(`shell input tap ${tile.center.x} ${tile.center.y}`)
      return
    }
    if (Date.now() > deadline) {
      throw new Error('system picker showed no image tile')
    }
    await new Promise((resolve) => setTimeout(resolve, 1000))
  }
}

describe('image attach', () => {
  beforeAll(async () => {
    const localImage = requireEnv('E2E_IMAGE_PATH')
    adb(`push "${localImage}" "${DEVICE_IMAGE}"`)
    adb(
      `shell am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d file://${DEVICE_IMAGE}`
    )
    await pairFromEnv({ sessionView: 'chat' })
    await openConversation(E2E_CONVERSATION)
  })

  it('attaches the fixture image from the system picker and sends its path', async () => {
    grantMediaAccess()
    // The app keeps a Fabric timer running while the picker is open, so Detox never sees the app idle.
    await device.disableSynchronization()
    try {
      await element(by.id('native-chat-attach')).tap()
      await tapPickerImage()

      await waitFor(element(by.id('native-chat-attachment-image')))
        .toBeVisible()
        .withTimeout(60000)
      await shot('07-image-attach')

      await element(by.id('native-chat-send')).tap()
      await waitFor(element(by.id('native-chat-attachment-image')))
        .not.toBeVisible()
        .withTimeout(30000)
      // The pane receives the saved image path as bracketed paste; the path ends in .png.
      await waitForTerminalText('.png', 60000)
    } finally {
      await device.enableSynchronization()
    }
  })
})
