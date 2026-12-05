import { z } from 'zod'
import { bindDeferredRpcOperation, defineRpcOperation } from '../transport/rpc-operation'
import { rpcResultVariant } from '../transport/rpc-operation-result-reader'
import { machineCatalogSchema, machineTerminalListSchema } from './machine-page-reply-schema'

// Refusals must reach the page as errors: an empty skip would read as a machine with nothing running.
export const machineTerminalListRead = bindDeferredRpcOperation(
  defineRpcOperation({
    name: 'machine.terminal-list',
    method: 'terminal.list',
    acceptance: 'require-result-or-throw-message',
    barrier: 'after-caller-barrier',
    read: rpcResultVariant('machine-terminal-list', machineTerminalListSchema)
  })
)

export const machineCatalogRead = bindDeferredRpcOperation(
  defineRpcOperation({
    name: 'machine.catalog',
    method: 'worktree.ps',
    acceptance: 'require-result-or-throw-message',
    barrier: 'after-caller-barrier',
    read: rpcResultVariant('machine-catalog', machineCatalogSchema)
  })
)

export const machineTerminalSend = bindDeferredRpcOperation(
  defineRpcOperation({
    name: 'machine.terminal-send',
    method: 'terminal.send',
    acceptance: 'require-result-or-throw-message',
    barrier: 'after-caller-barrier',
    read: rpcResultVariant('machine-terminal-send', z.looseObject({}))
  })
)
