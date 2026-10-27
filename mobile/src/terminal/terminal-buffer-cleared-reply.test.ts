import { describe, expect, it } from 'vitest'
import { terminalBufferClearedReplySchema } from './terminal-reply-schema'

// The "Terminal cleared" toast is true only when the desktop confirms cleared:true, so refusals and bare envelopes must fail.
describe('terminalBufferClearedReplySchema', () => {
  it('accepts the bridge confirmation', () => {
    const parsed = terminalBufferClearedReplySchema.safeParse({
      terminal: { handle: 'term-1', cleared: true }
    })
    expect(parsed.success).toBe(true)
  })

  it('rejects an unconfirmed clear', () => {
    expect(
      terminalBufferClearedReplySchema.safeParse({ terminal: { handle: 'term-1', cleared: false } })
        .success
    ).toBe(false)
  })

  it('rejects an envelope without the terminal confirmation', () => {
    expect(terminalBufferClearedReplySchema.safeParse({}).success).toBe(false)
    expect(terminalBufferClearedReplySchema.safeParse(null).success).toBe(false)
  })
})
