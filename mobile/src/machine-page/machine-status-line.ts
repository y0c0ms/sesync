import type { ConnectionState } from '../transport/types'

// One status line for the header: connection, live agent count, and how long ago the host last answered.
export function machineStatusLine(args: {
  connState: ConnectionState
  agentCount: number | null
  syncedAt: number | null
  now: number
}): string {
  const connection = args.connState === 'connected' ? 'online' : offlineLabel(args.connState)
  const herdr = args.agentCount === null ? null : `herdr ${args.agentCount} agents`
  const synced =
    args.syncedAt === null ? null : `sesync synced ${agoLabel(args.now - args.syncedAt)}`
  return [connection, herdr, synced].filter((part): part is string => part !== null).join(' · ')
}

function offlineLabel(state: ConnectionState): string {
  switch (state) {
    case 'connecting':
    case 'handshaking':
    case 'reconnecting':
      return 'connecting'
    case 'auth-failed':
      return 'sign-in failed'
    case 'disconnected':
    case 'connected':
      return 'offline'
  }
}

function agoLabel(elapsedMs: number): string {
  const minutes = Math.floor(Math.max(0, elapsedMs) / 60_000)
  return minutes === 0 ? 'just now' : `${minutes}m ago`
}
