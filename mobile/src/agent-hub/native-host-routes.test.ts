import { describe, expect, it } from 'vitest'
import { AGENT_HUB_NATIVE_HOST_ROUTES, hostRouteRenderer } from './native-host-routes'

describe('hostRouteRenderer', () => {
  it('renders native host and session screens by default in this fork', () => {
    expect(AGENT_HUB_NATIVE_HOST_ROUTES).toBe(true)
    expect(hostRouteRenderer()).toBe('native')
  })

  it('falls back to the upstream web-bundle shell when the fork flag is off', () => {
    expect(hostRouteRenderer(false)).toBe('web-shell')
  })
})
