import { useEffect } from 'react'
import { useHostClient } from '../transport/host-client-hooks'
import { subscribeToDesktopNotifications } from './mobile-notifications'

// Holds this host's desktop notification stream while the caller is mounted and the host is connected. Pairing and
// onboarding land on /h/<hostId> without mounting home, which otherwise owns the stream. The inbox store dedupes by
// notification id and epoch, so a second stream from home is harmless.
export function useHostDesktopNotifications(hostId: string | undefined): void {
  const { client, state } = useHostClient(hostId)
  useEffect(() => {
    if (!hostId || !client || state !== 'connected') {
      return
    }
    return subscribeToDesktopNotifications(client, hostId)
  }, [client, hostId, state])
}
