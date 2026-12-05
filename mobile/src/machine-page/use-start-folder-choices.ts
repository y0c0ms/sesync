import { useEffect, useState } from 'react'
import { useHostClient } from '../transport/host-client-hooks'
import type { RpcClient } from '../transport/rpc-client'
import { machineCatalogRead, machineRepoListRead } from './machine-page-operations'
import { folderChoices, type FolderChoice } from './machine-folder-choices'

export type StartFolderChoicesState = {
  status: 'loading' | 'ready' | 'offline' | 'error'
  choices: FolderChoice[]
  errorMessage: string | null
}

async function loadFolderChoices(client: RpcClient): Promise<FolderChoice[]> {
  const [repoReply, catalogReply] = await Promise.all([
    machineRepoListRead.request(client),
    machineCatalogRead.request(client, { limit: 10000 })
  ])
  return folderChoices(
    machineRepoListRead.interpret(repoReply).repos,
    machineCatalogRead.interpret(catalogReply).worktrees
  )
}

// Read once each time the start sheet opens, so the folder list is current without polling it in the background.
export function useStartFolderChoices(
  hostId: string | undefined,
  open: boolean
): StartFolderChoicesState {
  const { client, state: connState } = useHostClient(hostId)
  const [loaded, setLoaded] = useState<{ hostId: string; choices: FolderChoice[] } | null>(null)
  const [failed, setFailed] = useState<{ hostId: string; message: string } | null>(null)

  useEffect(() => {
    if (!open || !client || connState !== 'connected' || !hostId) {
      return
    }
    let stale = false
    loadFolderChoices(client).then(
      (choices) => {
        if (!stale) {
          setLoaded({ hostId, choices })
          setFailed(null)
        }
      },
      (error: unknown) => {
        if (!stale) {
          setFailed({
            hostId,
            message: error instanceof Error ? error.message : 'Could not read the folders.'
          })
        }
      }
    )
    return () => {
      stale = true
    }
  }, [open, client, connState, hostId])

  const current = loaded !== null && loaded.hostId === hostId ? loaded.choices : []
  const currentFailure = failed !== null && failed.hostId === hostId ? failed.message : null
  if (!client || connState !== 'connected') {
    return { status: 'offline', choices: current, errorMessage: null }
  }
  if (currentFailure !== null) {
    return { status: 'error', choices: current, errorMessage: currentFailure }
  }
  return {
    status: loaded !== null && loaded.hostId === hostId ? 'ready' : 'loading',
    choices: current,
    errorMessage: null
  }
}
