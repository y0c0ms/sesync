import {
  Bell,
  Globe,
  Info,
  MessageSquare,
  Mic,
  Network,
  Terminal,
  Wrench
} from 'lucide-react-native'
import type { MobileSettingsMenuItem } from './mobile-settings-menu'
import { agentHubFeatureShown } from '../agent-hub/unsupported-features'

export function mobileSettingsMenuItems(push: (route: string) => void): MobileSettingsMenuItem[] {
  return [
    { label: 'Terminal', icon: Terminal, onPress: () => push('/terminal-settings') },
    { label: 'Chat UI', icon: MessageSquare, onPress: () => push('/native-chat-settings') },
    { label: 'Browser', icon: Globe, onPress: () => push('/browser-settings') },
    ...(agentHubFeatureShown('settings.voice')
      ? [{ label: 'Voice', icon: Mic, onPress: () => push('/voice-settings') }]
      : []),
    { label: 'Machines', icon: Network, onPress: () => push('/machines-settings') },
    { label: 'Notifications', icon: Bell, onPress: () => push('/notifications') },
    { label: 'Troubleshooting', icon: Wrench, onPress: () => push('/troubleshoot') },
    { label: 'About', icon: Info, onPress: () => push('/about') }
  ]
}
