import { describe, expect, it } from 'vitest'
import {
  machineLinkState,
  turnMachineLinkOff,
  turnMachineLinkOn,
  type FailedMachineCall,
  type MachineCall,
  type MachineHostCalls,
  type MachineLinkPeer,
  type MachineListing
} from './machine-link'
import type { MachineAcceptReply, MachineGrantReply } from './machines-reply-schema'

const grantOk: MachineCall<MachineGrantReply> = {
  ok: true,
  value: { deviceId: 'dev-1', deviceToken: 'tok-1', publicKeyB64: 'pk-b' }
}
const acceptOk: MachineCall<MachineAcceptReply> = {
  ok: true,
  value: { name: 'b-host', answers: true }
}
const revokeOk: MachineCall<{ revoked: true }> = { ok: true, value: { revoked: true } }

function refused(code: string, message = code): FailedMachineCall {
  return { ok: false, reason: 'refused', code, message }
}

function failed(message: string): FailedMachineCall {
  return { ok: false, reason: 'failed', code: null, message }
}

const unavailable: FailedMachineCall = {
  ok: false,
  reason: 'unavailable',
  code: 'method_not_found',
  message: ''
}

// Each call appends to `log`, so a test can assert the order the two machines were asked in.
function peer(
  hostId: string,
  name: string,
  log: string[],
  answers: Partial<{
    grant: MachineCall<MachineGrantReply>
    accept: MachineCall<MachineAcceptReply>
    forget: MachineCall<{ grantDeviceId: string | null }>
    revoke: MachineCall<{ revoked: true }>
  }> = {}
): MachineLinkPeer {
  const calls: MachineHostCalls = {
    grant: async (label) => {
      log.push(`grant:${label}`)
      return answers.grant ?? grantOk
    },
    accept: async (params) => {
      log.push(`accept:${params.name}`)
      return answers.accept ?? acceptOk
    },
    forget: async (forgotten) => {
      log.push(`forget:${forgotten}`)
      return answers.forget ?? { ok: true, value: { grantDeviceId: 'dev-1' } }
    },
    revoke: async (deviceId) => {
      log.push(`revoke:${deviceId}`)
      return answers.revoke ?? revokeOk
    }
  }
  return { hostId, name, endpoint: `ws://${hostId}:6768`, calls }
}

describe('turnMachineLinkOn', () => {
  it('grants on the other machine, then saves it here with the grant', async () => {
    const log: string[] = []
    const from = peer('a', 'a-host', log)
    const to = peer('b', 'b-host', log)
    expect(await turnMachineLinkOn(from, to)).toEqual({ ok: true, answers: true, error: null })
    expect(log).toEqual(['grant:a-host', 'accept:b-host'])
  })

  it('passes the endpoint and the grant to accept', async () => {
    let accepted: unknown
    const from = peer('a', 'a-host', [])
    const to = peer('b', 'b-host', [])
    from.calls.accept = async (params) => {
      accepted = params
      return acceptOk
    }
    await turnMachineLinkOn(from, to)
    expect(accepted).toEqual({
      name: 'b-host',
      endpoint: 'ws://b:6768',
      deviceToken: 'tok-1',
      publicKeyB64: 'pk-b',
      grantDeviceId: 'dev-1'
    })
  })

  it('keeps the saved entry when the other machine does not answer', async () => {
    const log: string[] = []
    const from = peer('a', 'a-host', log, {
      accept: { ok: true, value: { name: 'b-host', answers: false, error: 'connect refused' } }
    })
    const to = peer('b', 'b-host', log)
    expect(await turnMachineLinkOn(from, to)).toEqual({
      ok: true,
      answers: false,
      error: 'connect refused'
    })
    expect(log).not.toContain('revoke:dev-1')
  })

  it('stops at the grant when the other machine refuses it', async () => {
    const log: string[] = []
    const from = peer('a', 'a-host', log)
    const to = peer('b', 'b-host', log, { grant: refused('forbidden') })
    expect(await turnMachineLinkOn(from, to)).toEqual({
      ok: false,
      step: 'grant',
      hostId: 'b',
      reason: 'refused',
      code: 'forbidden',
      message: 'forbidden',
      grantCleanup: null
    })
    expect(log).toEqual(['grant:a-host'])
  })

  it('revokes the fresh grant on the other machine when saving it fails', async () => {
    const log: string[] = []
    const from = peer('a', 'a-host', log, { accept: failed('disk full') })
    const to = peer('b', 'b-host', log)
    expect(await turnMachineLinkOn(from, to)).toEqual({
      ok: false,
      step: 'accept',
      hostId: 'a',
      reason: 'failed',
      code: null,
      message: 'disk full',
      grantCleanup: 'revoked'
    })
    expect(log).toEqual(['grant:a-host', 'accept:b-host', 'revoke:dev-1'])
  })

  it('reports a machine without the method as unavailable, and still takes the grant back', async () => {
    const log: string[] = []
    const from = peer('a', 'a-host', log, { accept: unavailable })
    const to = peer('b', 'b-host', log)
    expect(await turnMachineLinkOn(from, to)).toMatchObject({
      ok: false,
      step: 'accept',
      hostId: 'a',
      reason: 'unavailable',
      grantCleanup: 'revoked'
    })
    expect(log).toContain('revoke:dev-1')
  })

  it('says the grant is still live when its revoke fails too', async () => {
    const from = peer('a', 'a-host', [], { accept: refused('bad_request') })
    const to = peer('b', 'b-host', [], { revoke: failed('socket closed') })
    expect(await turnMachineLinkOn(from, to)).toMatchObject({
      ok: false,
      step: 'accept',
      grantCleanup: 'failed'
    })
  })

  it('counts a grant already gone on the other machine as taken back', async () => {
    const from = peer('a', 'a-host', [], { accept: refused('bad_request') })
    const to = peer('b', 'b-host', [], { revoke: refused('not_found') })
    expect(await turnMachineLinkOn(from, to)).toMatchObject({ grantCleanup: 'revoked' })
  })
})

describe('turnMachineLinkOff', () => {
  it('forgets here, then revokes the grant on the other machine', async () => {
    const log: string[] = []
    const from = peer('a', 'a-host', log)
    const to = peer('b', 'b-host', log)
    expect(await turnMachineLinkOff(from, to)).toEqual({ ok: true })
    expect(log).toEqual(['forget:b-host', 'revoke:dev-1'])
  })

  it('skips the revoke for an entry that was added by hand', async () => {
    const log: string[] = []
    const from = peer('a', 'a-host', log, {
      forget: { ok: true, value: { grantDeviceId: null } }
    })
    const to = peer('b', 'b-host', log)
    expect(await turnMachineLinkOff(from, to)).toEqual({ ok: true })
    expect(log).toEqual(['forget:b-host'])
  })

  it('leaves the link off when the other machine already revoked the grant', async () => {
    const from = peer('a', 'a-host', [])
    const to = peer('b', 'b-host', [], { revoke: refused('not_found') })
    expect(await turnMachineLinkOff(from, to)).toEqual({ ok: true })
  })

  it('stops at forget, and leaves the grant alone, when forget fails', async () => {
    const log: string[] = []
    const from = peer('a', 'a-host', log, { forget: refused('not_found') })
    const to = peer('b', 'b-host', log)
    expect(await turnMachineLinkOff(from, to)).toMatchObject({
      ok: false,
      step: 'forget',
      hostId: 'a',
      code: 'not_found'
    })
    expect(log).toEqual(['forget:b-host'])
  })

  it('reports a revoke the other machine refuses, after the entry is forgotten', async () => {
    const from = peer('a', 'a-host', [])
    const to = peer('b', 'b-host', [], { revoke: refused('forbidden') })
    expect(await turnMachineLinkOff(from, to)).toMatchObject({
      ok: false,
      step: 'revoke',
      hostId: 'b',
      code: 'forbidden'
    })
  })
})

describe('machineLinkState', () => {
  const listed = (
    name: string,
    names: string[]
  ): { hostId: string; name: string | null; listing: MachineListing } => ({
    hostId: name,
    name,
    listing: {
      kind: 'ready',
      entries: names.map((entryName) => ({
        name: entryName,
        endpoint: 'ws://x:6768',
        grantDeviceId: 'dev-1'
      }))
    }
  })

  it('reads on or off from the machines this one lists, and only in that direction', () => {
    const a = listed('a-host', ['b-host'])
    const b = listed('b-host', [])
    expect(machineLinkState(a, b)).toBe('on')
    expect(machineLinkState(b, a)).toBe('off')
  })

  it('is unknown until both sides are read and the name is known', () => {
    const ready = listed('b-host', [])
    expect(
      machineLinkState({ hostId: 'a', name: 'a-host', listing: { kind: 'loading' } }, ready)
    ).toBe('unknown')
    expect(
      machineLinkState({ hostId: 'a', name: 'a-host', listing: { kind: 'unavailable' } }, ready)
    ).toBe('unknown')
    expect(machineLinkState(listed('a-host', []), { ...ready, name: null })).toBe('unknown')
  })

  it('reads an entry added by hand, with no grant behind it, as on', () => {
    const a = {
      hostId: 'a',
      name: 'a-host',
      listing: {
        kind: 'ready' as const,
        entries: [{ name: 'b-host', endpoint: 'ws://b:6768', grantDeviceId: null }]
      }
    }
    expect(machineLinkState(a, listed('b-host', []))).toBe('on')
  })
})
