const assert = require('node:assert/strict')
const { execSync } = require('child_process')
const crypto = require('crypto')
const fs = require('fs')
const { pairFromEnv, openConversation, shot, E2E_CONVERSATION } = require('./helpers')

const APP_PACKAGE = 'dev.yocoms.agenthub'
// A name with a space and a non-ASCII letter: the pane must receive a quoted @"…" reference, and the inbox keeps it.
const FILE_NAME = 'e2e send fé.bin'
const DEVICE_DIR = '/sdcard/Download'
const DEVICE_FILE = `${DEVICE_DIR}/${FILE_NAME}`
const DEVICE_FILE_URI = `file://${DEVICE_DIR}/${encodeURIComponent(FILE_NAME)}`
// Three chunks and a ragged tail that is not a multiple of 3: the bridge rebuilds it only if every chunk arrived in
// order with the right base64 offsets, so the checksum below proves the whole transfer, not just that something landed.
const FILE_BYTES = 384 * 1024 * 2 + 1001
const serialArg = process.env.ANDROID_SERIAL ? `-s ${process.env.ANDROID_SERIAL}` : ''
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

// The screen's accessibility tree, read through uiautomator: the system picker and the app both expose their text there.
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

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms))
}

// The Android Documents UI shows each file's name on a TextView (resource id `title`) that is not clickable itself.
function findFileRow(nodes) {
  return nodes.find(
    (node) => node.package !== APP_PACKAGE && node['resource-id']?.endsWith(':id/title') && (node.text ?? '') === FILE_NAME
  )
}

function appIsResumed() {
  const resumed = adb('shell dumpsys activity activities')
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
    await sleep(1000)
  }
}

// herdr runs with the fixture's sandboxed HOME only: the spec's environment may point at an operator's herdr socket,
// which must never be read or driven.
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

// The pane's text with every space and newline removed. It wraps a long path across rows, possibly at the space in the
// file's name, so a check that keeps whitespace could miss text that is there. Compare against squash(...) too.
function squash(text) {
  return text.replace(/\s+/g, '')
}

function paneText() {
  return squash(execSync(`herdr pane read ${paneId()}`, { env: paneEnv(), encoding: 'utf8' }))
}

// The send types the path without Enter; clear it so later specs start from an empty prompt.
function clearPaneInput() {
  execSync(`herdr pane send-keys ${paneId()} ctrl+u`, { env: paneEnv(), encoding: 'utf8' })
}

// The bridge runs with the fixture's HOME, so its default inbox is <HOME>/sesync-inbox.
function inboxDir() {
  return `${requireEnv('E2E_STATE_DIR')}/home/sesync-inbox`
}

function sha256(buffer) {
  return crypto.createHash('sha256').update(buffer).digest('hex')
}

async function waitForInboxFile(timeoutMs) {
  const deadline = Date.now() + timeoutMs
  const target = `${inboxDir()}/${FILE_NAME}`
  for (;;) {
    if (fs.existsSync(target)) {
      return target
    }
    if (Date.now() > deadline) {
      const listing = fs.existsSync(inboxDir()) ? fs.readdirSync(inboxDir()).join(', ') : '(no inbox directory)'
      throw new Error(`${FILE_NAME} never reached the inbox; it holds: ${listing}`)
    }
    await sleep(1000)
  }
}

describe('file send', () => {
  const source = Buffer.alloc(FILE_BYTES)
  for (let i = 0; i < FILE_BYTES; i += 1) {
    source[i] = (i * 31 + 7) % 251
  }
  let hostCopy = ''

  beforeAll(async () => {
    hostCopy = `${requireEnv('E2E_STATE_DIR')}/e2e-send-source.bin`
    fs.writeFileSync(hostCopy, source)
    adb(`push "${hostCopy}" "${DEVICE_FILE}"`)
    // Recent lists only what the media store knows, so register the file. The URI is percent-encoded for the intent
    // and quoted for the device's shell.
    adb(`shell "am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d '${DEVICE_FILE_URI}'"`)
    await pairFromEnv({ sessionView: 'chat' })
    await openConversation(E2E_CONVERSATION)
  })

  afterAll(() => {
    try {
      adb(`shell rm -f "${DEVICE_FILE}"`)
    } catch {
      // The emulator may already be down.
    }
    if (hostCopy) {
      fs.rmSync(hostCopy, { force: true })
    }
  })

  it('sends a file chosen in the system picker, byte for byte, and types its path into the prompt', async () => {
    // The picker keeps the app's Fabric timer running, so Detox never sees the app idle while it is open.
    await device.disableSynchronization()
    let synchronized = false
    let typedIntoPane = false
    try {
      // The + opens a sheet because the bridge lists the capability; Send file is its second row.
      await element(by.id('native-chat-attach')).tap()
      await waitFor(element(by.text('Send file'))).toBeVisible().withTimeout(15000)
      await shot('09-file-send-sheet')
      await element(by.text('Send file')).tap()

      // The Documents UI lists a scanned file in Recent under its name; the name is a TextView that is not itself
      // clickable, and a tap at its centre reaches the clickable row that holds it.
      const deadline = Date.now() + 60000
      for (;;) {
        const row = findFileRow(screenNodes())
        if (row) {
          adb(`shell input tap ${row.center.x} ${row.center.y}`)
          break
        }
        if (Date.now() > deadline) {
          await shot('09b-file-send-picker-missing-file')
          throw new Error('the system picker never listed the staged file')
        }
        await sleep(1500)
      }
      await waitForAppResumed()
      await device.enableSynchronization()
      synchronized = true

      // Everything the user can see: the file reaches the inbox whole...
      typedIntoPane = true
      const stored = await waitForInboxFile(120000)
      const received = fs.readFileSync(stored)
      // Detox owns the global expect (native matchers only), so plain values are checked with node:assert.
      assert.equal(received.length, FILE_BYTES, 'the inbox file has the wrong size')
      assert.equal(sha256(received), sha256(source), 'the inbox file is not the file that was sent')

      // ...its name is kept (space and accent), with no partial file left behind...
      // Compared as a count: Jest runs the spec in its own VM realm, so a strict deep-equal of two arrays fails on their
      // prototypes even when both are empty.
      const partials = fs.readdirSync(inboxDir()).filter((name) => name.endsWith('.part'))
      assert.equal(partials.length, 0, `a partial upload file was left in the inbox: ${partials.join(', ')}`)

      // ...and the pane got the path as a quoted @ reference, typed but not sent.
      const deadlinePane = Date.now() + 60000
      while (!paneText().includes(squash(`${inboxDir()}/${FILE_NAME}`))) {
        if (Date.now() > deadlinePane) {
          throw new Error(`the pane never received the stored path; it holds: ${paneText().slice(-300)}`)
        }
        await sleep(1000)
      }
      await shot('10-file-send-done')
    } finally {
      if (!synchronized) {
        await device.enableSynchronization()
      }
      if (typedIntoPane) {
        clearPaneInput()
      }
    }
  })
})
