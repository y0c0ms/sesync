const { execSync } = require('child_process')
const {
  pairFromEnv,
  openConversation,
  shot,
  E2E_CONVERSATION
} = require('./helpers')

const APP_PACKAGE = 'dev.yocoms.agenthub'
const DEVICE_IMAGE = '/sdcard/Pictures/e2e-attach.png'
// Typed with the image so the journal row carries both; the caption is what the bubble count is taken on.
const CAPTION = 'e2e attach caption 7f3'
const UPLOAD_IMAGE_LABEL = 'Attached image'
const serialArg = process.env.ANDROID_SERIAL ? `-s ${process.env.ANDROID_SERIAL}` : ''
// Media read permissions the picker path needs; which one exists depends on the Android release.
const MEDIA_PERMISSIONS = [
  'android.permission.READ_MEDIA_IMAGES',
  'android.permission.READ_EXTERNAL_STORAGE'
]
// Picker round-trip (tile tap, then the app returning to the foreground) can be slow on the emulator.
const RESUME_TIMEOUT_MS = 90000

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

// The screen's accessibility tree, read through uiautomator: the system picker and the chat both expose their text there.
function screenNodes() {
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
    const tile = findPickerTile(screenNodes())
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

// The picker stays open after the tile tap and shows 'Add (N)' once a tile is selected; Add is what closes it.
function findPickerAddButton(nodes) {
  return nodes.find((node) => {
    const count = /^Add \((\d+)\)$/.exec(node.text ?? '')
    return (
      node.package !== APP_PACKAGE &&
      String(node['resource-id'] ?? '').endsWith(':id/button_add') &&
      count !== null &&
      Number(count[1]) >= 1 &&
      node.center !== undefined
    )
  })
}

async function tapPickerAdd(timeoutMs = 30000) {
  const deadline = Date.now() + timeoutMs
  for (;;) {
    const button = findPickerAddButton(screenNodes())
    if (button) {
      adb(`shell input tap ${button.center.x} ${button.center.y}`)
      return
    }
    if (Date.now() > deadline) {
      throw new Error("system picker showed no 'Add (N)' button with a selected tile")
    }
    await new Promise((resolve) => setTimeout(resolve, 1000))
  }
}

// True while the app's activity is the resumed one; the picker is foreground otherwise. Android 14+ prints the top
// resumed activity as `topResumedActivity=`; older releases print `mResumedActivity`.
function appIsResumed() {
  const activities = adb('shell dumpsys activity activities')
  const resumed = activities
    .split('\n')
    .find((line) => /topResumedActivity=|mResumedActivity/.test(line))
  return resumed !== undefined && resumed.includes(APP_PACKAGE)
}

async function waitForAppResumed(timeoutMs = RESUME_TIMEOUT_MS) {
  const deadline = Date.now() + timeoutMs
  while (!appIsResumed()) {
    if (Date.now() > deadline) {
      throw new Error('app did not return to the foreground after the picker closed')
    }
    await new Promise((resolve) => setTimeout(resolve, 1000))
  }
}

// The chat view does not draw the omp pane, so OCR cannot see the path. herdr is run with the fixture's sandboxed
// HOME only: the spec's own environment may point at an operator's herdr socket, which must never be read or driven.
function paneEnv() {
  const home = `${requireEnv('E2E_STATE_DIR')}/home`
  return {
    PATH: process.env.PATH,
    HOME: home,
    XDG_CONFIG_HOME: `${home}/.config`,
    XDG_DATA_HOME: `${home}/.local/share`,
    XDG_STATE_HOME: `${home}/.local/state`,
    XDG_CACHE_HOME: `${home}/.cache`
  }
}

function paneId() {
  const panes = JSON.parse(execSync('herdr pane list', { env: paneEnv(), encoding: 'utf8' })).result.panes
  return panes[0].pane_id
}

function paneText() {
  return execSync(`herdr pane read ${paneId()}`, { env: paneEnv(), encoding: 'utf8' })
}

// The attachment-only send leaves the pasted path in the omp input; clear it so later specs start from an empty prompt.
function clearPaneInput() {
  execSync(`herdr pane send-keys ${paneId()} ctrl+u`, { env: paneEnv(), encoding: 'utf8' })
}

async function waitForPanePath(timeoutMs) {
  const deadline = Date.now() + timeoutMs
  while (!paneText().includes('.png')) {
    if (Date.now() > deadline) {
      const tail = paneText().trimEnd().split('\n').slice(-4).join(' | ')
      throw new Error(`the omp pane never received the saved image path; pane ends: ${tail}`)
    }
    await new Promise((resolve) => setTimeout(resolve, 1000))
  }
}

// The chat's text and labels on screen. The optimistic bubble and the journal row both carry the caption, so a duplicate
// shows as two matches.
function countScreenNodes(matches) {
  return screenNodes().filter(matches).length
}

function nodeText(node) {
  return node.text ?? ''
}

// The reply to this send comes after its journal row, which replaces the optimistic bubble. Waiting for that reply
// keeps the optimistic bubble from passing for the result.
async function waitForSingleSend(replyText, repliesBefore, timeoutMs = 90000) {
  const deadline = Date.now() + timeoutMs
  for (;;) {
    const replies = countScreenNodes((node) => nodeText(node) === replyText) - repliesBefore
    const bubbles = countScreenNodes((node) => nodeText(node).includes(CAPTION))
    const images = countScreenNodes((node) => node['content-desc'] === UPLOAD_IMAGE_LABEL)
    if (replies > 0 && bubbles === 1 && images === 1) {
      return
    }
    if (Date.now() > deadline) {
      throw new Error(
        `the send is not one bubble: ${bubbles} caption bubbles, ${images} images, ${replies} new replies`
      )
    }
    await new Promise((resolve) => setTimeout(resolve, 1000))
  }
}

// True when the + opened the Photos / Send file sheet rather than the photo library.
async function photosRowShows() {
  try {
    await waitFor(element(by.text('Photos'))).toBeVisible().withTimeout(3000)
    return true
  } catch {
    return false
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

  it('attaches the fixture image from the system picker and sends it once, with its caption', async () => {
    const replyText = requireEnv('E2E_REPLY_TEXT')
    grantMediaAccess()
    // The picker keeps the app's Fabric timer running, so Detox never sees the app idle while it is open.
    await device.disableSynchronization()
    let synchronized = false
    let pastedToPane = false
    try {
      await element(by.id('native-chat-attach')).tap()
      // A bridge that offers Send file opens a sheet from the +, and Photos is its first row. A host that does not
      // opens the library at once, so the row is only tapped when it shows.
      if (await photosRowShows()) {
        await element(by.text('Photos')).tap()
      }
      await tapPickerImage()
      await tapPickerAdd()
      // Assert the chip only after the picker has closed and the app is back in front.
      await waitForAppResumed()
      await device.enableSynchronization()
      synchronized = true

      await waitFor(element(by.id('native-chat-attachment-image')))
        .toBeVisible()
        .withTimeout(60000)
      await element(by.id('native-chat-input')).typeText(CAPTION)
      await shot('07-image-attach')

      const repliesBeforeSend = countScreenNodes((node) => nodeText(node) === replyText)
      // From here the send may paste the path into the omp input.
      pastedToPane = true
      await element(by.id('native-chat-send')).tap()
      await waitFor(element(by.id('native-chat-attachment-image')))
        .not.toBeVisible()
        .withTimeout(30000)
      // The pane receives the saved image path as bracketed paste; the path ends in .png.
      await waitForPanePath(60000)
      await waitForSingleSend(replyText, repliesBeforeSend)
      // The staged path is what the journal stores; the chat shows the image instead of the path.
      const pathNodes = countScreenNodes((node) => nodeText(node).includes('uploads/'))
      if (pathNodes !== 0) {
        throw new Error(`the chat shows the staged upload path on ${pathNodes} nodes`)
      }
      await shot('08-image-attach-single-bubble')
    } finally {
      if (!synchronized) {
        await device.enableSynchronization()
      }
      // Runs after a failure too: a leftover paste would be typed into the next spec's prompt.
      if (pastedToPane) {
        clearPaneInput()
      }
    }
  })
})
