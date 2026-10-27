import { createElement } from 'react'
import { act, create, type ReactTestRenderer } from 'react-test-renderer'
import { beforeEach, describe, expect, it, vi, type Mock } from 'vitest'
import { useHostClient } from '../transport/host-client-hooks'
import type { RpcClient } from '../transport/rpc-client'
import type { ConnectionState } from '../transport/types'
import { subscribeToDesktopNotifications } from './mobile-notifications'
import { useHostDesktopNotifications } from './use-host-desktop-notifications'

vi.mock('../transport/host-client-hooks', () => ({ useHostClient: vi.fn() }))
vi.mock('./mobile-notifications', () => ({ subscribeToDesktopNotifications: vi.fn() }))

type HostClientValue = {
  client: RpcClient | null
  clientId: string | null
  state: ConnectionState
}

const clientA = { id: 'client-a' } as unknown as RpcClient
const clientB = { id: 'client-b' } as unknown as RpcClient

let renderer: ReactTestRenderer | null = null
let hostClient: HostClientValue = { client: null, clientId: null, state: 'disconnected' }
const unsubscribes: Mock<() => void>[] = []

function Harness(props: { hostId: string | undefined }): null {
  useHostDesktopNotifications(props.hostId)
  return null
}

function renderHarness(hostId: string | undefined): Promise<void> {
  return act(async () => {
    if (renderer) {
      renderer.update(createElement(Harness, { hostId }))
    } else {
      renderer = create(createElement(Harness, { hostId }))
    }
  })
}

function connect(client: RpcClient | null, state: ConnectionState): void {
  hostClient = { client, clientId: client ? 'id' : null, state }
}

beforeEach(() => {
  unsubscribes.length = 0
  renderer = null
  hostClient = { client: null, clientId: null, state: 'disconnected' }
  vi.mocked(useHostClient).mockImplementation(() => hostClient)
  vi.mocked(subscribeToDesktopNotifications).mockReset()
  vi.mocked(subscribeToDesktopNotifications).mockImplementation(() => {
    const unsubscribe = vi.fn()
    unsubscribes.push(unsubscribe)
    return unsubscribe
  })
})

describe('useHostDesktopNotifications', () => {
  it('subscribes the route host once its client is connected', async () => {
    connect(clientA, 'connected')
    await renderHarness('host-1')
    expect(subscribeToDesktopNotifications).toHaveBeenCalledTimes(1)
    expect(subscribeToDesktopNotifications).toHaveBeenCalledWith(clientA, 'host-1')
  })

  it('waits for the connection and subscribes when it is reached', async () => {
    connect(clientA, 'handshaking')
    await renderHarness('host-1')
    expect(subscribeToDesktopNotifications).not.toHaveBeenCalled()

    connect(clientA, 'connected')
    await renderHarness('host-1')
    expect(subscribeToDesktopNotifications).toHaveBeenCalledTimes(1)
  })

  it('drops the stream when the connection leaves connected, and again on unmount', async () => {
    connect(clientA, 'connected')
    await renderHarness('host-1')
    expect(unsubscribes).toHaveLength(1)

    connect(clientA, 'reconnecting')
    await renderHarness('host-1')
    expect(unsubscribes[0]).toHaveBeenCalledTimes(1)

    connect(clientA, 'connected')
    await renderHarness('host-1')
    expect(subscribeToDesktopNotifications).toHaveBeenCalledTimes(2)

    await act(async () => {
      renderer?.unmount()
    })
    expect(unsubscribes[1]).toHaveBeenCalledTimes(1)
  })

  it('moves the stream when the route changes host', async () => {
    connect(clientA, 'connected')
    await renderHarness('host-1')

    connect(clientB, 'connected')
    await renderHarness('host-2')
    expect(unsubscribes[0]).toHaveBeenCalledTimes(1)
    expect(subscribeToDesktopNotifications).toHaveBeenLastCalledWith(clientB, 'host-2')
  })

  it('subscribes nothing without a host id', async () => {
    connect(clientA, 'connected')
    await renderHarness(undefined)
    expect(subscribeToDesktopNotifications).not.toHaveBeenCalled()
  })
})
