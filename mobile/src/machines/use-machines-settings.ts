import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import type { RpcOperationSender } from '../transport/rpc-operation-sender'
import type { ConnectionState, HostProfile } from '../transport/types'
import { machineNameFor } from './machine-name'
import {
  machineLinkState,
  turnMachineLinkOff,
  turnMachineLinkOn,
  type MachineLinkOffResult,
  type MachineLinkOnResult,
  type MachineLinkPeer,
  type MachineLinkState,
  type MachineListing
} from './machine-link'
import { machineHostCalls, readMachineListing, readMachineName } from './machines-host-calls'

export type MachinesPeer = { hostId: string; client: RpcOperationSender; state: ConnectionState }

export type MachinesHostView = {
  host: HostProfile
  online: boolean
  // The name the other machines know this one by; null until it has been read or recorded once.
  name: string | null
  listing: MachineListing
}

export type MachineLinkRow = {
  state: MachineLinkState
  // The value a toggle in flight is moving to; null when nothing is in flight.
  pendingOn: boolean | null
  note: string | null
  disabled: boolean
}

type HostReading = { liveName: string | null; listing: MachineListing }

export function useMachinesSettings({
  hosts,
  peers,
  focused
}: {
  hosts: readonly HostProfile[]
  peers: readonly MachinesPeer[]
  focused: boolean
}) {
  const [readings, setReadings] = useState<Record<string, HostReading>>({})
  const [pending, setPending] = useState<Record<string, boolean>>({})
  const [notes, setNotes] = useState<Record<string, string | null>>({})
  const peersRef = useRef(peers)
  useEffect(() => {
    peersRef.current = peers
  }, [peers])

  const onlineKey = peers
    .filter((peer) => peer.state === 'connected')
    .map((peer) => peer.hostId)
    .sort()
    .join(',')

  const readHost = useCallback(async (hostId: string) => {
    const peer = peersRef.current.find(
      (entry) => entry.hostId === hostId && entry.state === 'connected'
    )
    if (!peer) {
      return
    }
    const [liveName, listing] = await Promise.all([
      readMachineName(peer.client),
      readMachineListing(peer.client)
    ])
    setReadings((prev) => ({ ...prev, [hostId]: { liveName, listing } }))
  }, [])

  useEffect(() => {
    if (!focused) {
      return
    }
    for (const hostId of onlineKey.split(',').filter(Boolean)) {
      void readHost(hostId)
    }
  }, [focused, onlineKey, readHost])

  const views = useMemo<MachinesHostView[]>(
    () =>
      hosts.map((host) => {
        const reading = readings[host.id]
        const rawName = reading?.liveName ?? host.lastKnownMachineName
        return {
          host,
          online: peers.some((peer) => peer.hostId === host.id && peer.state === 'connected'),
          name: rawName === undefined ? null : machineNameFor(rawName),
          listing: reading?.listing ?? { kind: 'loading' }
        }
      }),
    [hosts, peers, readings]
  )

  const linkRow = useCallback(
    (from: MachinesHostView, to: MachinesHostView): MachineLinkRow => {
      const key = `${from.host.id}>${to.host.id}`
      const target = pending[key]
      return {
        state: machineLinkState(
          { hostId: from.host.id, name: from.name, listing: from.listing },
          { hostId: to.host.id, name: to.name, listing: to.listing }
        ),
        pendingOn: target ?? null,
        note: notes[key] ?? null,
        disabled:
          target !== undefined ||
          !from.online ||
          !to.online ||
          from.name === null ||
          to.name === null ||
          from.listing.kind !== 'ready'
      }
    },
    [notes, pending]
  )

  const toggle = useCallback(
    async (from: MachinesHostView, to: MachinesHostView, on: boolean) => {
      const fromPeer = peersRef.current.find(
        (entry) => entry.hostId === from.host.id && entry.state === 'connected'
      )
      const toPeer = peersRef.current.find(
        (entry) => entry.hostId === to.host.id && entry.state === 'connected'
      )
      if (!fromPeer || !toPeer || from.name === null || to.name === null) {
        return
      }
      const key = `${from.host.id}>${to.host.id}`
      setPending((prev) => ({ ...prev, [key]: on }))
      setNotes((prev) => ({ ...prev, [key]: null }))
      const fromLink: MachineLinkPeer = {
        hostId: from.host.id,
        name: from.name,
        endpoint: from.host.endpoint,
        calls: machineHostCalls(fromPeer.client)
      }
      const toLink: MachineLinkPeer = {
        hostId: to.host.id,
        name: to.name,
        endpoint: to.host.endpoint,
        calls: machineHostCalls(toPeer.client)
      }
      const outcome = on
        ? await turnMachineLinkOn(fromLink, toLink)
        : await turnMachineLinkOff(fromLink, toLink)
      setPending((prev) => withoutKey(prev, key))
      setNotes((prev) => ({ ...prev, [key]: describeLinkOutcome(outcome, from, to) }))
      await readHost(from.host.id)
    },
    [readHost]
  )

  return { views, linkRow, toggle }
}

function withoutKey<T>(record: Record<string, T>, key: string): Record<string, T> {
  return Object.fromEntries(Object.entries(record).filter(([entry]) => entry !== key))
}

const STEP_COPY = {
  grant: 'Could not grant access',
  accept: 'Could not save',
  forget: 'Could not forget',
  revoke: 'Could not revoke'
} as const

function describeLinkOutcome(
  outcome: MachineLinkOnResult | MachineLinkOffResult,
  from: MachinesHostView,
  to: MachinesHostView
): string | null {
  if (outcome.ok) {
    if (!('answers' in outcome)) {
      return null
    }
    if (outcome.answers) {
      return `${to.host.name} answers.`
    }
    return `Saved. ${to.host.name} did not answer${outcome.error ? `: ${outcome.error}` : '.'}`
  }
  const host = outcome.hostId === from.host.id ? from.host.name : to.host.name
  if (outcome.reason === 'unavailable') {
    return `Update sesync on ${host}.`
  }
  const cleanup =
    outcome.grantCleanup === 'failed' ? ` The grant is still active on ${to.host.name}.` : ''
  return `${STEP_COPY[outcome.step]} on ${host}: ${outcome.message}${cleanup}`
}
