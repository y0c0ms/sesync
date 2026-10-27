const fs = require('fs')
const path = require('path')
const { pairFromEnv, openConversation, shot, E2E_STATE_DIR, E2E_CONVERSATION } = require('./helpers')

// Written by the approval scenario only when the bash tool runs (approve path).
const APPROVED_MARKER = path.join(E2E_STATE_DIR, 'project', 'e2e-approved.txt')

function requireEnv(name) {
  const value = process.env[name]
  if (!value) {
    throw new Error(`${name} is not set`)
  }
  return value
}

async function waitForMarker(file, timeoutMs) {
  const deadline = Date.now() + timeoutMs
  while (!fs.existsSync(file)) {
    if (Date.now() > deadline) {
      throw new Error(`marker not written: ${file}`)
    }
    await new Promise((resolve) => setTimeout(resolve, 500))
  }
}

// The fixed prompt arms the seeded approval scenario; the pane then blocks on the approval.
async function armApproval(prompt) {
  await element(by.id('native-chat-input')).typeText(prompt)
  await element(by.id('native-chat-send')).tap()
  await waitFor(element(by.id('native-chat-approval-card')))
    .toBeVisible()
    .withTimeout(90000)
}

async function waitForCardGone() {
  await waitFor(element(by.id('native-chat-approval-card')))
    .not.toBeVisible()
    .withTimeout(30000)
}

describe('approval card', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'chat' })
    await openConversation(E2E_CONVERSATION)
  })

  it('denies the seeded approval without running the tool', async () => {
    await armApproval(requireEnv('E2E_APPROVAL_PROMPT'))
    await element(by.id('native-chat-approval-deny')).tap()
    await waitForCardGone()
    // Deny sends ESC; the scenario writes the marker only when the tool runs.
    if (fs.existsSync(APPROVED_MARKER)) {
      throw new Error('deny ran the tool: approval marker exists')
    }
    await shot('05-approval-deny')
  })

  it('approves an approval card and the tool runs', async () => {
    await armApproval(requireEnv('E2E_APPROVAL_PROMPT'))
    await element(by.id('native-chat-approval-allow')).tap()
    await waitForCardGone()
    await waitForMarker(APPROVED_MARKER, 60000)
    await shot('06-approval-approve')
  })
})
