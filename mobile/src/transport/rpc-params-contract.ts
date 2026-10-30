// Import types only: parsing the host’s coercing schemas on mobile would change outgoing bytes.
// RpcSendParams describes wire input; RpcParams describes handler output after parsing.
import type {
  RpcMethodName as CatalogRpcMethodName,
  RpcParams as CatalogRpcParams
} from '../../../src/shared/rpc-contract/rpc-params-catalog.generated'
import type { RpcSendParams as CatalogRpcSendParams } from '../../../src/shared/rpc-contract/rpc-send-params'

// Machine-trust methods served by sesync's bridge. Orca's desktop catalog does not carry them, so a
// desktop answers method_not_found. Plain types: their wire shapes have no defaults or optional fields.
export type MachinesRpcParams = {
  'machines.grant': { label: string }
  'machines.accept': {
    name: string
    endpoint: string
    deviceToken: string
    publicKeyB64: string
    grantDeviceId: string
  }
  'machines.list': null
  'machines.forget': { name: string }
  'devices.revoke': { deviceId: string }
}
export type MachinesRpcMethodName = keyof MachinesRpcParams

type MachinesRpcValue<Method extends MachinesRpcMethodName> = MachinesRpcParams[Method] extends null
  ? void
  : MachinesRpcParams[Method]

export type RpcMethodName = CatalogRpcMethodName | MachinesRpcMethodName

export type RpcParams<Method extends RpcMethodName> = Method extends CatalogRpcMethodName
  ? CatalogRpcParams<Method>
  : Method extends MachinesRpcMethodName
    ? MachinesRpcValue<Method>
    : never

export type RpcSendParams<Method extends RpcMethodName> = Method extends CatalogRpcMethodName
  ? CatalogRpcSendParams<Method>
  : Method extends MachinesRpcMethodName
    ? MachinesRpcValue<Method>
    : never
