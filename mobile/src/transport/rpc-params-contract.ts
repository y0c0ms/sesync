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

// File transfer served by sesync's bridge (docs/BRIDGE.md, "File transfer"). It is a `transfer.*` namespace of its own
// because Orca's catalog already has `files.commitUpload` with other params (a worktree-scoped rename); a method of
// that name with a different shape would answer an Orca-shaped call wrongly. Orca's desktop does not serve these, so it
// answers method_not_found, which is why the composer offers Send file only when the host lists
// `sesync.file-transfer.v1`. Only the upload half is here: the app sends files, it does not pull them.
export type TransferRpcParams = {
  'transfer.startUpload': { name: string; expectedBase64Length?: number }
  // `offset` counts base64 characters already sent, not bytes; chunks arrive in order.
  'transfer.appendUploadChunk': { uploadId: string; offset: number; contentBase64: string }
  'transfer.commitUpload': { uploadId: string }
  'transfer.abortUpload': { uploadId: string }
}
export type TransferRpcMethodName = keyof TransferRpcParams

// The choices of a bare picker command (`/model`) for the session a pane runs, from the engine's `spidair choices`,
// served by sesync's bridge. Orca's catalog does not carry it, so a desktop answers method_not_found.
export type CommandChoicesRpcParams = {
  'session.commandChoices': { terminal: string; command: string }
}
export type CommandChoicesRpcMethodName = keyof CommandChoicesRpcParams

type BridgeRpcParams = MachinesRpcParams & TransferRpcParams & CommandChoicesRpcParams
type BridgeRpcMethodName =
  | MachinesRpcMethodName
  | TransferRpcMethodName
  | CommandChoicesRpcMethodName

type BridgeRpcValue<Method extends BridgeRpcMethodName> = BridgeRpcParams[Method] extends null
  ? void
  : BridgeRpcParams[Method]

export type RpcMethodName = CatalogRpcMethodName | BridgeRpcMethodName

export type RpcParams<Method extends RpcMethodName> = Method extends CatalogRpcMethodName
  ? CatalogRpcParams<Method>
  : Method extends BridgeRpcMethodName
    ? BridgeRpcValue<Method>
    : never

export type RpcSendParams<Method extends RpcMethodName> = Method extends CatalogRpcMethodName
  ? CatalogRpcSendParams<Method>
  : Method extends BridgeRpcMethodName
    ? BridgeRpcValue<Method>
    : never
