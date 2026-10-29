import { createElement } from 'react'
import { act, create, type ReactTestRenderer } from 'react-test-renderer'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { AskPrompt } from '../../../src/shared/native-chat-ask'
import type { RpcClient } from '../transport/rpc-client'
import { markRpcDeliveryUnknown } from '../transport/rpc-delivery-ambiguity'
import { useMobileNativeChatCancelAsk } from './use-mobile-native-chat-cancel-ask'

let renderer: ReactTestRenderer | undefined
afterEach(() => act(() => renderer?.unmount()))

function fixture(agent = 'claude', live: AskPrompt | null = null) {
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
  const cancelPending = vi.fn()
  const onSendError = vi.fn()
  const agentRef = { current: agent }
  const liveAskRef = { current: live }
  let cancelAsk: (() => Promise<boolean>) | undefined
  function Probe(): null {
    cancelAsk = useMobileNativeChatCancelAsk({
      client,
      enabled: true,
      handleRef: { current: 'terminal' },
      deviceTokenRef: { current: 'device' },
      agentRef,
      liveAskRef,
      cancelPending,
      onSendError
    })
    return null
  }
  act(() => {
    renderer = create(createElement(Probe))
  })
  return {
    sendRequest,
    cancelPending,
    onSendError,
    agentRef,
    cancel: () => {
      if (!cancelAsk) {
        throw new Error('Cancel hook did not mount')
      }
      return cancelAsk()
    }
  }
}

describe('mobile question rejection', () => {
  it('refuses omp cancel while no live ask is on screen, since Escape would interrupt its turn', async () => {
    const f = fixture('omp')
    await expect(f.cancel()).resolves.toBe(false)
    expect(f.sendRequest).not.toHaveBeenCalled()
    expect(f.cancelPending).toHaveBeenCalledOnce()
    expect(f.onSendError).toHaveBeenCalledWith('Cancel not sent — omp is not asking')
  })
  it('sends Escape to omp while its live ask is shown', async () => {
    const live: AskPrompt = {
      questions: [{ question: 'Pick', multiSelect: false, options: [{ label: 'A' }] }]
    }
    const f = fixture('omp', live)
    await expect(f.cancel()).resolves.toBe(true)
    expect(f.sendRequest).toHaveBeenCalledWith(
      'terminal.send',
      expect.objectContaining({ terminal: 'terminal', text: '\x1b', enter: false }),
      expect.anything()
    )
  })
  it('cancels pending answer writes then sends exactly one Escape without submitting', async () => {
    const f = fixture()
    await expect(f.cancel()).resolves.toBe(true)
    expect(f.cancelPending).toHaveBeenCalledOnce()
    const sends = f.sendRequest.mock.calls.filter(([method]) => method === 'terminal.send')
    expect(sends).toHaveLength(1)
    expect(f.sendRequest).toHaveBeenCalledWith(
      'terminal.send',
      {
        terminal: 'terminal',
        text: '\x1b',
        enter: false,
        requireWriteSettlement: true,
        client: { id: 'device', type: 'mobile' }
      },
      { timeoutMs: 15_000, budgetSpansConnect: true }
    )
    expect(f.cancelPending.mock.invocationCallOrder[0]).toBeLessThan(
      f.sendRequest.mock.invocationCallOrder[0]!
    )
    expect(f.onSendError).not.toHaveBeenCalled()
  })

  it('reports ambiguous rejection delivery without retrying into a changed selector', async () => {
    const f = fixture()
    f.sendRequest.mockRejectedValue(markRpcDeliveryUnknown(new Error('connection lost')))
    await expect(f.cancel()).resolves.toBe(false)
    expect(f.sendRequest).toHaveBeenCalledOnce()
    expect(f.onSendError).toHaveBeenCalledWith('Cancel unconfirmed — check chat before retrying')
  })
})
