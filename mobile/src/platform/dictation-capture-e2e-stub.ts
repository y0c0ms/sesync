import { MOBILE_DICTATION_PCM_SAMPLE_RATE } from '../hooks/mobile-dictation-pending-audio-budget'
import {
  DICTATION_CAPTURE_DRAIN_INTERVAL_MS,
  type DictationCapture,
  type DictationCaptureChunk
} from './dictation-capture-contract'

// The Detox emulator runs with -no-audio: this stands in for its silent microphone, e2e builds only.
// One drain interval of 16-bit mono PCM.
const CHUNK_BYTES =
  (MOBILE_DICTATION_PCM_SAMPLE_RATE * 2 * DICTATION_CAPTURE_DRAIN_INTERVAL_MS) / 1000

const handlers = new Set<(chunk: DictationCaptureChunk) => void>()
let stopInterval: (() => void) | null = null

function emitSilentChunk(): void {
  const chunk: DictationCaptureChunk = { data: new Uint8Array(CHUNK_BYTES), droppedBytes: 0 }
  for (const handler of handlers) {
    handler(chunk)
  }
}

function stopTimer(): void {
  stopInterval?.()
  stopInterval = null
}

export const e2eDictationCapture: DictationCapture = {
  open: async () => ({ ok: true }),
  begin: () => {
    if (stopInterval === null) {
      const timer = setInterval(emitSilentChunk, DICTATION_CAPTURE_DRAIN_INTERVAL_MS)
      stopInterval = () => clearInterval(timer)
      // The bridge refuses a finish with no audio, so the first chunk goes out at start.
      emitSilentChunk()
    }
    return true
  },
  end: async () => {
    stopTimer()
  },
  release: stopTimer,
  onChunk: (handler) => {
    handlers.add(handler)
    return {
      remove: () => {
        handlers.delete(handler)
      }
    }
  },
  onInterruption: () => ({ remove: () => {} })
}
