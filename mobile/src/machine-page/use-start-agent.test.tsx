import { act } from 'react-test-renderer'
import { afterEach, describe, expect, it, vi, type Mock } from 'vitest'
import type { RpcResponse } from '../transport/types'
import type { RpcClient } from '../transport/rpc-client'
import { stubRpcClient } from '../transport/rpc-client-test-stub'
import { trackRenderers } from './machine-page-test-tree'

const host = vi.hoisted(() => {
  const holder: { client: RpcClient | null } = { client: null }
  return holder
})
const readiness = vi.hoisted(() => ({ waitForPaneAgentReady: vi.fn() }))

vi.mock('react-native', () => ({
  StyleSheet: { create: (styles: unknown) => styles, hairlineWidth: 1 }
}))
vi.mock('../transport/host-client-hooks', () => ({
  useHostClient: () => ({ client: host.client, clientId: 'client-1', state: 'connected' })
}))
vi.mock('./machine-agent-readiness', () => readiness)

import { useStartAgent, type StartAgentResult } from './use-start-agent'
import type { StartAgentInput } from './machine-start-plan'

const tree = trackRenderers()
afterEach(() => {
  tree.unmount()
  readiness.waitForPaneAgentReady.mockReset()
})

type SendRequest = (method: string, params: unknown) => Promise<RpcResponse>

function fakeHost(): Mock<SendRequest> {
  const sendRequest = vi.fn<SendRequest>(async (method) => {
    if (method === 'session.tabs.createTerminal') {
      return {
        id: 'r',
        ok: true,
        result: { tab: { type: 'terminal', id: 'term_new', title: 't', terminal: 'term_new' } }
      }
    }
    return { id: 'r', ok: true, result: { accepted: true } }
  })
  host.client = stubRpcClient({ sendRequest })
  return sendRequest
}

function mountHook(): { start: (input: StartAgentInput) => Promise<StartAgentResult> } {
  const handle: { start?: (input: StartAgentInput) => Promise<StartAgentResult> } = {}
  function Probe() {
    handle.start = useStartAgent('host-1').start
    return null
  }
  tree.mount(Probe, {})
  if (handle.start === undefined) {
    throw new Error('the hook did not mount')
  }
  return { start: handle.start }
}

const INPUT: StartAgentInput = {
  harness: 'pi',
  folder: { worktreeId: 'repo-1::/w/alpha', path: '/w/alpha' },
  prompt: 'do the thing'
}

describe('useStartAgent first prompt', () => {
  it('types the prompt once the agent reports ready', async () => {
    const sendRequest = fakeHost()
    readiness.waitForPaneAgentReady.mockResolvedValue(true)
    const { start } = mountHook()
    let result: StartAgentResult | undefined
    await act(async () => {
      result = await start(INPUT)
    })
    expect(result).toEqual({ ok: true, handle: 'term_new' })
    expect(sendRequest.mock.calls.filter((call) => call[0] === 'terminal.send')).toEqual([
      ['terminal.send', { terminal: 'term_new', text: 'do the thing', enter: true }]
    ])
  })

  it('keeps the pane and warns when the agent never reports ready', async () => {
    const sendRequest = fakeHost()
    readiness.waitForPaneAgentReady.mockResolvedValue(false)
    const { start } = mountHook()
    let result: StartAgentResult | undefined
    await act(async () => {
      result = await start(INPUT)
    })
    expect(result).toEqual({
      ok: true,
      handle: 'term_new',
      warning: 'The agent did not report ready within 20 seconds, so the first prompt was not sent.'
    })
    expect(sendRequest.mock.calls.filter((call) => call[0] === 'terminal.send')).toEqual([])
  })

  it('keeps the pane and warns when a startup line does not reach it', async () => {
    const sendRequest = fakeHost()
    sendRequest.mockImplementation(async (method) =>
      method === 'terminal.send'
        ? {
            id: 'r',
            ok: false,
            error: { code: 'send_failed', message: 'agent w5:p33 is not an active named agent' }
          }
        : method === 'session.tabs.createTerminal'
          ? {
              id: 'r',
              ok: true,
              result: { tab: { type: 'terminal', id: 'term_new', terminal: 'term_new' } }
            }
          : { id: 'r', ok: true, result: { accepted: true } }
    )
    const { start } = mountHook()
    let result: StartAgentResult | undefined
    await act(async () => {
      result = await start({ ...INPUT, harness: 'spidair', prompt: '' })
    })
    expect(result).toEqual({
      ok: true,
      handle: 'term_new',
      warning: 'agent w5:p33 is not an active named agent'
    })
    expect(readiness.waitForPaneAgentReady).not.toHaveBeenCalled()
  })

  it('fails the start when the pane cannot be created', async () => {
    const sendRequest = fakeHost()
    sendRequest.mockImplementation(async () => ({
      id: 'r',
      ok: false,
      error: { code: 'bad_request', message: 'this host cannot start the agent' }
    }))
    const { start } = mountHook()
    let result: StartAgentResult | undefined
    await act(async () => {
      result = await start(INPUT)
    })
    expect(result).toEqual({ ok: false, error: 'this host cannot start the agent' })
    expect(sendRequest).toHaveBeenCalledTimes(1)
  })
})
