const fs = require('fs')
const path = require('path')
const {
  pairFromEnv,
  openConversation,
  shot,
  E2E_STATE_DIR,
  E2E_CONVERSATION
} = require('./helpers')

const QUESTION = 'Which color?'
// NATIVE_CHAT_INTERRUPTED_STATUS_TEXT in src/shared/native-chat-types.ts.
const INTERRUPTED_TEXT = 'Conversation interrupted'
const CANCELLED_RESULT = 'Ask tool was cancelled by the user'

function requireEnv(name) {
  const value = process.env[name]
  if (!value) {
    throw new Error(`${name} is not set`)
  }
  return value
}

function journalFiles(dir) {
  if (!fs.existsSync(dir)) {
    return []
  }
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const full = path.join(dir, entry.name)
    if (entry.isDirectory()) {
      return journalFiles(full)
    }
    return entry.name.endsWith('.jsonl') ? [full] : []
  })
}

// The text of every ask tool result omp journaled, which is exactly what omp received as the answer.
function askResults() {
  const sessions = path.join(E2E_STATE_DIR, 'home', '.omp', 'agent', 'sessions')
  return journalFiles(sessions).flatMap((file) =>
    fs
      .readFileSync(file, 'utf8')
      .split('\n')
      .filter(Boolean)
      .flatMap((line) => {
        const message = JSON.parse(line).message
        if (message?.role !== 'toolResult' || message.toolName !== 'ask') {
          return []
        }
        return message.content.map((part) => part.text)
      })
  )
}

async function waitForAskResult(text, timeoutMs) {
  const deadline = Date.now() + timeoutMs
  while (!askResults().includes(text)) {
    if (Date.now() > deadline) {
      throw new Error(`omp journal has no ask result: ${text}`)
    }
    await new Promise((resolve) => setTimeout(resolve, 500))
  }
}

// The fixed prompt arms the seeded ask scenario: omp's ask tool waits in its pane for an answer.
async function armAsk(prompt) {
  await element(by.id('native-chat-input')).typeText(prompt)
  await element(by.id('native-chat-send')).tap()
  await waitFor(element(by.id('native-chat-ask')))
    .toBeVisible()
    .withTimeout(90000)
}

describe('omp ask card', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'chat' })
    await openConversation(E2E_CONVERSATION)
  })

  it('shows omp question and options, and tapping one makes omp continue with it', async () => {
    await armAsk(requireEnv('E2E_ASK_PROMPT'))
    await expect(element(by.id('native-chat-ask-question'))).toHaveText(QUESTION)
    await expect(element(by.id('native-chat-ask-option-Red'))).toBeVisible()
    await expect(element(by.id('native-chat-ask-option-Green'))).toBeVisible()
    await expect(element(by.id('native-chat-ask-option-Blue'))).toBeVisible()
    await shot('07-omp-ask-card')

    await element(by.id('native-chat-ask-option-Blue')).tap()
    await waitFor(element(by.id('native-chat-ask')))
      .not.toBeVisible()
      .withTimeout(30000)
    await waitForAskResult('User selected: Blue', 60000)
    await waitFor(element(by.text(requireEnv('E2E_ASK_REPLY'))))
      .toBeVisible()
      .withTimeout(90000)
    await shot('08-omp-ask-answered')
  })

  it('cancel sends Escape: omp records the ask cancelled and the chat shows the turn interrupted', async () => {
    await armAsk(requireEnv('E2E_ASK_PROMPT'))
    await element(by.id('native-chat-ask-cancel')).tap()
    await waitFor(element(by.id('native-chat-ask')))
      .not.toBeVisible()
      .withTimeout(30000)
    await waitForAskResult(CANCELLED_RESULT, 60000)
    await waitFor(element(by.text(INTERRUPTED_TEXT)))
      .toBeVisible()
      .withTimeout(60000)
    await shot('09-omp-ask-cancelled')
  })
})
