import { describe, expect, it, vi } from 'vitest'
import {
  encodeBase64,
  MOBILE_FILE_TRANSFER_CHUNK_BYTES,
  MobileFileTooLargeForTransferError,
  uploadMobileFile,
  type MobileFileSource
} from './mobile-file-transfer'
import type { RpcClient } from '../transport/rpc-client'
import type { RpcResponse } from '../transport/types'

function ok(id: string, result: unknown): RpcResponse {
  return { id, ok: true, result, _meta: { runtimeId: 'runtime-1' } }
}

function fail(id: string, code: string, message: string): RpcResponse {
  return { id, ok: false, error: { code, message }, _meta: { runtimeId: 'runtime-1' } }
}

/** A source over `bytes` that returns at most `piece` bytes per read, like a real file handle. */
function sourceOf(bytes: Uint8Array, piece = 64 * 1024): MobileFileSource {
  let position = 0
  return {
    size: bytes.byteLength,
    readBytes(length: number) {
      const take = Math.min(length, piece, bytes.byteLength - position)
      const out = bytes.subarray(position, position + take)
      position += take
      return out
    }
  }
}

function pattern(length: number): Uint8Array {
  const bytes = new Uint8Array(length)
  for (let i = 0; i < length; i += 1) {
    bytes[i] = (i * 31 + 7) % 251
  }
  return bytes
}

type Call = { method: string; params: Record<string, unknown> }

/**
 * A host that checks what the bridge checks: chunks arrive in order, with `offset` counting base64 characters, each at
 * most 512 Ki characters, and the file is whole at commit. It stores what it decodes so a test compares real bytes.
 */
function bridgeLikeClient(options: { failAppendAt?: number } = {}) {
  const calls: Call[] = []
  let received = ''
  let appends = 0
  let committed: Uint8Array | null = null
  const client = {
    sendRequest: vi.fn(async (method: string, params?: unknown) => {
      const p = (params ?? {}) as Record<string, unknown>
      calls.push({ method, params: p })
      switch (method) {
        case 'transfer.startUpload':
          return ok('start', { uploadId: 'abc123' })
        case 'transfer.appendUploadChunk': {
          appends += 1
          if (options.failAppendAt === appends) {
            return fail('append', 'bad_request', 'File chunk offset is out of order')
          }
          const text = p.contentBase64 as string
          if (p.offset !== received.length) {
            return fail('append', 'bad_request', 'File chunk offset is out of order')
          }
          if (text.length > 512 * 1024) {
            return fail('append', 'bad_request', 'File chunk is too large')
          }
          received += text
          return ok('append', { ok: true })
        }
        case 'transfer.commitUpload': {
          committed = Uint8Array.from(Buffer.from(received, 'base64'))
          return ok('commit', { path: '/home/u/sesync-inbox/data.bin', name: 'data.bin', bytes: committed.length })
        }
        case 'transfer.abortUpload':
          return ok('abort', { ok: true })
        default:
          return fail('x', 'method_not_found', `Unknown method: ${method}`)
      }
    })
  }
  return { client: client as unknown as RpcClient, calls, stored: () => committed, receivedText: () => received }
}

describe('encodeBase64', () => {
  it.each([0, 1, 2, 3, 4, 5, 100, 1000])('matches the standard encoding for %i bytes', (length) => {
    const bytes = pattern(length)
    expect(encodeBase64(bytes)).toBe(Buffer.from(bytes).toString('base64'))
  })
})

describe('uploadMobileFile', () => {
  it('sends a file that spans several chunks, in order, and the host rebuilds it byte for byte', async () => {
    // Two full chunks and a ragged tail that is not a multiple of 3: exercises padding on the last chunk only.
    const bytes = pattern(MOBILE_FILE_TRANSFER_CHUNK_BYTES * 2 + 1001)
    const { client, calls, stored } = bridgeLikeClient()
    const progress: number[] = []
    const result = await uploadMobileFile(client, {
      name: 'data.bin',
      source: sourceOf(bytes),
      onProgress: (sent) => progress.push(sent)
    })
    expect(stored()).toEqual(bytes)
    expect(result).toEqual({ path: '/home/u/sesync-inbox/data.bin', name: 'data.bin', bytes: bytes.length })
    expect(calls.map((c) => c.method)).toEqual([
      'transfer.startUpload',
      'transfer.appendUploadChunk',
      'transfer.appendUploadChunk',
      'transfer.appendUploadChunk',
      'transfer.commitUpload'
    ])
    expect(progress).toEqual([
      MOBILE_FILE_TRANSFER_CHUNK_BYTES,
      MOBILE_FILE_TRANSFER_CHUNK_BYTES * 2,
      bytes.length
    ])
  })

  it('announces the exact base64 length the host will check at commit', async () => {
    const bytes = pattern(1000)
    const { client, calls } = bridgeLikeClient()
    await uploadMobileFile(client, { name: 'a.bin', source: sourceOf(bytes) })
    expect(calls[0]!.params).toEqual({ name: 'a.bin', expectedBase64Length: Buffer.from(bytes).toString('base64').length })
  })

  it('assembles a full chunk from short reads instead of treating one as the end of the file', async () => {
    const bytes = pattern(MOBILE_FILE_TRANSFER_CHUNK_BYTES + 5)
    const { client, stored } = bridgeLikeClient()
    // 1000-byte reads: a chunk takes many reads.
    await uploadMobileFile(client, { name: 'a.bin', source: sourceOf(bytes, 1000) })
    expect(stored()).toEqual(bytes)
  })

  it('commits an empty file without sending a chunk', async () => {
    const { client, calls, stored } = bridgeLikeClient()
    await uploadMobileFile(client, { name: 'empty.txt', source: sourceOf(new Uint8Array(0)) })
    expect(calls.map((c) => c.method)).toEqual(['transfer.startUpload', 'transfer.commitUpload'])
    expect(stored()).toEqual(new Uint8Array(0))
  })

  it('aborts the host upload and rethrows the original error when a chunk is refused', async () => {
    const bytes = pattern(MOBILE_FILE_TRANSFER_CHUNK_BYTES * 2)
    const { client, calls } = bridgeLikeClient({ failAppendAt: 2 })
    await expect(uploadMobileFile(client, { name: 'a.bin', source: sourceOf(bytes) })).rejects.toThrow(
      'File chunk offset is out of order'
    )
    expect(calls.at(-1)).toEqual({ method: 'transfer.abortUpload', params: { uploadId: 'abc123' } })
    expect(calls.some((c) => c.method === 'transfer.commitUpload')).toBe(false)
  })

  it('aborts when the file ends before its announced size', async () => {
    const real = pattern(100)
    const short: MobileFileSource = { size: 5000, readBytes: sourceOf(real).readBytes }
    const { client, calls } = bridgeLikeClient()
    await expect(uploadMobileFile(client, { name: 'moved.bin', source: short })).rejects.toThrow(
      'moved.bin changed while it was being sent'
    )
    expect(calls.at(-1)!.method).toBe('transfer.abortUpload')
  })

  it('stops between chunks when cancelled, and releases the host slot', async () => {
    const bytes = pattern(MOBILE_FILE_TRANSFER_CHUNK_BYTES * 3)
    const { client, calls } = bridgeLikeClient()
    let cancelled = false
    await expect(
      uploadMobileFile(client, {
        name: 'a.bin',
        source: sourceOf(bytes),
        onProgress: () => {
          cancelled = true
        },
        isCancelled: () => cancelled
      })
    ).rejects.toThrow('Upload cancelled')
    expect(calls.filter((c) => c.method === 'transfer.appendUploadChunk')).toHaveLength(1)
    expect(calls.at(-1)!.method).toBe('transfer.abortUpload')
  })

  it('refuses a file over 2 GB before contacting the host', async () => {
    const { client, calls } = bridgeLikeClient()
    const huge: MobileFileSource = { size: 2 * 1024 * 1024 * 1024 + 1, readBytes: () => new Uint8Array(0) }
    await expect(uploadMobileFile(client, { name: 'huge.iso', source: huge })).rejects.toBeInstanceOf(
      MobileFileTooLargeForTransferError
    )
    expect(calls).toHaveLength(0)
  })

  it('reports an older bridge that lacks the method, not a generic failure', async () => {
    const client = {
      sendRequest: vi.fn(async () => fail('start', 'method_not_found', 'Unknown method: transfer.startUpload'))
    } as unknown as RpcClient
    await expect(uploadMobileFile(client, { name: 'a.bin', source: sourceOf(pattern(10)) })).rejects.toThrow(
      'Unknown method: transfer.startUpload'
    )
  })
})
