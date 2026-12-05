import { useCallback } from 'react'
import { useRouter } from 'expo-router'
import { hostStackRouteHref, type HostStackRouteTarget } from '../navigation/host-stack-navigation'

// Pushes straight from the machine page: it is the host index, so a pending host-stack navigation would wait for a state change a same-route push never makes.
export function useOpenMachineRoute(): (target: HostStackRouteTarget) => void {
  const router = useRouter()
  return useCallback(
    (target: HostStackRouteTarget) => {
      router.push(hostStackRouteHref(target))
    },
    [router]
  )
}
