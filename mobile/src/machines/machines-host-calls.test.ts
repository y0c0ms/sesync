import { describe, expect, it } from 'vitest'
import type { RpcOperationSender } from '../transport/rpc-operation-sender'
import type { RpcResponse } from '../transport/types'
import { machineHostCalls, readMachineListing, readMachineName } from './machines-host-calls'

// Replies every request with `reply`, or rejects with it when it is an Error; records the sent frames.
function bridgeReplying(reply: RpcResponse | Error) {
  const sent: { method: string; params: unknown }[] = []
  const client: RpcOperationSender = {
    sendRequest: async (method, params) => {
      sent.push({ method, params })
      if (reply instanceof Error) {
        throw reply
      }
      return reply
    }
  }
  return { client, sent }
}

const refusal = (code: string, message: string): RpcResponse => ({
  id: 'r',
  ok: false,
  error: { code, message }
})

describe('machine host calls', () => {
  it('sends a grant as machines.grant with the label and reads the new device', async () => {
    const { client, sent } = bridgeReplying({
      id: 'r',
      ok: true,
      result: { deviceId: 'dev-1', deviceToken: 'tok', publicKeyB64: 'pk' }
    })
    expect(await machineHostCalls(client).grant('a-host')).toEqual({
      ok: true,
      value: { deviceId: 'dev-1', deviceToken: 'tok', publicKeyB64: 'pk' }
    })
    expect(sent).toEqual([{ method: 'machines.grant', params: { label: 'a-host' } }])
  })

  it('reports a bridge without the method as unavailable, whatever the call', async () => {
    const { client } = bridgeReplying(refusal('method_not_found', 'unknown method'))
    expect(await machineHostCalls(client).forget('b-host')).toEqual({
      ok: false,
      reason: 'unavailable',
      code: 'method_not_found',
      message: ''
    })
  })

  it('keeps a bridge refusal code, so a caller can tell not_found from forbidden', async () => {
    const { client } = bridgeReplying(refusal('not_found', 'no machine named "b-host"'))
    expect(await machineHostCalls(client).forget('b-host')).toEqual({
      ok: false,
      reason: 'refused',
      code: 'not_found',
      message: 'no machine named "b-host"'
    })
  })

  it('treats a reply it cannot read as failed, never as a value', async () => {
    const { client } = bridgeReplying({ id: 'r', ok: true, result: { grantDeviceId: 42 } })
    expect(await machineHostCalls(client).forget('b-host')).toMatchObject({
      ok: false,
      reason: 'failed'
    })
  })

  it('treats a rejected transport call as failed, with its message', async () => {
    const { client } = bridgeReplying(new Error('socket closed'))
    expect(await machineHostCalls(client).revoke('dev-1')).toEqual({
      ok: false,
      reason: 'failed',
      code: null,
      message: 'socket closed'
    })
  })

  it('reads the machine list, and marks a bridge without machines.list unavailable', async () => {
    const listed = bridgeReplying({
      id: 'r',
      ok: true,
      result: {
        machines: [{ name: 'b-host', endpoint: 'ws://b:6768', grantDeviceId: 'dev-1' }]
      }
    })
    expect(await readMachineListing(listed.client)).toEqual({
      kind: 'ready',
      entries: [{ name: 'b-host', endpoint: 'ws://b:6768', grantDeviceId: 'dev-1' }]
    })
    expect(listed.sent).toEqual([{ method: 'machines.list', params: undefined }])

    const old = bridgeReplying(refusal('method_not_found', 'unknown method'))
    expect(await readMachineListing(old.client)).toEqual({ kind: 'unavailable' })
  })

  it('reads the machine name from status.get, and returns null when it cannot be read', async () => {
    const named = bridgeReplying({
      id: 'r',
      ok: true,
      result: { machineName: 'yocomsmain', capabilities: [] }
    })
    expect(await readMachineName(named.client)).toBe('yocomsmain')
    expect(named.sent).toEqual([{ method: 'status.get', params: undefined }])

    const refused = bridgeReplying(refusal('forbidden', 'no'))
    expect(await readMachineName(refused.client)).toBeNull()
  })
})
