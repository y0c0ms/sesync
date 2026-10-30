import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { RpcClient } from '../../transport/rpc-client'
import { loadChatMarkdownImage } from './mobile-native-chat-markdown-image'

const read = vi.fn<(client: unknown, worktreeId: string, path: string) => Promise<string | null>>()
vi.mock('./mobile-native-chat-upload-image-loader', () => ({
  readHostImageDataUri: (client: unknown, worktreeId: string, path: string) =>
    read(client, worktreeId, path)
}))

// oxlint-disable-next-line typescript/consistent-type-assertions -- SAFETY: the loader only passes the client through.
const source = () => ({ client: {} as RpcClient, worktreeId: 'wt-1' })

beforeEach(() => {
  read.mockReset()
})

describe('loadChatMarkdownImage', () => {
  it('reads a host image by its absolute path, once while it stays cached', async () => {
    read.mockResolvedValue('data:image/png;base64,AAAA')
    const host = source()
    await expect(loadChatMarkdownImage(host, '/home/u/icon-gen/icon.png')).resolves.toBe(
      'data:image/png;base64,AAAA'
    )
    await loadChatMarkdownImage(host, '/home/u/icon-gen/icon.png')
    expect(read.mock.calls).toEqual([[host.client, 'wt-1', '/home/u/icon-gen/icon.png']])
  })

  it('reads again after a failed read instead of keeping the failure', async () => {
    read
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValueOnce('data:image/png;base64,BB')
    const host = source()
    await expect(loadChatMarkdownImage(host, '/tmp/retry.png')).rejects.toThrow('offline')
    await expect(loadChatMarkdownImage(host, '/tmp/retry.png')).resolves.toBe(
      'data:image/png;base64,BB'
    )
  })

  it('never asks the host for a path that is not an image, and passes web images through', async () => {
    await expect(loadChatMarkdownImage(source(), '/home/u/.ssh/id_ed25519')).rejects.toThrow()
    await expect(loadChatMarkdownImage(source(), 'notes/plan.md')).rejects.toThrow()
    await expect(loadChatMarkdownImage(null, '/tmp/a.png')).rejects.toThrow()
    await expect(loadChatMarkdownImage(null, 'https://example.com/a.png')).resolves.toBe(
      'https://example.com/a.png'
    )
    expect(read).not.toHaveBeenCalled()
  })
})
