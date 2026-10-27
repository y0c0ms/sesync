import { useCallback, useLayoutEffect, useRef, type MutableRefObject } from 'react'
import { useWorkspaceRouteHandoff } from '../navigation/workspace-route-handoff'
import { triggerSelection } from '../platform/haptics'
import { splitFilePathLineSuffix } from '../components/markdown-file-path-detection'
import { openMobileWorktreeFileTap } from './mobile-worktree-file-tap'
import { agentHubFeatureShown } from '../agent-hub/unsupported-features'
import type { RpcOperationSender } from '../transport/rpc-operation-sender'

type MobileFileTapHandlerOptions = {
  client: RpcOperationSender | null
  hostId: string
  worktreeId: string
  worktreeName?: string
  activeHandleRef: MutableRefObject<string | null>
  terminalCwdRef: MutableRefObject<Map<string, string>>
  reportTerminalTapFailure: (message: string) => void
  reportChatTapFailure: (message: string) => void
}

// Share stable dispatch-time handlers; a newer tap on the same surface supersedes an in-flight resolve.
export function useMobileFileTapHandlers(options: MobileFileTapHandlerOptions): {
  handleFileTap: (
    handle: string,
    pathText: string,
    line: number | null,
    column: number | null
  ) => void
  handleNativeChatFileTap: (pathText: string) => void
} {
  const router = useWorkspaceRouteHandoff()
  const routerRef = useRef(router)
  const optionsRef = useRef(options)
  const terminalActivationSeqRef = useRef(0)
  const chatActivationSeqRef = useRef(0)

  useLayoutEffect(() => {
    routerRef.current = router
    optionsRef.current = options
  })

  const handleFileTap = useCallback(
    (handle: string, pathText: string, line: number | null, column: number | null) => {
      if (!agentHubFeatureShown('terminal.fileLinks')) {
        return
      }
      const current = optionsRef.current
      if (handle !== current.activeHandleRef.current || !current.client) {
        return
      }
      const activationSeq = ++terminalActivationSeqRef.current
      openMobileWorktreeFileTap({
        client: current.client,
        hostId: current.hostId,
        worktreeId: current.worktreeId,
        worktreeName: current.worktreeName,
        pathText,
        cwd: current.terminalCwdRef.current.get(handle) ?? null,
        line,
        column,
        isCurrent: () =>
          activationSeq === terminalActivationSeqRef.current &&
          optionsRef.current.activeHandleRef.current === handle,
        pushPreviewRoute: (href) => routerRef.current.push(href),
        triggerOpenFeedback: triggerSelection,
        onOpenFailed: () => optionsRef.current.reportTerminalTapFailure(`Couldn't open ${pathText}`)
      })
    },
    []
  )

  // Chat citations resolve from the worktree root (no terminal cwd) and may carry a :line:column suffix.
  const handleNativeChatFileTap = useCallback((citation: string) => {
    if (!agentHubFeatureShown('terminal.fileLinks')) {
      return
    }
    const current = optionsRef.current
    if (!current.client) {
      return
    }
    const { path, line, column } = splitFilePathLineSuffix(citation)
    const activationSeq = ++chatActivationSeqRef.current
    openMobileWorktreeFileTap({
      client: current.client,
      hostId: current.hostId,
      worktreeId: current.worktreeId,
      worktreeName: current.worktreeName,
      pathText: path,
      cwd: null,
      line,
      column,
      isCurrent: () => activationSeq === chatActivationSeqRef.current,
      pushPreviewRoute: (href) => routerRef.current.push(href),
      triggerOpenFeedback: triggerSelection,
      onOpenFailed: () => optionsRef.current.reportChatTapFailure(`Couldn't open ${citation}`)
    })
  }, [])

  return { handleFileTap, handleNativeChatFileTap }
}
