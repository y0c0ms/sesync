import { useCallback, useEffect, useState } from 'react'
import { useHostClient } from '../transport/host-client-hooks'
import type { RpcClient } from '../transport/rpc-client'

const MACHINE_POLL_INTERVAL_MS = 10_000

export type MachinePollState<T> = {
  status: 'loading' | 'ready' | 'offline' | 'error'
  value: T | null
  /** Epoch milliseconds of the last successful read; null before the first one. */
  syncedAt: number | null
  errorMessage: string | null
  refresh: () => void
}

// Reads on connect, on refresh, and on an interval; a read that fails keeps the last value under an error status.
export function useMachinePoll<T>(
  hostId: string | undefined,
  load: (client: RpcClient) => Promise<T>
): MachinePollState<T> {
  const { client, state: connState } = useHostClient(hostId)
  const [snapshot, setSnapshot] = useState<{ hostId: string; value: T; syncedAt: number } | null>(
    null
  )
  const [failure, setFailure] = useState<{ hostId: string; message: string } | null>(null)
  const [requestedRefreshes, setRequestedRefreshes] = useState(0)

  useEffect(() => {
    if (!client || connState !== 'connected' || !hostId) {
      return
    }
    let stale = false
    let inFlight = false
    const read = () => {
      if (inFlight) {
        return
      }
      inFlight = true
      load(client).then(
        (value) => {
          inFlight = false
          if (stale) {
            return
          }
          setSnapshot({ hostId, value, syncedAt: Date.now() })
          setFailure(null)
        },
        (error: unknown) => {
          inFlight = false
          if (stale) {
            return
          }
          setFailure({
            hostId,
            message: error instanceof Error ? error.message : 'Could not read this machine.'
          })
        }
      )
    }
    read()
    const timer = setInterval(read, MACHINE_POLL_INTERVAL_MS)
    return () => {
      stale = true
      clearInterval(timer)
    }
  }, [client, connState, hostId, load, requestedRefreshes])

  const refresh = useCallback(() => setRequestedRefreshes((count) => count + 1), [])
  const current = snapshot?.hostId === hostId ? snapshot : null
  const currentFailure = failure?.hostId === hostId ? failure : null
  const connected = client !== null && connState === 'connected'
  const status: MachinePollState<T>['status'] = !connected
    ? 'offline'
    : currentFailure
      ? 'error'
      : current
        ? 'ready'
        : 'loading'
  return {
    status,
    value: current?.value ?? null,
    syncedAt: current?.syncedAt ?? null,
    errorMessage: currentFailure?.message ?? null,
    refresh
  }
}
