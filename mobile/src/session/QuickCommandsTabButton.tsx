import { View } from 'react-native'
import { SquareChevronRight } from 'lucide-react-native'

import { MobileSessionHeaderIconButton } from './MobileSessionHeaderIconButton'
import { styles } from './mobile-session-styles'
import { agentHubFeatureShown } from '../agent-hub/unsupported-features'

type Props = {
  disabled: boolean
  onPress: () => void
}

export function QuickCommandsTabButton({ disabled, onPress }: Props) {
  if (!agentHubFeatureShown('session.quickCommands')) {
    return null
  }
  return (
    <>
      <View style={styles.tabActionDivider} />
      <MobileSessionHeaderIconButton
        disabled={disabled}
        onPress={onPress}
        accessibilityLabel="Quick commands"
        icon={SquareChevronRight}
      />
    </>
  )
}
