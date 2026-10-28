import { useCallback, useState } from 'react'
import { useFocusEffect } from 'expo-router'
import { z } from 'zod'
import type { RpcClient } from '../transport/rpc-client'
import type { ConnectionState } from '../transport/types'
import { worktreeCatalogRead } from '../worktree/worktree-catalog-operations'

const ConversationAgentRowSchema = z.object({
  worktreeId: z.string(),
  conversationAgent: z.string().nullable().optional().catch(undefined)
})

function conversationAgentOf(rows: readonly unknown[], worktreeId: string): string | null {
  for (const row of rows) {
    const parsed = ConversationAgentRowSchema.safeParse(row)
    if (parsed.success && parsed.data.worktreeId === worktreeId) {
      return parsed.data.conversationAgent ?? null
    }
  }
  return null
}

// The host's worktree.ps row names the conversation herdr resumes; read it on focus and reconnect, like the worktree name.
export function useSessionConversationAgent({
  client,
  connState,
  worktreeId
}: {
  client: RpcClient | null
  connState: ConnectionState
  worktreeId: string
}): string | null {
  const [resolved, setResolved] = useState<{ worktreeId: string; agent: string | null }>({
    worktreeId,
    agent: null
  })

  useFocusEffect(
    useCallback(() => {
      if (!client || connState !== 'connected') {
        return
      }
      let stale = false
      void (async () => {
        try {
          const reply = await worktreeCatalogRead.request(client, { limit: 10000 })
          if (stale) {
            return
          }
          const catalog = worktreeCatalogRead.interpret(reply)
          if (!catalog.accepted) {
            return
          }
          const agent = conversationAgentOf(catalog.value.worktrees ?? [], worktreeId)
          setResolved((current) =>
            current.worktreeId === worktreeId && current.agent === agent
              ? current
              : { worktreeId, agent }
          )
        } catch {
          // Non-fatal: the empty state falls back to the new-tab picker.
        }
      })()
      return () => {
        stale = true
      }
    }, [client, connState, worktreeId])
  )

  return resolved.worktreeId === worktreeId ? resolved.agent : null
}
