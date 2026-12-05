import { Pressable, Text, View } from 'react-native'
import { colors } from '../theme/mobile-theme'
import { MachineLineIcon } from './machine-page-icons'
import { machinePageStyles as styles } from './machine-page-styles'

export function MachineHeader({
  machineName,
  statusLine,
  onBack,
  onNewAgent
}: {
  machineName: string
  statusLine: string
  onBack: () => void
  onNewAgent: () => void
}) {
  return (
    <View style={styles.header}>
      <Pressable
        accessibilityRole="button"
        accessibilityLabel="Back to hosts"
        onPress={onBack}
        hitSlop={8}
        style={styles.iconButton}
      >
        <MachineLineIcon name="back" size={22} color={colors.textPrimary} />
      </Pressable>
      <View style={styles.headerText}>
        <Text style={styles.machineName} numberOfLines={1}>
          {machineName}
        </Text>
        <Text style={styles.statusLine} numberOfLines={1}>
          {statusLine}
        </Text>
      </View>
      <Pressable
        accessibilityRole="button"
        accessibilityLabel="New agent"
        onPress={onNewAgent}
        hitSlop={8}
        style={styles.iconButton}
      >
        <MachineLineIcon name="plus" size={22} color={colors.textPrimary} />
      </Pressable>
    </View>
  )
}
