import type { RuntimeTerminalPathResolution } from '../../../src/shared/runtime-types'
import { createMobileFilePreviewHref, type MobileFilePreviewHref } from '../files/mobile-file-preview-route'
import { fileTapPathResolve } from './mobile-session-launch-operations'
import type { RpcOperationSender } from '../transport/rpc-operation-sender'

export type OpenMobileWorktreeFileTapOptions = {
  client: RpcOperationSender
  hostId: string
  worktreeId: string
  worktreeName?: string
  pathText: string
  cwd?: string | null
  line: number | null
  column: number | null
  // False once the user has moved on from the tap; a stale resolve must neither navigate nor report.
  isCurrent: () => boolean
  pushPreviewRoute: (href: MobileFilePreviewHref) => void
  triggerOpenFeedback: () => void
  onOpenFailed: () => void
}

// Agent Hub: the phone has no desktop editor, so a tapped path that resolves to a file in the project opens the
// native read-only preview. A path outside the project, a directory, or a miss is a failure the caller reports.
export function openMobileWorktreeFileTap(options: OpenMobileWorktreeFileTapOptions): void {
  void resolveMobileWorktreeFileTap(options)
}

// Resolves the tap and settles it: navigates on a project file, reports every other outcome while still current.
export async function resolveMobileWorktreeFileTap(
  options: OpenMobileWorktreeFileTapOptions
): Promise<void> {
  const relativePath = await resolveProjectFile(options).catch(() => null)
  if (relativePath === null) {
    reportIfCurrent(options)
    return
  }
  if (!options.isCurrent()) {
    return
  }
  options.triggerOpenFeedback()
  options.pushPreviewRoute(
    createMobileFilePreviewHref({
      hostId: options.hostId,
      worktreeId: options.worktreeId,
      source: 'worktree',
      relativePath,
      name: displayNameFromPath(relativePath),
      ...(options.line !== null ? { line: String(options.line) } : {}),
      ...(options.column !== null ? { column: String(options.column) } : {}),
      ...(options.worktreeName ? { worktreeName: options.worktreeName } : {})
    })
  )
}

async function resolveProjectFile(options: OpenMobileWorktreeFileTapOptions): Promise<string | null> {
  const response = await fileTapPathResolve.request(
    options.client,
    {
      worktree: `id:${options.worktreeId}`,
      pathText: options.pathText,
      ...(options.cwd && options.cwd.trim().length > 0 ? { cwd: options.cwd } : {})
    },
    { timeoutMs: 10_000 }
  )
  const accepted = fileTapPathResolve.interpret(response)
  return accepted.accepted ? projectFileRelativePath(accepted.value) : null
}

function projectFileRelativePath(value: unknown): string | null {
  // oxlint-disable-next-line typescript/consistent-type-assertions -- SAFETY: fileTapPathResolve has parsed this reply before the boundary.
  const resolved = value as RuntimeTerminalPathResolution
  if (!resolved.exists || resolved.isDirectory || resolved.openTarget?.kind !== 'worktree-file') {
    return null
  }
  return resolved.openTarget.relativePath
}

function reportIfCurrent(options: OpenMobileWorktreeFileTapOptions): void {
  if (options.isCurrent()) {
    options.onOpenFailed()
  }
}

function displayNameFromPath(path: string): string | undefined {
  return path.split(/[\\/]/).findLast(Boolean)
}
