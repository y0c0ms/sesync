// Composer dictation: the mic records, the bridge transcribes, and the transcript lands in the draft unsent.
//
// Audio: the emulator runs with -no-audio, so its microphone is silent. The e2e build (AGENTHUB_E2E=1, which
// build.sh also passes as EXPO_PUBLIC_AGENTHUB_E2E=1) swaps the native capture for
// mobile/src/platform/dictation-capture-e2e-stub.ts, which streams silent 16 kHz PCM. Nothing else is stubbed:
// the bridge is real, and its whisper server is backend.sh's fake, which answers every request with
// "hello from the fake whisper" and appends one line per request to E2E_WHISPER_REQUESTS.
const fs = require('fs')
const { pairFromEnv, openConversation, shot, E2E_CONVERSATION } = require('./helpers')

const TRANSCRIPT = '[TRANSCRIBED] hello from the fake whisper'

function whisperRequests() {
  const file = process.env.E2E_WHISPER_REQUESTS
  if (!file) {
    throw new Error('E2E_WHISPER_REQUESTS is not set; run fork/e2e/run.sh test')
  }
  return fs.existsSync(file) ? fs.readFileSync(file, 'utf8').split('\n').filter(Boolean).length : 0
}

describe('dictation', () => {
  beforeAll(async () => {
    await pairFromEnv({ sessionView: 'chat' })
    await openConversation(E2E_CONVERSATION)
  })

  it('records from the composer mic and inserts the transcript without sending it', async () => {
    await waitFor(element(by.id('native-chat-input')))
      .toBeVisible()
      .withTimeout(60000)
    await waitFor(element(by.label('Dictate')))
      .toBeVisible()
      .withTimeout(30000)
    await shot('dictation-composer-mic')

    const requestsBefore = whisperRequests()
    await element(by.label('Dictate')).tap()
    await waitFor(element(by.label('Stop dictation')))
      .toBeVisible()
      .withTimeout(30000)
    // Let the stub stream a few chunks before stopping.
    await new Promise((resolve) => setTimeout(resolve, 1500))
    await element(by.label('Stop dictation')).tap()

    // Still in the draft: a send would have cleared the composer.
    await waitFor(element(by.id('native-chat-input')))
      .toHaveText(TRANSCRIPT)
      .withTimeout(60000)
    // Plain check: Detox's global expect takes matchers, not numbers.
    if (whisperRequests() <= requestsBefore) {
      throw new Error('the bridge did not send the recording to the fake whisper')
    }
    await shot('dictation-composer-inserted')
  })
})
