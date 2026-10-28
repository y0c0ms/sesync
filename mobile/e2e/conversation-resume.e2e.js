/* global describe, it, beforeAll, element, by, waitFor, expect */
const { execFileSync } = require('child_process')
const fs = require('fs')
const path = require('path')
const {
  E2E_CONVERSATION,
  E2E_STATE_DIR,
  openConversation,
  pairFromEnv,
  shot
} = require('./helpers')

// The fixture backend owns the herdr tab, the sandboxed omp and its session journal (fork/e2e/backend.sh).
const BACKEND = path.join(__dirname, '..', '..', 'fork', 'e2e', 'backend.sh')
const PROMPT = 'e2e resume please'
const EMPTY_TEXT = 'No tabs in this session'
const RESUME_TEXT = 'Resume in herdr'

function requireEnv(name) {
  const value = process.env[name]
  if (!value) {
    throw new Error(`${name} is not set`)
  }
  return value
}

function backend(...args) {
  return execFileSync('sh', [BACKEND, ...args], { encoding: 'utf8' }).trim()
}

describe('conversation resume', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'chat' })
    await openConversation(E2E_CONVERSATION)
  })

  it('resumes the closed conversation in herdr and sends into the same session', async () => {
    const replyText = requireEnv('E2E_REPLY_TEXT')

    await waitFor(element(by.id('native-chat-input')))
      .toBeVisible()
      .withTimeout(60000)
    backend('close-tab', E2E_STATE_DIR)

    await waitFor(element(by.text(EMPTY_TEXT)))
      .toBeVisible()
      .withTimeout(60000)
    await waitFor(element(by.text(RESUME_TEXT)))
      .toBeVisible()
      .withTimeout(15000)
    await shot('12-conversation-resume-empty')
    await element(by.text(RESUME_TEXT)).tap()

    await waitFor(element(by.text(EMPTY_TEXT)))
      .not.toBeVisible()
      .withTimeout(90000)
    await waitFor(element(by.id('native-chat-input')))
      .toBeVisible()
      .withTimeout(90000)
    await element(by.id('native-chat-input')).typeText(PROMPT)
    await element(by.id('native-chat-send')).tap()

    await waitFor(element(by.text(PROMPT)).atIndex(0))
      .toBeVisible()
      .withTimeout(30000)
    await waitFor(element(by.text(replyText)).atIndex(0))
      .toBeVisible()
      .withTimeout(90000)

    // One session file only: the resume must have reopened the conversation, not started a new one.
    const journal = backend('journal', E2E_STATE_DIR)
    expect(fs.readFileSync(journal, 'utf8')).toContain(PROMPT)
    await shot('13-conversation-resume')
  })
})
