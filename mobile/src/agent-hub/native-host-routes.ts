// Agent Hub fork decision (native-host-contract.md, option A): host and session routes render native screens.
// The bridge serves data RPCs only, so the desktop web bundle (mobileWeb.bundle.v1) is never required.
// Flip to false to restore the upstream MobileWebShellScreen path; the shell code is kept for that.
export const AGENT_HUB_NATIVE_HOST_ROUTES = true

export type HostRouteRenderer = 'native' | 'web-shell'

export function hostRouteRenderer(nativeHostRoutes: boolean = AGENT_HUB_NATIVE_HOST_ROUTES): HostRouteRenderer {
  return nativeHostRoutes ? 'native' : 'web-shell'
}
