import { useLocalSearchParams } from 'expo-router'
import { firstParam } from '../../../src/navigation/route-param-reader'
import { HostScreen } from '../../../src/host-screen/HostScreen'
import { hostRouteRenderer } from '../../../src/agent-hub/native-host-routes'
import { MobileWebShellScreen } from '../../../src/mobile-web-shell/MobileWebShellScreen'
import { shellScreenRoute } from '../../../src/mobile-web-shell/shell-screen-route'
import { PageRouteUnavailableScreen } from '../../../src/mobile-web-shell/PageRouteUnavailableScreen'
import { useHostDesktopNotifications } from '../../../src/notifications/use-host-desktop-notifications'

// Encode decoded hostId so ?, # and whitespace cannot form a pathname the page refuses; shell gates unsupported bundles.
function HostListScreen() {
  // Use firstParam: encoding String(array) creates a valid segment naming a nonexistent host; an empty array is truthy and otherwise builds /h/.
  const params = useLocalSearchParams<{ hostId?: string | string[] }>()
  const hostId = firstParam(params.hostId)
  // Pairing and onboarding land here without mounting home, so this route holds the host's notification stream too.
  useHostDesktopNotifications(hostId)

  if (hostId === '') {
    return <PageRouteUnavailableScreen hostId={hostId} />
  }
  // Agent Hub: the native list reads worktree.ps directly; the web-bundle shell is not required.
  if (hostRouteRenderer() === 'native') {
    return <HostScreen key={hostId} hostId={hostId} />
  }

  // Validate through bridge schema: encoding cannot make dot/dot-dot host ids valid.
  const route = shellScreenRoute({ pathname: `/h/${encodeURIComponent(hostId)}` })
  if (route === null) {
    return <PageRouteUnavailableScreen hostId={hostId} />
  }
  return (
    <MobileWebShellScreen
      // Remount on host change to discard the old session’s grants.
      key={hostId}
      hostId={hostId}
      route={route}
    />
  )
}

// Wide: the session owns the whole host area when the page declares `canOwnHostArea`.
export default HostListScreen
