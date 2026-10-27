import { describe, expect, it, vi } from 'vitest'
import type { RpcResponse } from '../transport/types'
import type { UnvalidatedRpcRequestPort } from '../transport/unvalidated-rpc-request-port'
import {
  resolveMobileWorktreeFileTap,
  type OpenMobileWorktreeFileTapOptions
} from './mobile-worktree-file-tap'

type SendRequest = UnvalidatedRpcRequestPort['sendRequest']

function ok(result: unknown): RpcResponse {
  return { id: 'rpc', ok: true, result, _meta: { runtimeId: 'runtime-1' } }
}

function refused(code: string): RpcResponse {
  return { id: 'rpc', ok: false, error: { code, message: code }, _meta: { runtimeId: 'runtime-1' } }
}

function createClient(response: RpcResponse) {
  return { sendRequest: vi.fn<SendRequest>(async () => response) }
}

function resolvedFile(relativePath: string) {
  return {
    worktree: 'wt-1',
    relativePath,
    absolutePath: `/repo/${relativePath}`,
    exists: true,
    isDirectory: false,
    openTarget: { kind: 'worktree-file', relativePath, absolutePath: `/repo/${relativePath}` }
  }
}

function tap(
  client: ReturnType<typeof createClient>,
  overrides: Partial<OpenMobileWorktreeFileTapOptions> = {}
) {
  const pushPreviewRoute = vi.fn()
  const onOpenFailed = vi.fn()
  const triggerOpenFeedback = vi.fn()
  const options: OpenMobileWorktreeFileTapOptions = {
    client,
    hostId: 'host-1',
    worktreeId: 'wt-1',
    worktreeName: 'Repo',
    pathText: 'src/app.ts',
    cwd: '/repo/src',
    line: 12,
    column: null,
    isCurrent: () => true,
    pushPreviewRoute,
    triggerOpenFeedback,
    onOpenFailed,
    ...overrides
  }
  return { options, pushPreviewRoute, onOpenFailed, triggerOpenFeedback }
}

describe('resolveMobileWorktreeFileTap', () => {
  it('sends worktree, pathText and cwd only, then previews the resolved project file', async () => {
    const client = createClient(ok(resolvedFile('src/app.ts')))
    const { options, pushPreviewRoute, triggerOpenFeedback, onOpenFailed } = tap(client)

    await resolveMobileWorktreeFileTap(options)

    expect(client.sendRequest).toHaveBeenCalledWith(
      'files.resolveTerminalPath',
      { worktree: 'id:wt-1', pathText: 'src/app.ts', cwd: '/repo/src' },
      expect.anything()
    )
    expect(triggerOpenFeedback).toHaveBeenCalledTimes(1)
    expect(pushPreviewRoute).toHaveBeenCalledWith({
      pathname: '/h/[hostId]/files/preview/[worktreeId]',
      params: expect.objectContaining({
        hostId: 'host-1',
        worktreeId: 'wt-1',
        relativePath: 'src/app.ts',
        source: 'worktree',
        line: '12',
        worktreeName: 'Repo'
      })
    })
    expect(onOpenFailed).not.toHaveBeenCalled()
  })

  it('reports a miss instead of a silent dead tap', async () => {
    const client = createClient(
      ok({
        worktree: 'wt-1',
        relativePath: null,
        absolutePath: '/repo/nope.ts',
        exists: false,
        isDirectory: false
      })
    )
    const { options, pushPreviewRoute, onOpenFailed } = tap(client)

    await resolveMobileWorktreeFileTap(options)

    expect(pushPreviewRoute).not.toHaveBeenCalled()
    expect(onOpenFailed).toHaveBeenCalledTimes(1)
  })

  it('reports a path outside the project (no openTarget)', async () => {
    const client = createClient(
      ok({ worktree: 'wt-1', relativePath: null, absolutePath: '/etc/hosts', exists: true, isDirectory: false })
    )
    const { options, pushPreviewRoute, onOpenFailed } = tap(client)

    await resolveMobileWorktreeFileTap(options)

    expect(pushPreviewRoute).not.toHaveBeenCalled()
    expect(onOpenFailed).toHaveBeenCalledTimes(1)
  })

  it('reports a directory tap without previewing it', async () => {
    const client = createClient(
      ok({ ...resolvedFile('src'), isDirectory: true, openTarget: undefined })
    )
    const { options, pushPreviewRoute, onOpenFailed } = tap(client)

    await resolveMobileWorktreeFileTap(options)

    expect(pushPreviewRoute).not.toHaveBeenCalled()
    expect(onOpenFailed).toHaveBeenCalledTimes(1)
  })

  it('reports a refused resolve', async () => {
    const client = createClient(refused('worktree_not_found'))
    const { options, pushPreviewRoute, onOpenFailed } = tap(client)

    await resolveMobileWorktreeFileTap(options)

    expect(pushPreviewRoute).not.toHaveBeenCalled()
    expect(onOpenFailed).toHaveBeenCalledTimes(1)
  })

  it('neither previews nor reports once the user has moved on from the tap', async () => {
    const client = createClient(ok(resolvedFile('src/app.ts')))
    const { options, pushPreviewRoute, onOpenFailed, triggerOpenFeedback } = tap(client, {
      isCurrent: () => false
    })

    await resolveMobileWorktreeFileTap(options)

    expect(pushPreviewRoute).not.toHaveBeenCalled()
    expect(triggerOpenFeedback).not.toHaveBeenCalled()
    expect(onOpenFailed).not.toHaveBeenCalled()
  })
})
