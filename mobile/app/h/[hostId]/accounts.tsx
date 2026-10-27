import { useLocalSearchParams } from 'expo-router'
import { MobileWebShellScreen } from '../../../src/mobile-web-shell/MobileWebShellScreen'
import { shellScreenRoute } from '../../../src/mobile-web-shell/shell-screen-route'
import { PageRouteUnavailableScreen } from '../../../src/mobile-web-shell/PageRouteUnavailableScreen'
import { firstParam } from '../../../src/navigation/route-param-reader'
import { MobileAccountsScreen } from '../../../src/accounts/MobileAccountsScreen'
import { hostRouteRenderer } from '../../../src/agent-hub/native-host-routes'

/** The host's agent accounts. Agent Hub renders the native screen (accounts.list/subscribe over RPC); the web shell is kept for the upstream path. */
export default function MobileAccountsRoute() {
  const params = useLocalSearchParams<{ hostId?: string | string[] }>()
  const hostId = firstParam(params.hostId)
  if (hostRouteRenderer() === 'native') {
    return <MobileAccountsScreen />
  }

  const route = hostId
    ? shellScreenRoute({ pathname: `/h/${encodeURIComponent(hostId)}/accounts` })
    : null
  if (route === null) {
    return <PageRouteUnavailableScreen hostId={hostId} />
  }
  // Keyed on the host: a session keeps the grants it opened with, so a new host is a remount.
  return <MobileWebShellScreen key={hostId} hostId={hostId} route={route} />
}
