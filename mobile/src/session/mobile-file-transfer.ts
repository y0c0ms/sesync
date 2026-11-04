import {
  fileTransferAbort,
  fileTransferAppend,
  fileTransferCommit,
  fileTransferStart,
  type MobileFileTransferRpcSender
} from './mobile-file-transfer-operations'

// 384 KiB of bytes is 512 KiB of base64, the most the host takes in one chunk. It is a multiple of 3, so no chunk
// ends inside a base64 group and every chunk but the last carries no padding.
export const MOBILE_FILE_TRANSFER_CHUNK_BYTES = 384 * 1024
// The host refuses more (docs/BRIDGE.md, "File transfer").
export const MOBILE_FILE_TRANSFER_MAX_BYTES = 2 * 1024 * 1024 * 1024

/** A file read a piece at a time, so a large file is never held in memory whole. */
export type MobileFileSource = {
  readonly size: number
  /** Up to `length` bytes from the current position; an empty result means the end. */
  readBytes(length: number): Uint8Array
}

export type MobileFileTransferResult = {
  /** Where the host stored it. */
  readonly path: string
  readonly name: string
  readonly bytes: number
}

export class MobileFileTooLargeForTransferError extends Error {
  constructor(name: string) {
    super(`${name} is over 2 GB`)
    this.name = 'MobileFileTooLargeForTransferError'
  }
}

const BASE64_ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'

/** Standard padded base64 of `bytes`. Hermes has no btoa for binary data, so this does not depend on it. */
export function encodeBase64(bytes: Uint8Array): string {
  let out = ''
  let index = 0
  for (; index + 2 < bytes.length; index += 3) {
    const triple = (bytes[index]! << 16) | (bytes[index + 1]! << 8) | bytes[index + 2]!
    out +=
      BASE64_ALPHABET[(triple >> 18) & 63]! +
      BASE64_ALPHABET[(triple >> 12) & 63]! +
      BASE64_ALPHABET[(triple >> 6) & 63]! +
      BASE64_ALPHABET[triple & 63]!
  }
  const rest = bytes.length - index
  if (rest === 1) {
    const triple = bytes[index]! << 16
    out += `${BASE64_ALPHABET[(triple >> 18) & 63]!}${BASE64_ALPHABET[(triple >> 12) & 63]!}==`
  } else if (rest === 2) {
    const triple = (bytes[index]! << 16) | (bytes[index + 1]! << 8)
    out += `${BASE64_ALPHABET[(triple >> 18) & 63]!}${BASE64_ALPHABET[(triple >> 12) & 63]!}${BASE64_ALPHABET[(triple >> 6) & 63]!}=`
  }
  return out
}

/** Read exactly `length` bytes unless the file ends first: a short read is not the end. */
function readFull(source: MobileFileSource, length: number): Uint8Array {
  const out = new Uint8Array(length)
  let filled = 0
  while (filled < length) {
    const piece = source.readBytes(length - filled)
    if (piece.byteLength === 0) {
      break
    }
    out.set(piece, filled)
    filled += piece.byteLength
  }
  return filled === length ? out : out.subarray(0, filled)
}

/**
 * Send `source` to the host's inbox as `name`. Reports progress as bytes sent. On any failure the host's partial
 * file is aborted so its bounded upload slot is released at once, and the original error is the one thrown.
 */
export async function uploadMobileFile(
  client: MobileFileTransferRpcSender,
  args: {
    readonly name: string
    readonly source: MobileFileSource
    readonly onProgress?: (sentBytes: number, totalBytes: number) => void
    readonly isCancelled?: () => boolean
  }
): Promise<MobileFileTransferResult> {
  const { name, source } = args
  if (source.size > MOBILE_FILE_TRANSFER_MAX_BYTES) {
    throw new MobileFileTooLargeForTransferError(name)
  }
  // Base64 grows 4 for every 3 bytes, rounded up to whole groups.
  const expectedBase64Length = Math.ceil(source.size / 3) * 4
  const { uploadId } = fileTransferStart.interpret(
    await fileTransferStart.request(client, { name, expectedBase64Length })
  )
  try {
    let sent = 0
    let offset = 0
    while (sent < source.size) {
      if (args.isCancelled?.()) {
        throw new Error('Upload cancelled')
      }
      const chunk = readFull(source, Math.min(MOBILE_FILE_TRANSFER_CHUNK_BYTES, source.size - sent))
      if (chunk.byteLength === 0) {
        // The file ended before its announced size: the host would refuse it as incomplete.
        throw new Error(`${name} changed while it was being sent`)
      }
      const contentBase64 = encodeBase64(chunk)
      fileTransferAppend.interpret(
        await fileTransferAppend.request(client, { uploadId, offset, contentBase64 })
      )
      offset += contentBase64.length
      sent += chunk.byteLength
      args.onProgress?.(sent, source.size)
    }
    const stored = fileTransferCommit.interpret(await fileTransferCommit.request(client, { uploadId }))
    return { path: stored.path, name: stored.name, bytes: stored.bytes }
  } catch (error) {
    await fileTransferAbort.request(client, { uploadId }).catch(() => {})
    throw error
  }
}
