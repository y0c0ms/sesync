import { createElement } from 'react'
import { act, create, type ReactTestRenderer } from 'react-test-renderer'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { AskPrompt } from '../../../src/shared/native-chat-ask'
import type { RpcClient } from '../transport/rpc-client'
import { useMobileNativeChatAnswerSend } from './use-mobile-native-chat-answer-send'
import { useNativeChatAcceptedAction } from './use-native-chat-action-outcomes'
import { resetMobileNativeChatStaleInputForTests } from './native-chat/mobile-native-chat-stale-input'
import { resetMobileNativeChatTerminalWritesForTests } from './native-chat/mobile-native-chat-terminal-write-lock'

vi.mock('../terminal/worker-terminal-takeover-report', () => ({
  reportWorkerTerminalUserInput: vi.fn()
}))

const prompt: AskPrompt = {
  questions: [{ question: 'Pick', multiSelect: true, options: [{ label: 'A' }, { label: 'B' }] }]
}
let renderer: ReactTestRenderer | undefined
beforeEach(() => {
  vi.useFakeTimers()
  resetMobileNativeChatStaleInputForTests()
  resetMobileNativeChatTerminalWritesForTests()
})
afterEach(() => {
  act(() => renderer?.unmount())
  vi.useRealTimers()
})

function mount(live: AskPrompt | null) {
  const sendRequest = vi.fn<RpcClient['sendRequest']>().mockResolvedValue({
    id: 'send',
    ok: true,
    result: { send: { accepted: true } }
  })
  const client: RpcClient = {
    sendRequest,
    subscribe: () => () => {},
    updateTerminalSubscriptionViewport: () => {},
    getState: () => 'connected',
    getReconnectAttempt: () => 0,
    getLastConnectedAt: () => 1,
    onStateChange: () => () => {},
    notifyForeground: () => {},
    close: () => {}
  }
  const onSendError = vi.fn()
  const onAccepted = vi.fn()
  let answer: ReturnType<typeof useMobileNativeChatAnswerSend>['answerAsk'] | undefined
  function Probe(): null {
    const sender = useMobileNativeChatAnswerSend({
      client,
      enabled: true,
      handleRef: { current: 'terminal' },
      deviceTokenRef: { current: 'device' },
      agentRef: { current: 'omp' },
      liveAskRef: { current: live },
      sessionId: 'session',
      streamIdentity: 'host\0folder\0tab\0session',
      onSendError
    })
    answer = useNativeChatAcceptedAction(sender.answerAsk, onAccepted)
    return null
  }
  act(() => {
    renderer = create(createElement(Probe))
  })
  return {
    sendRequest,
    onSendError,
    onAccepted,
    answer: () => {
      if (!answer) {
        throw new Error('Answer hook did not mount')
      }
      return answer(prompt, [{ indices: [0, 1] }])
    }
  }
}

describe('omp ask answers', () => {
  it('sends the selector keys paced while the live ask is this prompt', async () => {
    const f = mount(prompt)
    let sent: Promise<boolean> | undefined
    await act(async () => {
      sent = f.answer()
    })
    await act(async () => {
      await vi.runAllTimersAsync()
    })
    await expect(sent).resolves.toBe(true)
    const up = '\x1b[A'
    const down = '\x1b[B'
    const texts = [up, up, up, ' ', up, up, up, down, ' ', '\r']
    const sends = f.sendRequest.mock.calls.filter(([method]) => method === 'terminal.send')
    expect(sends.map(([, params]) => params)).toEqual(
      texts.map((text) => expect.objectContaining({ terminal: 'terminal', text }))
    )
    expect(f.onAccepted).toHaveBeenCalledOnce()
  })

  it('sends nothing when no live ask shows the prompt, and reports why', async () => {
    const f = mount(null)
    await expect(f.answer()).resolves.toBe(false)
    expect(f.sendRequest).not.toHaveBeenCalled()
    expect(f.onAccepted).not.toHaveBeenCalled()
    expect(f.onSendError).toHaveBeenCalledWith(
      'Answer not sent — omp is no longer asking this question'
    )
  })

  it('sends nothing when the live ask is a different question', async () => {
    const f = mount({
      questions: [
        { question: 'Other?', multiSelect: true, options: [{ label: 'A' }, { label: 'B' }] }
      ]
    })
    await expect(f.answer()).resolves.toBe(false)
    expect(f.sendRequest).not.toHaveBeenCalled()
  })
})
