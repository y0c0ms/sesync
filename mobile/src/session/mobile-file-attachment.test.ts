import { describe, expect, it, vi } from 'vitest'
import {
  attachMobileFileToTerminal,
  buildMobileFilePastePayload,
  type PickedTransferFile
} from './mobile-file-attachment'
import type { MobileFileSource } from './mobile-file-transfer'
import type { RpcClient } from '../transport/rpc-client'
import type { RpcResponse } from '../transport/types'

function ok(id: string, result: unknown): RpcResponse {
  return { id, ok: true, result, _meta: { runtimeId: 'runtime-1' } }
}

function pickedFile(name: string, bytes: Uint8Array): PickedTransferFile & { closed: () => number } {
  let closes = 0
  return {
    name,
    size: bytes.byteLength,
    closed: () => closes,
    open() {
      let position = 0
      const source: MobileFileSource & { close(): void } = {
        size: bytes.byteLength,
        readBytes(length: number) {
          const take = Math.min(length, bytes.byteLength - position)
          const out = bytes.subarray(position, position + take)
          position += take
          return out
        },
        close() {
          closes += 1
        }
      }
      return source
    }
  }
}

type Call = { method: string; params: Record<string, unknown> }

// The bridge's real `terminal.send` reply (rpc.rs): delivery is proved only by send.accepted === true.
function sendReply(accepted: boolean) {
  return { send: { handle: 'term_1', accepted, bytesWritten: accepted ? 40 : 0 } }
}

function hostClient(options: { storedPath?: string; accepted?: boolean } = {}) {
  const calls: Call[] = []
  const client = {
    sendRequest: vi.fn(async (method: string, params?: unknown) => {
      const p = (params ?? {}) as Record<string, unknown>
      calls.push({ method, params: p })
      if (method === 'transfer.startUpload') {
        return ok('s', { uploadId: 'u1' })
      }
      if (method === 'transfer.appendUploadChunk') {
        return ok('a', { ok: true })
      }
      if (method === 'transfer.commitUpload') {
        return ok('c', { path: options.storedPath ?? '/home/u/sesync-inbox/report.pdf', name: 'report.pdf', bytes: 3 })
      }
      if (method === 'transfer.abortUpload') {
        return ok('x', { ok: true })
      }
      return ok('w', sendReply(options.accepted ?? true))
    })
  }
  return { client: client as unknown as RpcClient, calls }
}

describe('buildMobileFilePastePayload', () => {
  it('frames the @path as a bracketed paste followed by a space', () => {
    expect(buildMobileFilePastePayload('/home/u/sesync-inbox/report.pdf')).toBe(
      '\x1b[200~@/home/u/sesync-inbox/report.pdf\x1b[201~ '
    )
  })

  it('quotes a path with spaces the way the agents read an @ reference', () => {
    expect(buildMobileFilePastePayload('/home/u/my inbox/a b.txt')).toBe(
      '\x1b[200~@"/home/u/my inbox/a b.txt"\x1b[201~ '
    )
  })

  it('cannot close the paste early: an ESC inside the path is replaced, so it is data, not keystrokes', () => {
    const payload = buildMobileFilePastePayload('/tmp/x\x1b[201~rm -rf ~\n')
    // The only ESC characters left are the two that frame the paste.
    expect(payload.split('\x1b')).toHaveLength(3)
    expect(payload.startsWith('\x1b[200~')).toBe(true)
    expect(payload.endsWith('\x1b[201~ ')).toBe(true)
    expect(payload).toContain('\u241b[201~rm -rf ~')
  })
})

describe('attachMobileFileToTerminal', () => {
  it('uploads, then types the stored path into the pane without Enter', async () => {
    const { client, calls } = hostClient()
    const file = pickedFile('report.pdf', new Uint8Array([1, 2, 3]))
    const result = await attachMobileFileToTerminal({
      client,
      terminal: 'term_1',
      deviceToken: 'tok',
      pickFile: async () => file
    })
    expect(result).toEqual({
      stored: { path: '/home/u/sesync-inbox/report.pdf', name: 'report.pdf', bytes: 3 },
      pasted: true
    })
    expect(calls.map((c) => c.method)).toEqual([
      'transfer.startUpload',
      'transfer.appendUploadChunk',
      'transfer.commitUpload',
      expect.stringMatching(/terminal/)
    ])
    const write = calls.at(-1)!
    expect(write.params).toMatchObject({
      terminal: 'term_1',
      text: '\x1b[200~@/home/u/sesync-inbox/report.pdf\x1b[201~ ',
      enter: false,
      client: { id: 'tok', type: 'mobile' }
    })
    expect(file.closed()).toBe(1)
  })

  it('does nothing when the picker is cancelled', async () => {
    const { client, calls } = hostClient()
    const result = await attachMobileFileToTerminal({ client, terminal: 't', deviceToken: null, pickFile: async () => null })
    expect(result).toBeNull()
    expect(calls).toHaveLength(0)
  })

  it('closes the file even when the upload fails', async () => {
    const failing = {
      sendRequest: vi.fn(async (method: string) =>
        method === 'transfer.startUpload'
          ? ({ id: 's', ok: false, error: { code: 'bad_request', message: 'Too many file uploads are in progress' }, _meta: { runtimeId: 'r' } } as RpcResponse)
          : ok('x', {})
      )
    } as unknown as RpcClient
    const file = pickedFile('a.bin', new Uint8Array([1]))
    await expect(
      attachMobileFileToTerminal({ client: failing, terminal: 't', deviceToken: null, pickFile: async () => file })
    ).rejects.toThrow('Too many file uploads are in progress')
    expect(file.closed()).toBe(1)
  })

  it('reports the file as stored but not typed when the pane refuses the paste', async () => {
    const { client } = hostClient({ accepted: false })
    const result = await attachMobileFileToTerminal({
      client,
      terminal: 't',
      deviceToken: null,
      pickFile: async () => pickedFile('report.pdf', new Uint8Array([1, 2, 3]))
    })
    expect(result?.pasted).toBe(false)
    expect(result?.stored.path).toBe('/home/u/sesync-inbox/report.pdf')
  })

  it('does not type the path when pending input could not be flushed first', async () => {
    const { client, calls } = hostClient()
    const result = await attachMobileFileToTerminal({
      client,
      terminal: 't',
      deviceToken: null,
      pickFile: async () => pickedFile('report.pdf', new Uint8Array([1, 2, 3])),
      beforeTerminalSend: async () => false
    })
    expect(result?.pasted).toBe(false)
    expect(calls.some((c) => /terminal/.test(c.method))).toBe(false)
  })

  it('shows progress only after a file is chosen', async () => {
    const { client } = hostClient()
    const events: string[] = []
    await attachMobileFileToTerminal({
      client,
      terminal: 't',
      deviceToken: null,
      pickFile: async () => {
        events.push('picked')
        return pickedFile('report.pdf', new Uint8Array([1, 2, 3]))
      },
      onUploadStart: (file) => events.push(`start:${file.name}`),
      onProgress: (sent, total) => events.push(`progress:${sent}/${total}`)
    })
    expect(events).toEqual(['picked', 'start:report.pdf', 'progress:3/3'])
  })
})
