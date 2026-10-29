const fs = require('fs')
const path = require('path')
const { E2E_STATE_DIR, shot } = require('./helpers')

const QUESTION = 'Which color?'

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
  try {
    await waitFor(element(by.id('native-chat-ask')))
      .toBeVisible()
      .withTimeout(90000)
  } catch (error) {
    await shot('ask-card-missing')
    throw error
  }
}

module.exports = { QUESTION, requireEnv, waitForAskResult, armAsk }
