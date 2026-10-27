import { useLocalSearchParams } from 'expo-router'
import { NotificationInboxScreen } from '../../../src/notifications/NotificationInboxScreen'
import { PageRouteUnavailableScreen } from '../../../src/mobile-web-shell/PageRouteUnavailableScreen'
import { firstParam } from '../../../src/navigation/route-param-reader'

/** The host's in-app notification inbox: desktop notifications received on this session. */
export default function NotificationInboxRoute() {
  const params = useLocalSearchParams<{ hostId?: string | string[] }>()
  const hostId = firstParam(params.hostId)
  if (hostId === '') {
    return <PageRouteUnavailableScreen hostId={hostId} />
  }
  return <NotificationInboxScreen hostId={hostId} />
}
