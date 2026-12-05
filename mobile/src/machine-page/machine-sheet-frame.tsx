import type { ReactNode } from 'react'
import { Modal, Pressable, View } from 'react-native'
import { machinePageStyles as styles } from './machine-page-styles'

// Bottom sheet over the page: a backdrop tap or the system back gesture closes it.
export function MachineSheet({
  visible,
  onClose,
  children
}: {
  visible: boolean
  onClose: () => void
  children: ReactNode
}) {
  return (
    <Modal visible={visible} transparent animationType="slide" onRequestClose={onClose}>
      <Pressable
        accessibilityRole="button"
        accessibilityLabel="Close"
        onPress={onClose}
        style={styles.backdrop}
      />
      <View style={styles.sheet}>
        <View style={styles.grab} />
        {children}
      </View>
    </Modal>
  )
}
