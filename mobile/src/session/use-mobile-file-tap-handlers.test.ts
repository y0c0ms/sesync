import { createElement } from 'react'
import { act, create, type ReactTestRenderer } from 'react-test-renderer'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { RpcResponse } from '../transport/types'
import type { UnvalidatedRpcRequestPort } from '../transport/unvalidated-rpc-request-port'
import { useMobileFileTapHandlers } from './use-mobile-file-tap-handlers'
import type * as UnsupportedFeatures from '../agent-hub/unsupported-features'

// Upstream behavior under test: the Agent Hub hide is covered by agent-hub/unsupported-features.test.ts.
vi.mock('../agent-hub/unsupported-features', async (importOriginal) => ({
  ...(await importOriginal<typeof UnsupportedFeatures>()),
  agentHubFeatureShown: () => true
}))

const push = vi.fn()

vi.mock('expo-router', () => ({ useRouter: () => ({ push }) }))
vi.mock('../platform/haptics', () => ({ triggerSelection: vi.fn() }))

type Handlers = ReturnType<typeof useMobileFileTapHandlers>

function ok(result: unknown): RpcResponse {
  return { id: 'rpc', ok: true, result, _meta: { runtimeId: 'runtime-1' } }
}

// The tap resolves through a chain of promises with no timer; draining the microtask queue is the deterministic wait.
async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 10; i += 1) {
    await Promise.resolve()
  }
}

describe('useMobileFileTapHandlers', () => {
  let renderer: ReactTestRenderer | null = null
  let handlers: Handlers | null = null

  beforeEach(() => {
    push.mockClear()
  })

  afterEach(() => {
    act(() => renderer?.unmount())
    renderer = null
    handlers = null
  })

  function createOptions(sendRequest: UnvalidatedRpcRequestPort['sendRequest']) {
    return {
      client: { sendRequest },
      hostId: 'host-1',
      worktreeId: 'wt-1',
      worktreeName: 'Orca',
      activeHandleRef: { current: 'terminal-1' as string | null },
      terminalCwdRef: { current: new Map([['terminal-1', '/repo/sub']]) },
      reportTerminalTapFailure: vi.fn(),
      reportChatTapFailure: vi.fn()
    }
  }

  function Harness({ options }: { options: ReturnType<typeof createOptions> }): null {
    handlers = useMobileFileTapHandlers(options)
    return null
  }

  it('keeps handler identities stable across rerenders', () => {
    const options = createOptions(vi.fn())
    act(() => {
      renderer = create(createElement(Harness, { options }))
    })
    const first = handlers
    act(() => {
      renderer!.update(createElement(Harness, { options: { ...options } }))
    })
    expect(handlers!.handleFileTap).toBe(first!.handleFileTap)
    expect(handlers!.handleNativeChatFileTap).toBe(first!.handleNativeChatFileTap)
  })

  it('dispatches through the latest options after a rerender', () => {
    const firstSendRequest = vi.fn()
    const firstOptions = createOptions(firstSendRequest)
    act(() => {
      renderer = create(createElement(Harness, { options: firstOptions }))
    })

    const latestSendRequest = vi.fn(async () => ok({ exists: false, isDirectory: false }))
    act(() => {
      renderer!.update(
        createElement(Harness, {
          options: { ...firstOptions, client: { sendRequest: latestSendRequest } }
        })
      )
    })
    handlers!.handleFileTap('terminal-1', 'index.ts', null, null)

    expect(firstSendRequest).not.toHaveBeenCalled()
    expect(latestSendRequest).toHaveBeenCalledTimes(1)
  })

  it('resolves terminal taps with the terminal cwd and only the bridge params', async () => {
    const sendRequest = vi.fn(async () => ok({ exists: false, isDirectory: false }))
    act(() => {
      renderer = create(createElement(Harness, { options: createOptions(sendRequest) }))
    })

    handlers!.handleFileTap('terminal-1', 'index.ts', null, null)
    await flushMicrotasks()

    expect(sendRequest).toHaveBeenCalledWith(
      'files.resolveTerminalPath',
      { worktree: 'id:wt-1', pathText: 'index.ts', cwd: '/repo/sub' },
      { timeoutMs: 10_000 }
    )
  })

  it('reports a terminal tap miss instead of a dead tap', async () => {
    const options = createOptions(vi.fn(async () => ok({ exists: false, isDirectory: false })))
    act(() => {
      renderer = create(createElement(Harness, { options }))
    })

    handlers!.handleFileTap('terminal-1', 'index.ts', null, null)
    await flushMicrotasks()

    expect(options.reportTerminalTapFailure).toHaveBeenCalledWith("Couldn't open index.ts")
  })

  it('ignores terminal taps from a non-active handle', () => {
    const sendRequest = vi.fn()
    act(() => {
      renderer = create(createElement(Harness, { options: createOptions(sendRequest) }))
    })

    handlers!.handleFileTap('terminal-2', 'index.ts', null, null)

    expect(sendRequest).not.toHaveBeenCalled()
  })

  it('resolves chat citations against the worktree root and reports a miss', async () => {
    const sendRequest = vi.fn(async () => ok({ exists: false, isDirectory: false }))
    const options = createOptions(sendRequest)
    act(() => {
      renderer = create(createElement(Harness, { options }))
    })

    handlers!.handleNativeChatFileTap('mobile/src/x.ts:12')
    await flushMicrotasks()

    expect(sendRequest).toHaveBeenCalledWith(
      'files.resolveTerminalPath',
      { worktree: 'id:wt-1', pathText: 'mobile/src/x.ts' },
      { timeoutMs: 10_000 }
    )
    expect(options.reportChatTapFailure).toHaveBeenCalledWith("Couldn't open mobile/src/x.ts:12")
  })

  it('resolves chat citations without a terminal handle', async () => {
    const sendRequest = vi.fn(async () => ok({ exists: false, isDirectory: false }))
    const options = {
      ...createOptions(sendRequest),
      activeHandleRef: { current: null as string | null }
    }
    act(() => {
      renderer = create(createElement(Harness, { options }))
    })

    handlers!.handleNativeChatFileTap('src/app.ts')
    await flushMicrotasks()

    expect(sendRequest).toHaveBeenCalledWith(
      'files.resolveTerminalPath',
      { worktree: 'id:wt-1', pathText: 'src/app.ts' },
      { timeoutMs: 10_000 }
    )
  })
})
