import { createElement } from 'react'
import { act, create, type ReactTestInstance } from 'react-test-renderer'
import { describe, expect, it, vi } from 'vitest'
import type { RpcResponse } from '../transport/types'
import { findAllByHostType } from '../test-support/react-test-renderer-host-nodes'

const doubles = vi.hoisted(() => ({
  reply: null as RpcResponse | null
}))

vi.mock('react-native', () => ({
  Pressable: 'Pressable',
  StyleSheet: { create: (styles: unknown) => styles, absoluteFillObject: {} },
  Text: 'Text',
  View: 'View'
}))
vi.mock('../transport/host-store', () => ({
  loadHostCatalog: () => Promise.resolve([{ id: 'host-1' }])
}))
vi.mock('../transport/use-all-host-clients', () => ({
  useAllHostClients: () => [{ client: {}, state: 'connected' }]
}))
// The operation's own reader is covered elsewhere; this pins how the screen reads the reply envelope.
vi.mock('../notifications/mobile-push-delivery-test-operations', () => ({
  pushDeliveryTest: {
    request: () => Promise.resolve(doubles.reply),
    interpret: (reply: RpcResponse) =>
      reply.ok ? { accepted: true, value: reply.result } : { accepted: false }
  }
}))

import { NotificationDisplayTest } from './notification-display-test'

async function sendTest(reply: RpcResponse): Promise<string | null> {
  doubles.reply = reply
  let renderer: ReturnType<typeof create> | undefined
  await act(async () => {
    renderer = create(createElement(NotificationDisplayTest, { onTroubleshoot: () => {} }))
  })
  if (!renderer) {
    throw new Error('renderer did not mount')
  }
  const button = findAllByHostType(renderer.root, 'Pressable')
    .find((node: ReactTestInstance) => node.props.accessibilityLabel === 'Send test notification')
  await act(async () => {
    await button?.props.onPress()
  })
  const alert = renderer.root.findAll(
    (node: ReactTestInstance) => node.props.accessibilityRole === 'alert'
  )[0]
  const text = alert ? String(alert.props.children) : null
  renderer.unmount()
  return text
}

describe('NotificationDisplayTest copy', () => {
  it('shows success copy when the desktop accepts the test', async () => {
    const text = await sendTest({ id: 'rpc', ok: true, result: { accepted: true }, _meta: { runtimeId: 'r' } })
    expect(text).toBe('Test notification sent. Check for the notification.')
  })

  it('shows failure copy when the desktop reports unavailable', async () => {
    const text = await sendTest({
      id: 'rpc',
      ok: true,
      result: { accepted: false, reason: 'unavailable' },
      _meta: { runtimeId: 'r' }
    })
    expect(text).toBe('Could not send the test notification. Try again.')
  })
})
