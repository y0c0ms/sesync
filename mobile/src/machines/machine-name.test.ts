import { describe, expect, it } from 'vitest'
import { machineNameFor } from './machine-name'

describe('machineNameFor', () => {
  it('keeps a name the bridge already accepts', () => {
    expect(machineNameFor('work-pc_2.lan')).toBe('work-pc_2.lan')
  })

  it('turns every other character into a dash, then trims the dashes off the ends', () => {
    expect(machineNameFor('  my PC (lab) ')).toBe('my-PC--lab')
  })

  it('counts code points, so one non-ASCII character is one dash', () => {
    expect(machineNameFor('a😀b')).toBe('a-b')
  })

  it('cuts to 32 characters before trimming, so no dash is left at the end', () => {
    expect(machineNameFor('a'.repeat(40))).toBe('a'.repeat(32))
    expect(machineNameFor(`${'a'.repeat(31)} b`)).toBe('a'.repeat(31))
  })

  it('falls back to machine when nothing usable is left', () => {
    expect(machineNameFor('')).toBe('machine')
    expect(machineNameFor(' ')).toBe('machine')
    expect(machineNameFor('日本')).toBe('machine')
  })
})
