import { useLocalSearchParams } from 'expo-router'
import { MachinePageScreen } from '../machine-page/MachinePageScreen'
import type { HostScreenProps } from './use-host-screen-controller'

// Share this module between native sidebar and page route; importing the native route reaches requireNativeViewManager and throws in browsers.
export function HostScreen({ hostId: hostIdProp }: HostScreenProps = {}) {
  const params = useLocalSearchParams<{ hostId: string }>()
  return <MachinePageScreen hostId={hostIdProp ?? params.hostId} />
}
