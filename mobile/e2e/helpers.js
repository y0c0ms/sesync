/* global device, element, by, waitFor */
// Shared helpers for the Agent Hub Detox specs (mobile/e2e/*.e2e.js), run by fork/e2e/run.sh test.
// Detox globals (device, element, by, waitFor, expect) come from detox/runners/jest/testEnvironment.
const { execFileSync } = require('child_process')
const fs = require('fs')
const os = require('os')
const path = require('path')

// Set by fork/e2e/run.sh; see that script for the values.
const E2E_STATE_DIR = process.env.E2E_STATE_DIR ?? ''
const E2E_SHOT_DIR = process.env.E2E_SHOT_DIR ?? ''
const E2E_SEED_TEXT = process.env.E2E_SEED_TEXT ?? ''
// Fixed by the fixture backend (fork/e2e/backend.sh seeds it into <stateDir>/project).
const E2E_CONVERSATION = 'e2e-chat'

const APP_ID = 'dev.yocoms.agenthub'
const DEFAULT_TIMEOUT_MS = 30000
// Pairing runs a real connect to the bridge and can take a while on the first attempt.
const PAIRING_TIMEOUT_MS = 90000

// The post-pair onboarding asks once per install which view sessions open in. Each spec picks the view it reads.
const SESSION_VIEW_CHOICE = {
  terminal: 'Keep terminal',
  chat: 'Use Chat UI'
}

function requireEnv(name) {
  const value = process.env[name]
  if (!value) {
    throw new Error(`${name} is not set; run fork/e2e/run.sh test`)
  }
  return value
}

function adbArgs(args) {
  const serial = process.env.ANDROID_SERIAL
  return serial ? ['-s', serial, ...args] : args
}

function screencapPng() {
  return execFileSync('adb', adbArgs(['exec-out', 'screencap', '-p']), {
    maxBuffer: 64 * 1024 * 1024
  })
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms))
}

// True when the matcher becomes visible within timeoutMs; never throws, for probing optional screens.
async function isVisible(matcher, timeoutMs = 1000) {
  try {
    await waitFor(matcher).toBeVisible().withTimeout(timeoutMs)
    return true
  } catch {
    return false
  }
}

async function waitForText(text, timeoutMs = DEFAULT_TIMEOUT_MS) {
  await waitFor(element(by.text(text))).toBeVisible().withTimeout(timeoutMs)
}

// Writes $E2E_SHOT_DIR/<name>.png from the emulator's framebuffer.
async function shot(name) {
  const dir = requireEnv('E2E_SHOT_DIR')
  fs.mkdirSync(dir, { recursive: true })
  fs.writeFileSync(path.join(dir, `${name}.png`), screencapPng())
}

// Clears the app's data so the next launch is a first run. The onboarding answer is then the only session-view
// default, and no per-session override from an earlier spec survives.
function clearAppData() {
  execFileSync('adb', adbArgs(['shell', 'pm', 'clear', APP_ID]), { stdio: 'pipe' })
}

// Clears the app, then launches it on the pairing deep link (PAIR_URL) and waits for the confirm screen.
async function launchPairing() {
  const url = requireEnv('PAIR_URL')
  clearAppData()
  await device.launchApp({ newInstance: true, url })
  await waitFor(element(by.id('e2e-pair-confirm'))).toBeVisible().withTimeout(PAIRING_TIMEOUT_MS)
}

// Answers the post-pair onboarding (session view, then notifications) and returns when the host list shows.
// "Not now" skips the notification step, which would otherwise raise the OS permission prompt.
async function dismissOnboarding(sessionViewChoice, timeoutMs = PAIRING_TIMEOUT_MS) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    if (await isVisible(element(by.id('e2e-host-list')), 500)) {
      return
    }
    if (await isVisible(element(by.text(sessionViewChoice)))) {
      await element(by.text(sessionViewChoice)).tap()
    } else if (await isVisible(element(by.text('Not now')))) {
      await element(by.text('Not now')).tap()
    } else {
      await sleep(500)
    }
  }
  throw new Error('pairing did not reach the host list')
}

// Taps Pair on the confirm screen, answers the onboarding for `sessionView` ('terminal' or 'chat'), and waits for
// the host list.
async function confirmPairing({ sessionView = 'terminal' } = {}) {
  const choice = SESSION_VIEW_CHOICE[sessionView]
  if (!choice) {
    throw new Error(`sessionView must be 'terminal' or 'chat', got '${sessionView}'`)
  }
  await element(by.id('e2e-pair-confirm-button')).tap()
  await dismissOnboarding(choice)
  await waitFor(element(by.id('e2e-host-list'))).toBeVisible().withTimeout(PAIRING_TIMEOUT_MS)
}

// Fresh app, paired with the fixture, on the host list. Sessions open in `sessionView`.
async function pairFromEnv({ sessionView = 'terminal' } = {}) {
  await launchPairing()
  await confirmPairing({ sessionView })
}

// Taps the worktree row whose title is `name` on the host list.
async function openConversation(name = E2E_CONVERSATION) {
  await waitForText(name)
  await element(by.text(name)).tap()
}

function normalizeForMatch(text) {
  return text.toLowerCase().replace(/[^a-z0-9]/g, '')
}

// OCR of one emulator frame, read in both polarities: which one tesseract reads depends on the terminal theme.
function readScreenText() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'agenthub-ocr-'))
  try {
    const frame = path.join(dir, 'frame.png')
    const inverted = path.join(dir, 'frame-inverted.png')
    const png = screencapPng()
    fs.writeFileSync(frame, png)
    // Kept for diagnosis: the last frame OCR read, so a failed terminal check can be looked at.
    const logs = path.join(E2E_STATE_DIR || os.tmpdir(), 'logs')
    fs.mkdirSync(logs, { recursive: true })
    fs.writeFileSync(path.join(logs, 'terminal-last-frame.png'), png)
    execFileSync('magick', [frame, '-negate', inverted])
    return [frame, inverted]
      .map((image) => execFileSync('tesseract', [image, '-', '--psm', '6'], { encoding: 'utf8' }))
      .join('\n')
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
}

// The terminal is an xterm WebView drawn on WebGL, so its text is not in the native view hierarchy and Detox
// matchers cannot read it. This reads the rendered frame with tesseract instead, and matches case-, space- and
// punctuation-insensitively so a line wrap in the terminal does not break the match.
async function waitForTerminalText(text, timeoutMs = DEFAULT_TIMEOUT_MS) {
  const wanted = normalizeForMatch(text)
  if (wanted === '') {
    throw new Error('waitForTerminalText needs non-empty text (E2E_SEED_TEXT)')
  }
  const deadline = Date.now() + timeoutMs
  for (;;) {
    const ocr = readScreenText()
    if (normalizeForMatch(ocr).includes(wanted)) {
      return
    }
    if (Date.now() >= deadline) {
      throw new Error(`terminal text "${text}" not on screen; last OCR: ${ocr.trim()}`)
    }
    await sleep(1000)
  }
}

module.exports = {
  E2E_STATE_DIR,
  E2E_SHOT_DIR,
  E2E_SEED_TEXT,
  E2E_CONVERSATION,
  pairFromEnv,
  launchPairing,
  confirmPairing,
  waitForText,
  waitForTerminalText,
  shot,
  openConversation
}
