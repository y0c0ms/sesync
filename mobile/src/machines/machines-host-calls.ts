import type { RpcOperationSender } from '../transport/rpc-operation-sender'
import { isMethodNotFoundRefusal } from '../transport/rpc-acceptance-policies'
import { hostStatusProbe } from '../transport/host-status-probe-operations'
import type { RpcResponse } from '../transport/types'
import type { MachineCall, MachineHostCalls, MachineListing } from './machine-link'
import {
  deviceRevokeOperation,
  machineAcceptOperation,
  machineForgetOperation,
  machineGrantOperation,
  machinesListOperation
} from './machines-operations'

// Read a reply through its operation's own interpretation; a method_not_found refusal is its own reason, not a refusal.
async function callMachine<T>(
  send: () => Promise<RpcResponse>,
  interpret: (reply: RpcResponse) => T
): Promise<MachineCall<T>> {
  let reply: RpcResponse
  try {
    reply = await send()
  } catch (error) {
    return { ok: false, reason: 'failed', code: null, message: messageOf(error) }
  }
  if (isMethodNotFoundRefusal(reply)) {
    return { ok: false, reason: 'unavailable', code: 'method_not_found', message: '' }
  }
  if (!reply.ok) {
    return { ok: false, reason: 'refused', code: reply.error.code, message: reply.error.message }
  }
  try {
    return { ok: true, value: interpret(reply) }
  } catch (error) {
    return { ok: false, reason: 'failed', code: null, message: messageOf(error) }
  }
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

export function machineHostCalls(client: RpcOperationSender): MachineHostCalls {
  return {
    grant: (label) =>
      callMachine(
        () => machineGrantOperation.request(client, { label }),
        (reply) => machineGrantOperation.interpret(reply)
      ),
    accept: (params) =>
      callMachine(
        () => machineAcceptOperation.request(client, params),
        (reply) => machineAcceptOperation.interpret(reply)
      ),
    forget: (name) =>
      callMachine(
        () => machineForgetOperation.request(client, { name }),
        (reply) => machineForgetOperation.interpret(reply)
      ),
    revoke: (deviceId) =>
      callMachine(
        () => deviceRevokeOperation.request(client, { deviceId }),
        (reply) => deviceRevokeOperation.interpret(reply)
      )
  }
}

export async function readMachineListing(client: RpcOperationSender): Promise<MachineListing> {
  const listed = await callMachine(
    () => machinesListOperation.request(client),
    (reply) => machinesListOperation.interpret(reply)
  )
  if (listed.ok) {
    return { kind: 'ready', entries: listed.value.machines }
  }
  if (listed.reason === 'unavailable') {
    return { kind: 'unavailable' }
  }
  return { kind: 'failed', message: listed.message }
}

// The machine's own name comes from status.get; null when it cannot be read, so the caller falls back to the last name seen.
export async function readMachineName(client: RpcOperationSender): Promise<string | null> {
  try {
    const accepted = hostStatusProbe.interpret(await hostStatusProbe.request(client))
    return accepted.accepted ? (accepted.value.machineName ?? null) : null
  } catch {
    return null
  }
}
