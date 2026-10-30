import { bindDeferredRpcOperation, defineRpcOperation } from '../transport/rpc-operation'
import { rpcResultVariant } from '../transport/rpc-operation-result-reader'
import {
  deviceRevokeSchema,
  machineAcceptSchema,
  machineForgetSchema,
  machineGrantSchema,
  machinesListSchema
} from './machines-reply-schema'

// Refusals stay as RpcResponse so the caller can tell method_not_found (older bridge) from a bridge refusal.
export const machinesListOperation = bindDeferredRpcOperation(
  defineRpcOperation({
    name: 'machines.list',
    method: 'machines.list',
    acceptance: 'require-result-or-throw-message',
    barrier: 'after-caller-barrier',
    read: rpcResultVariant('machines-list', machinesListSchema)
  })
)

export const machineGrantOperation = bindDeferredRpcOperation(
  defineRpcOperation({
    name: 'machines.grant',
    method: 'machines.grant',
    acceptance: 'require-result-or-throw-message',
    barrier: 'after-caller-barrier',
    read: rpcResultVariant('machine-grant', machineGrantSchema)
  })
)

export const machineAcceptOperation = bindDeferredRpcOperation(
  defineRpcOperation({
    name: 'machines.accept',
    method: 'machines.accept',
    acceptance: 'require-result-or-throw-message',
    barrier: 'after-caller-barrier',
    read: rpcResultVariant('machine-accept', machineAcceptSchema)
  })
)

export const machineForgetOperation = bindDeferredRpcOperation(
  defineRpcOperation({
    name: 'machines.forget',
    method: 'machines.forget',
    acceptance: 'require-result-or-throw-message',
    barrier: 'after-caller-barrier',
    read: rpcResultVariant('machine-forget', machineForgetSchema)
  })
)

export const deviceRevokeOperation = bindDeferredRpcOperation(
  defineRpcOperation({
    name: 'devices.revoke',
    method: 'devices.revoke',
    acceptance: 'require-result-or-throw-message',
    barrier: 'after-caller-barrier',
    read: rpcResultVariant('device-revoke', deviceRevokeSchema)
  })
)
