import type { MachineAcceptReply, MachineEntry, MachineGrantReply } from './machines-reply-schema'

// `unavailable`: the host lacks the method (an older sesync). `refused`: the bridge answered with an error.
// `failed`: the call never produced a readable reply (transport, cutover, incompatible reply).
export type MachineCallFailure = 'unavailable' | 'refused' | 'failed'

export type FailedMachineCall = {
  ok: false
  reason: MachineCallFailure
  code: string | null
  message: string
}

export type MachineCall<T> = { ok: true; value: T } | FailedMachineCall

export type MachineAcceptParams = {
  name: string
  endpoint: string
  deviceToken: string
  publicKeyB64: string
  grantDeviceId: string
}

// The calls one link makes against one host; machines-host-calls.ts implements them over RPC.
export type MachineHostCalls = {
  grant(label: string): Promise<MachineCall<MachineGrantReply>>
  accept(params: MachineAcceptParams): Promise<MachineCall<MachineAcceptReply>>
  forget(name: string): Promise<MachineCall<{ grantDeviceId: string | null }>>
  revoke(deviceId: string): Promise<MachineCall<{ revoked: true }>>
}

export type MachineLinkPeer = {
  hostId: string
  // The name the peer is known by on the other side: machineNameFor(its machineName).
  name: string
  endpoint: string
  calls: MachineHostCalls
}

export type MachineLinkStep = 'grant' | 'accept' | 'forget' | 'revoke'

export type MachineLinkFailure = FailedMachineCall & {
  step: MachineLinkStep
  // The host the failed step ran on.
  hostId: string
  // Turning on after a failed accept: whether the fresh grant was revoked on the other machine.
  grantCleanup: 'revoked' | 'failed' | null
}

export type MachineLinkOnResult =
  | { ok: true; answers: boolean; error: string | null }
  | MachineLinkFailure

export type MachineLinkOffResult = { ok: true } | MachineLinkFailure

// Grant on `to`, then save `to` on `from`. A saved entry stands even when `to` does not answer.
export async function turnMachineLinkOn(
  from: MachineLinkPeer,
  to: MachineLinkPeer
): Promise<MachineLinkOnResult> {
  const grant = await to.calls.grant(from.name)
  if (!grant.ok) {
    return linkFailure('grant', to, grant, null)
  }
  const accept = await from.calls.accept({
    name: to.name,
    endpoint: to.endpoint,
    deviceToken: grant.value.deviceToken,
    publicKeyB64: grant.value.publicKeyB64,
    grantDeviceId: grant.value.deviceId
  })
  if (!accept.ok) {
    // Nothing on `from` holds the token, so take the fresh grant back on `to`.
    const revoke = await to.calls.revoke(grant.value.deviceId)
    const cleanup = revoke.ok || revoke.code === 'not_found' ? 'revoked' : 'failed'
    return linkFailure('accept', from, accept, cleanup)
  }
  return { ok: true, answers: accept.value.answers, error: accept.value.error ?? null }
}

// Forget on `from`, then revoke the grant on `to`. A grant already revoked on `to` leaves the link off.
export async function turnMachineLinkOff(
  from: MachineLinkPeer,
  to: MachineLinkPeer
): Promise<MachineLinkOffResult> {
  const forget = await from.calls.forget(to.name)
  if (!forget.ok) {
    return linkFailure('forget', from, forget, null)
  }
  if (forget.value.grantDeviceId === null) {
    return { ok: true }
  }
  const revoke = await to.calls.revoke(forget.value.grantDeviceId)
  if (revoke.ok || revoke.code === 'not_found') {
    return { ok: true }
  }
  return linkFailure('revoke', to, revoke, null)
}

function linkFailure(
  step: MachineLinkStep,
  host: MachineLinkPeer,
  failed: FailedMachineCall,
  grantCleanup: MachineLinkFailure['grantCleanup']
): MachineLinkFailure {
  return {
    ok: false,
    step,
    hostId: host.hostId,
    reason: failed.reason,
    code: failed.code,
    message: failed.message,
    grantCleanup
  }
}

// What one host's machines.list reported; the switches read it and never guess.
export type MachineListing =
  | { kind: 'loading' }
  | { kind: 'ready'; entries: readonly MachineEntry[] }
  | { kind: 'unavailable' }
  | { kind: 'failed'; message: string }

export type MachineLinkHost = {
  hostId: string
  // null until the host's name is known (live status.get, else the name it reported last time).
  name: string | null
  listing: MachineListing
}

export type MachineLinkState = 'on' | 'off' | 'unknown'

// `from` can see `to` when from's machines.list holds an entry named `to`. Directional: `to` may not see `from`.
export function machineLinkState(from: MachineLinkHost, to: MachineLinkHost): MachineLinkState {
  if (from.listing.kind !== 'ready' || to.name === null) {
    return 'unknown'
  }
  return from.listing.entries.some((entry) => entry.name === to.name) ? 'on' : 'off'
}
