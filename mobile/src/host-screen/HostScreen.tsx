import { useLocalSearchParams } from 'expo-router'
import { MachinePageScreen } from '../machine-page/MachinePageScreen'

export type HostScreenProps = {
  hostId?: string
}

// Share this module between native sidebar and page route; importing the native route reaches requireNativeViewManager and throws in browsers.
export function HostScreen(props: HostScreenProps = {}) {
  const params = useLocalSearchParams<{ hostId: string }>()
  return <MachinePageScreen hostId={props.hostId ?? params.hostId} />
}
