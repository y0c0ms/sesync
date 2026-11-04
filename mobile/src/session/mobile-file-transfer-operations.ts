import { z } from 'zod'
import { bindDeferredRpcOperation, defineRpcOperation } from '../transport/rpc-operation'
import { rpcResultVariant } from '../transport/rpc-operation-result-reader'

// The sesync bridge's file transfer methods (docs/BRIDGE.md, "File transfer"). A file of any type goes to the
// host's inbox folder; the commit reply names where it landed.

const uploadSlotSchema = z.looseObject({ uploadId: z.string() })
// `bytes` is what the host stored, which can differ from what was sent only on a host bug, so it is required.
const storedFileSchema = z.looseObject({ path: z.string(), name: z.string(), bytes: z.number() })

export const fileTransferStart = bindDeferredRpcOperation(
  defineRpcOperation({
    name: 'transfer.start-upload',
    method: 'transfer.startUpload',
    acceptance: 'require-result-or-throw-message',
    barrier: 'after-caller-barrier',
    read: rpcResultVariant('file-upload-slot', uploadSlotSchema)
  })
)

export const fileTransferAppend = bindDeferredRpcOperation(
  defineRpcOperation({
    name: 'transfer.append-upload-chunk',
    method: 'transfer.appendUploadChunk',
    acceptance: 'require-result-or-throw-message',
    barrier: 'after-caller-barrier',
    read: rpcResultVariant('file-upload-chunk-appended', z.unknown())
  })
)

export const fileTransferCommit = bindDeferredRpcOperation(
  defineRpcOperation({
    name: 'transfer.commit-upload',
    method: 'transfer.commitUpload',
    acceptance: 'require-result-or-throw-message',
    barrier: 'after-caller-barrier',
    read: rpcResultVariant('file-upload-stored', storedFileSchema)
  })
)

// Abort cleanup must not replace the upload error the caller is about to report.
export const fileTransferAbort = bindDeferredRpcOperation(
  defineRpcOperation({
    name: 'transfer.abort-upload-or-skip',
    method: 'transfer.abortUpload',
    acceptance: 'success-result-or-skip',
    barrier: 'after-caller-barrier',
    read: rpcResultVariant('file-upload-aborted', z.unknown())
  })
)

export type MobileFileTransferRpcSender = Parameters<typeof fileTransferStart.request>[0]
