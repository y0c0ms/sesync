import { describe, expect, it } from 'vitest'
import {
  MOBILE_FILE_TRANSFER_CAPABILITY,
  mobileFileTransferOffered
} from './mobile-file-transfer-capability'

describe('mobileFileTransferOffered', () => {
  it('uses the string the sesync bridge advertises', () => {
    expect(MOBILE_FILE_TRANSFER_CAPABILITY).toBe('sesync.file-transfer.v1')
  })

  it('is offered on a terminal chat whose host lists the capability', () => {
    expect(
      mobileFileTransferOffered({
        hostCapabilities: ['other.v1', MOBILE_FILE_TRANSFER_CAPABILITY],
        structuredNativeChat: false
      })
    ).toBe(true)
  })

  it('is not offered when the host lacks the capability (an Orca desktop or an older bridge)', () => {
    expect(mobileFileTransferOffered({ hostCapabilities: [], structuredNativeChat: false })).toBe(false)
    expect(mobileFileTransferOffered({ hostCapabilities: ['agent-session.attachments.v1'], structuredNativeChat: false })).toBe(false)
  })

  it('is not offered before the host has answered', () => {
    expect(mobileFileTransferOffered({ hostCapabilities: undefined, structuredNativeChat: false })).toBe(false)
  })

  it('is not offered in a structured agent session, which has its own Files action', () => {
    expect(
      mobileFileTransferOffered({ hostCapabilities: [MOBILE_FILE_TRANSFER_CAPABILITY], structuredNativeChat: true })
    ).toBe(false)
  })
})
