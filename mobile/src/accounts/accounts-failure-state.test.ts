import { describe, expect, it } from 'vitest'
import { accountsFailureState } from './accounts-failure-state'

describe('accountsFailureState', () => {
  it('treats method_not_found as the host not serving accounts', () => {
    expect(accountsFailureState('method_not_found', 'Method not found')).toEqual({
      kind: 'unavailable'
    })
  })

  it('treats the mobile allowlist refusal as unavailable too', () => {
    expect(accountsFailureState('forbidden', 'Method is not available to mobile clients')).toEqual({
      kind: 'unavailable'
    })
  })

  it('keeps the host message for any other failure', () => {
    expect(accountsFailureState('internal', 'Desktop busy')).toEqual({
      kind: 'error',
      message: 'Desktop busy'
    })
  })

  it('falls back to a load message when the host sends no text', () => {
    expect(accountsFailureState(undefined, undefined)).toEqual({
      kind: 'error',
      message: 'Could not load accounts.'
    })
  })
})
