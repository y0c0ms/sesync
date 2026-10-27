import { isMobileMethodUnavailableError } from '../transport/mobile-method-unavailable'

export type AccountsFailureState = { kind: 'unavailable' } | { kind: 'error'; message: string }

// Why: a host whose bridge does not serve accounts.* refuses with method_not_found; that is a capability
// absence, not a load failure, so it must not leave the screen on a loading placeholder.
export function accountsFailureState(
  code: string | undefined,
  message: string | undefined
): AccountsFailureState {
  if (isMobileMethodUnavailableError(code, message)) {
    return { kind: 'unavailable' }
  }
  return { kind: 'error', message: message ?? 'Could not load accounts.' }
}
